//! Code specialized to what is known when compiling (RFD0004): loops over small constant sets
//! compiled once per element, maps read at a constant key without being built, and calls a
//! body repeats computed once.
//!
//! None of it may be told apart from the plain code by its answer or its first error:
//!
//! - an unrolled loop runs its elements in the set's order, with the same early exits;
//! - a repeated call is computed where the first use reached is, never before;
//! - a map is only skipped where building it can't fail, or once a check found that it can't
//!   in this state.
//!
//! It is all off without `rewrites`, in constants, and when recording arms
//! ([`Compiler::specializes`]).

use std::{collections::HashMap, rc::Rc};

use spock_ir::{BinOp, Domain, Expr, ExprKind, FnId, LocalId, Type, UnOp};

use crate::{
    code::{Inst, Label, Op2, Reg, Src},
    compile::{Bind, Compiler, MAX_INLINED, MemoKey, R, Scope, costly, same_simple_expr},
    rt::{Arith, set_len, set_words},
    word::Word,
};

/// The most elements of a constant set that a loop is unrolled over.
const MAX_UNROLL: usize = 16;
/// The most instructions unrolled loops take in one entry: past them a loop stays a loop.
const UNROLL_BUDGET: usize = 1_500;
/// The most instructions unrolled loops take in a model. The tiers go by a model's size
/// (`Search::run`), so unrolling may not make a small model a big one.
const MODEL_UNROLL_BUDGET: usize = 3_000;
/// The most instructions made and thrown away trying to unroll loops in one entry.
const UNROLL_WASTE: usize = 4 * UNROLL_BUDGET;
/// The most elements loops are unrolled for in one entry, those of loops then thrown away too.
/// An element costs one whatever it compiles to: nested loops over a set that turns out to be
/// empty make no instructions, but as many copies as their sets' sizes multiplied.
const UNROLL_WORK: usize = 2_048;
/// The most steps a value that depends on an unrolled loop's element is folded in. There is one
/// for each element, so it is far less than a closed expression gets.
const ELEMENT_FOLD_STEPS: usize = 20_000;
/// How many such folds may run out of steps before no more are tried.
const MAX_FOLD_MISSES: usize = 8;
/// The most keys of a map that is read without being built.
const MAX_ELIDED_KEYS: usize = 256;
/// How deep the analyses here look into an expression.
const MAX_DEPTH: usize = 24;
/// The most calls in one body among which repeated ones are looked for.
const MAX_SHARED_CALLS: usize = 256;

/// The registers that hold constant words, both ways round.
#[derive(Clone, Default)]
pub(super) struct Pool {
    regs: HashMap<Word, Reg>,
    words: HashMap<Reg, Word>,
}

impl Pool {
    pub(super) fn reg(&self, w: Word) -> Option<Reg> {
        self.regs.get(&w).copied()
    }

    /// The word `reg` always holds, if it is a constant's register.
    fn word(&self, reg: Reg) -> Option<Word> {
        self.words.get(&reg).copied()
    }

    pub(super) fn insert(&mut self, w: Word, reg: Reg) {
        self.regs.insert(w, reg);
        self.words.insert(reg, w);
    }
}

/// A call that a body makes more than once with the same arguments.
struct Repeated {
    f: FnId,
    args: Vec<Expr>,
    /// The locals the arguments read.
    locals: Vec<LocalId>,
}

/// A repeated call whose arguments are bound, in the code where they are.
#[derive(Clone)]
struct Shared {
    call: Rc<Repeated>,
    /// What `call.locals` are bound to.
    binds: Vec<Bind>,
    /// Its value, or `Word::ABSENT` until a use is reached: reset where the last of its
    /// arguments is bound, so on every iteration of a loop that binds one.
    value: Reg,
    /// The code that computes it, once a use has been compiled.
    thunk: Option<Label>,
}

/// A function of the state that is a map over a constant set of keys, each of whose values
/// can only fail by reading a state's map at a key it lacks.
pub(super) struct ElidedMap {
    keys: Vec<Word>,
    /// The state's fields read, all by keys with slots: when no slot is empty, no value fails.
    fields: Vec<u32>,
}

/// What specializing keeps while compiling.
#[derive(Default)]
pub(super) struct Specialize {
    /// The repeated calls of the body being compiled.
    repeated: Option<Rc<Vec<Rc<Repeated>>>>,
    /// Those of each function's body, once looked for.
    of_fns: HashMap<FnId, Rc<Vec<Rc<Repeated>>>>,
    /// The repeated calls with a register here, innermost last.
    shared: Vec<Shared>,
    /// The instructions unrolled loops took in this entry, and in the model.
    entry_unrolled: usize,
    model_unrolled: usize,
    /// Those thrown away in this entry.
    wasted: usize,
    /// The elements unrolled in this entry, never given back.
    work: usize,
    /// Where the outermost loop being unrolled starts.
    unrolling: Option<usize>,
    fold_misses: usize,
    maps: HashMap<(FnId, Src), Option<Rc<ElidedMap>>>,
}

/// A point in the code to go back to, dropping what was compiled since.
struct Mark {
    insts: usize,
    labels: usize,
    messages: usize,
    args: usize,
    functions: usize,
    consts: usize,
    limited: usize,
    regs: u32,
    iters: u32,
    builders: u32,
    pool: Pool,
    fns: HashMap<FnId, u32>,
    pending: Vec<FnId>,
    cur_memo: Option<HashMap<MemoKey, (Reg, Label)>>,
    cur_memo_pending: Vec<(MemoKey, Reg, Label)>,
    reads: Option<crate::code::Fields>,
    shared: Vec<Shared>,
}

/// An argument that reading can't fail, so that not reading it again can't be told.
fn simple_arg(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Local(_)
        | ExprKind::Const(_)
        | ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Char(_)
        | ExprKind::Str(_)
        | ExprKind::Atom(..) => true,
        ExprKind::Field(base, _) | ExprKind::Component(base, _) => simple_arg(base),
        ExprKind::Tuple(items) | ExprKind::Struct(_, items) => items.iter().all(simple_arg),
        ExprKind::Ctor(_, _, items) => items.is_empty(),
        _ => false,
    }
}

/// Whether two arguments are the same: `same_simple_expr`, and literals and tuples of such.
fn same_arg(a: &Expr, b: &Expr) -> bool {
    let all = |xs: &[Expr], ys: &[Expr]| {
        xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same_arg(x, y))
    };
    match (&a.kind, &b.kind) {
        (ExprKind::Bool(x), ExprKind::Bool(y)) => x == y,
        (ExprKind::Int(x), ExprKind::Int(y)) => x == y,
        (ExprKind::Char(x), ExprKind::Char(y)) => x == y,
        (ExprKind::Str(x), ExprKind::Str(y)) => x == y,
        (ExprKind::Atom(t, x), ExprKind::Atom(u, y)) => (t, x) == (u, y),
        (ExprKind::Tuple(xs), ExprKind::Tuple(ys)) => all(xs, ys),
        (ExprKind::Struct(t, xs), ExprKind::Struct(u, ys)) => t == u && all(xs, ys),
        (ExprKind::Ctor(t, i, xs), ExprKind::Ctor(u, j, ys)) => (t, i) == (u, j) && all(xs, ys),
        (ExprKind::Field(x, i), ExprKind::Field(y, j))
        | (ExprKind::Component(x, i), ExprKind::Component(y, j)) => i == j && same_arg(x, y),
        _ => same_simple_expr(a, b),
    }
}

fn same_call(f: FnId, args: &[Expr], call: &Repeated) -> bool {
    call.f == f
        && call.args.len() == args.len()
        && call.args.iter().zip(args).all(|(a, b)| same_arg(a, b))
}

/// The operation of a comparison or arithmetic on two values.
fn value_op(op: BinOp) -> Option<Op2> {
    Some(match op {
        BinOp::Eq => Op2::Eq,
        BinOp::Ne => Op2::Ne,
        BinOp::Lt => Op2::Lt,
        BinOp::Le => Op2::Le,
        BinOp::Gt => Op2::Gt,
        BinOp::Ge => Op2::Ge,
        BinOp::Add => Op2::Add,
        BinOp::Sub => Op2::Sub,
        BinOp::Mul => Op2::Mul,
        BinOp::Div => Op2::Div,
        BinOp::Rem => Op2::Rem,
        _ => return None,
    })
}

/// When the left operand of `&&`, `||` or `==>` decides it, and what it is then.
fn decided(op: BinOp) -> Option<(bool, bool)> {
    match op {
        BinOp::And => Some((false, false)),
        BinOp::Or => Some((true, true)),
        BinOp::Implies => Some((false, true)),
        _ => None,
    }
}

impl<'p> Compiler<'p, '_, '_> {
    /// Whether code may be specialized here.
    pub(super) fn specializes(&self) -> bool {
        self.rewrites && !self.in_const && self.arms.is_none()
    }

    /// Starts an entry, whose unrolled loops have a budget of their own.
    pub(super) fn start_unrolling(&mut self) {
        self.special.entry_unrolled = 0;
        self.special.wasted = 0;
        self.special.work = 0;
    }

    // Values known when compiling.

    /// The word `reg` always holds, if it is known and may be used.
    pub(super) fn known(&self, reg: Reg) -> Option<Word> {
        if self.specializes() { self.pool.word(reg) } else { None }
    }

    /// `x op y` for known operands: nothing for an error, which stays where it is.
    pub(super) fn fold_op2(&mut self, op: Op2, x: Word, y: Word) -> Option<Word> {
        let ints = || Some((x.as_small()?, y.as_small()?));
        let arith = match op {
            Op2::Eq => return Some(Word::bool(x == y)),
            Op2::Ne => return Some(Word::bool(x != y)),
            Op2::Lt => return ints().map(|(x, y)| Word::bool(x < y)),
            Op2::Le => return ints().map(|(x, y)| Word::bool(x <= y)),
            Op2::Gt => return ints().map(|(x, y)| Word::bool(x > y)),
            Op2::Ge => return ints().map(|(x, y)| Word::bool(x >= y)),
            Op2::Add => Arith::Add,
            Op2::Sub => Arith::Sub,
            Op2::Mul => Arith::Mul,
            Op2::Div => Arith::Div,
            Op2::Rem => Arith::Rem,
            _ => return None,
        };
        ints()?;
        self.heap.arith(arith, x, y).ok()
    }

    /// The value of `e`, if it follows from constants and locals bound to known words by a few
    /// simple operations, none of which fails.
    pub(super) fn known_value(&mut self, e: &Expr, scope: &Scope) -> Option<Word> {
        if self.specializes() { self.known_at(e, scope, 0) } else { None }
    }

    fn known_at(&mut self, e: &Expr, scope: &Scope, depth: usize) -> Option<Word> {
        if depth > MAX_DEPTH {
            return None;
        }
        let depth = depth + 1;
        match &e.kind {
            ExprKind::Local(l) => match scope.locals[l.index()] {
                Some(Bind::Reg(r)) => self.pool.word(r),
                _ => None,
            },
            ExprKind::Field(base, i) | ExprKind::Component(base, i) => {
                let base = self.known_at(base, scope, depth)?;
                Some(self.heap.field(base, *i))
            }
            ExprKind::Tuple(items) if !items.is_empty() => {
                let items = items
                    .iter()
                    .map(|item| self.known_at(item, scope, depth))
                    .collect::<Option<Vec<_>>>()?;
                Some(self.heap.tuple(&items))
            }
            ExprKind::Unary(UnOp::Not, a) => {
                let a = self.known_at(a, scope, depth)?.as_bool()?;
                Some(Word::bool(!a))
            }
            ExprKind::Unary(UnOp::Neg, a) => {
                let n = self.known_at(a, scope, depth)?.as_small()?.checked_neg()?;
                Some(self.heap.int(n))
            }
            ExprKind::Binary(op, a, b) => {
                let x = self.known_at(a, scope, depth)?;
                if let Some((when, value)) = decided(*op) {
                    if x.as_bool()? == when {
                        return Some(Word::bool(value));
                    }
                    return self.known_at(b, scope, depth);
                }
                let op = value_op(*op)?;
                let y = self.known_at(b, scope, depth)?;
                self.fold_op2(op, x, y)
            }
            ExprKind::If { cond, then, otherwise } => {
                let cond = self.known_at(cond, scope, depth)?.as_bool()?;
                self.known_at(if cond { then } else { otherwise }, scope, depth)
            }
            ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::Char(_)
            | ExprKind::Atom(..)
            | ExprKind::Const(_) => Some(self.literal(e)),
            ExprKind::Ctor(_, _, items) if items.is_empty() => Some(self.literal(e)),
            _ => None,
        }
    }

    /// The value of `e`, worked out by running it now, if it reads only constants and locals
    /// bound to known words, and doesn't fail or take too long.
    pub(super) fn fold(&mut self, e: &Expr, scope: &Scope) -> Option<Word> {
        if !self.specializes() {
            return None;
        }
        if self.is_closed_const_root(e) {
            return self.eval_const_expr(e, scope.locals.len());
        }
        // In a subroutine the depth of calls isn't known, which a folded one would hide.
        if self.in_fn || self.special.fold_misses >= MAX_FOLD_MISSES {
            return None;
        }
        let known: Vec<(LocalId, Word)> = scope
            .locals
            .iter()
            .enumerate()
            .filter_map(|(i, bind)| match bind {
                Some(Bind::Reg(r)) => Some((LocalId(i as u32), self.pool.word(*r)?)),
                _ => None,
            })
            .collect();
        if known.is_empty() || !self.is_closed_given(e, &known) {
            return None;
        }
        let w = self.eval_const_given(e, scope.locals.len(), &known, ELEMENT_FOLD_STEPS);
        if w.is_none() {
            self.special.fold_misses += 1;
        }
        w
    }

    /// The elements of the set `w`, in order, if a loop over it may be unrolled.
    fn few_elements(&self, w: Word) -> Option<Vec<Word>> {
        if set_len(self.heap.store, w) > MAX_UNROLL {
            return None;
        }
        let mut buf = [Word::ABSENT; 56];
        Some(set_words(self.heap.store, w, &mut buf).to_vec())
    }

    // Loops over few constants.

    fn mark(&self) -> Mark {
        let code = &self.code;
        Mark {
            insts: code.insts.len(),
            labels: code.labels.len(),
            messages: code.messages.len(),
            args: code.args.len(),
            functions: code.functions.len(),
            consts: code.consts.len(),
            limited: code.limited.len(),
            regs: code.regs,
            iters: code.iters,
            builders: code.builders,
            pool: self.pool.clone(),
            fns: self.fns.clone(),
            pending: self.pending.clone(),
            cur_memo: self.cur_memo.clone(),
            cur_memo_pending: self.cur_memo_pending.clone(),
            reads: self.reads,
            shared: self.special.shared.clone(),
        }
    }

    fn go_back(&mut self, mark: Mark) {
        let code = &mut self.code;
        code.insts.truncate(mark.insts);
        code.spans.truncate(mark.insts);
        code.set_doms.retain(|pc, _| (*pc as usize) < mark.insts);
        code.labels.truncate(mark.labels);
        code.messages.truncate(mark.messages);
        code.args.truncate(mark.args);
        code.functions.truncate(mark.functions);
        code.consts.truncate(mark.consts);
        code.limited.truncate(mark.limited);
        code.regs = mark.regs;
        code.iters = mark.iters;
        code.builders = mark.builders;
        self.pool = mark.pool;
        self.fns = mark.fns;
        self.pending = mark.pending;
        self.cur_memo = mark.cur_memo;
        self.cur_memo_pending = mark.cur_memo_pending;
        self.reads = mark.reads;
        self.special.shared = mark.shared;
    }

    /// Pays for one more element of a loop being unrolled, before it is compiled. Returns
    /// whether there was enough left: if not, the loop has to be one.
    fn start_element(&mut self) -> bool {
        if self.special.work >= UNROLL_WORK {
            return false;
        }
        self.special.work += 1;
        #[cfg(test)]
        {
            self.code.unrolled_elements += 1;
        }
        true
    }

    /// Whether the loops being unrolled are over their budget.
    fn over_budget(&self) -> bool {
        let special = &self.special;
        let start = special.unrolling.unwrap_or(self.code.insts.len());
        let new = self.code.insts.len() - start;
        special.entry_unrolled + new > UNROLL_BUDGET
            || special.model_unrolled + new > MODEL_UNROLL_BUDGET
    }

    /// Compiles what `unrolled` does, which stops with `None` once over budget
    /// ([`Compiler::start_element`], [`Compiler::over_budget`]): then nothing is compiled, and the loop has to be one.
    fn try_unroll<T>(
        &mut self,
        scope: &mut Scope,
        unrolled: impl FnOnce(&mut Self, &mut Scope) -> R<Option<T>>,
    ) -> R<Option<T>> {
        if self.special.wasted > UNROLL_WASTE || self.special.work >= UNROLL_WORK {
            return Ok(None);
        }
        let mark = self.mark();
        let outer_scope = scope.clone();
        let start = mark.insts;
        let outermost = self.special.unrolling.is_none();
        if outermost {
            self.special.unrolling = Some(start);
        }
        let result = unrolled(self, scope)?;
        let made = self.code.insts.len() - start;
        if result.is_none() {
            self.special.wasted += made;
            self.go_back(mark);
            // What was bound since is in registers that are free again.
            *scope = outer_scope;
        }
        if outermost {
            self.special.unrolling = None;
            if result.is_some() {
                self.special.entry_unrolled += made;
                self.special.model_unrolled += made;
            }
        }
        Ok(result)
    }

    /// Compiles `body` once for each element of the set in `set` but those in `skip`, if they
    /// are known and few. Returns whether it did: if not, there is no new code.
    pub(super) fn unroll(
        &mut self,
        set: Reg,
        skip: &[Reg],
        scope: &mut Scope,
        body: &mut dyn FnMut(&mut Self, &mut Scope, Bind) -> R<()>,
    ) -> R<bool> {
        let Some(mut elements) = self.known(set).and_then(|w| self.few_elements(w)) else {
            return Ok(false);
        };
        let Some(skip) = skip.iter().map(|r| self.known(*r)).collect::<Option<Vec<_>>>() else {
            return Ok(false);
        };
        elements.retain(|w| !skip.contains(w));
        let done = self.try_unroll(scope, |c, scope| {
            for w in elements {
                if !c.start_element() {
                    return Ok(None);
                }
                let elem = c.konst(w);
                body(c, scope, Bind::Reg(elem))?;
                if c.over_budget() {
                    return Ok(None);
                }
            }
            Ok(Some(()))
        })?;
        Ok(done.is_some())
    }

    /// The set a fold is over, if it is known, and its elements if they are few.
    pub(super) fn known_set(
        &mut self,
        e: &Expr,
        scope: &Scope,
    ) -> Option<(Word, Option<Vec<Word>>)> {
        let w = self.known_value(e, scope).or_else(|| self.fold(e, scope))?;
        Some((w, self.few_elements(w)))
    }

    /// `term(x1) op (term(x2) op (.. base))` over `elements`, in the order and with the overflow
    /// of the loop in `Compiler::try_set_fold_loop`: terms are added to `base` from the first
    /// on, which gives the recursion's sum where no order of adding them overflows. That is
    /// known here from what the terms can be, or checked when running, and `recursion`
    /// compiles what to do otherwise.
    #[expect(clippy::too_many_arguments, reason = "the parts of a fold")]
    pub(super) fn unroll_fold(
        &mut self,
        op: Op2,
        base: Reg,
        elements: &[Word],
        local: LocalId,
        term: &Expr,
        scope: &mut Scope,
        recursion: &mut dyn FnMut(&mut Self) -> R<Reg>,
    ) -> R<Option<Reg>> {
        self.try_unroll(scope, |c, scope| {
            let magnitude = match op {
                Op2::Add => Some((Op2::AddMag, 0)),
                Op2::Mul => Some((Op2::MulMag, 1)),
                _ => None,
            };
            let fits = c.fold_fits(op, base, elements, local, term, scope);
            let mut guard = match magnitude {
                Some((mag_op, unit)) if !fits => {
                    let (unit, fallback) = (c.konst(Word::int(unit)), c.label());
                    let mag = c.op2(mag_op, unit, base);
                    c.unless_saturated(mag, fallback);
                    Some((mag_op, mag, fallback))
                }
                _ => None,
            };
            let mut acc = base;
            for w in elements {
                if !c.start_element() {
                    return Ok(None);
                }
                let elem = c.konst(*w);
                scope.set(local, Bind::Reg(elem));
                let t = c.expr(term, scope)?;
                if let Some((mag_op, mag, fallback)) = &mut guard {
                    *mag = c.op2(*mag_op, *mag, t);
                    c.unless_saturated(*mag, *fallback);
                }
                acc = match (c.known(acc), c.known(t)) {
                    (Some(x), Some(y)) if fits && let Some(w) = c.fold_op2(op, x, y) => c.konst(w),
                    (Some(x), _) if fits && op == Op2::Add && x == Word::int(0) => t,
                    (_, Some(y)) if fits && op == Op2::Add && y == Word::int(0) => acc,
                    _ => c.op2(op, acc, t),
                };
                if c.over_budget() {
                    return Ok(None);
                }
            }
            if let Some((_, _, fallback)) = guard {
                let (dst, end) = (c.reg(), c.label());
                c.emit(Inst::Move { dst, src: acc });
                c.emit(Inst::Jump { to: end });
                c.place(fallback);
                let r = recursion(c)?;
                c.emit(Inst::Move { dst, src: r });
                c.place(end);
                acc = dst;
            }
            Ok(Some(acc))
        })
    }

    fn unless_saturated(&mut self, mag: Reg, fallback: Label) {
        let sentinel = self.konst(Word::int(-1));
        let saturated = self.op2(Op2::Eq, mag, sentinel);
        self.emit(Inst::Test { cond: saturated, when: true, to: fallback });
    }

    /// Whether no order of adding (multiplying) the fold's terms and base can overflow,
    /// whatever the state.
    fn fold_fits(
        &mut self,
        op: Op2,
        base: Reg,
        elements: &[Word],
        local: LocalId,
        term: &Expr,
        scope: &mut Scope,
    ) -> bool {
        let combine: fn(u64, u64) -> Option<u64> = match op {
            Op2::Add => u64::checked_add,
            Op2::Mul => |a, b| a.checked_mul(b.max(1)),
            _ => return false,
        };
        let Some(base) = self.known(base).and_then(Word::as_small) else { return false };
        let mut total =
            if op == Op2::Mul { base.unsigned_abs().max(1) } else { base.unsigned_abs() };
        for w in elements {
            let elem = self.konst(*w);
            scope.set(local, Bind::Reg(elem));
            let Some(sum) =
                self.largest(term, scope, 0).and_then(|largest| combine(total, largest))
            else {
                return false;
            };
            total = sum;
        }
        total <= i64::MAX as u64
    }

    /// The largest magnitude of the integer `e`, if it is one of a few known ones.
    fn largest(&mut self, e: &Expr, scope: &Scope, depth: usize) -> Option<u64> {
        if depth > MAX_DEPTH {
            return None;
        }
        if let Some(w) = self.known_value(e, scope) {
            return w.as_small().map(i64::unsigned_abs);
        }
        let depth = depth + 1;
        match &e.kind {
            ExprKind::If { cond, then, otherwise } => {
                match self.known_value(cond, scope).and_then(Word::as_bool) {
                    Some(true) => self.largest(then, scope, depth),
                    Some(false) => self.largest(otherwise, scope, depth),
                    None => {
                        let then = self.largest(then, scope, depth)?;
                        Some(then.max(self.largest(otherwise, scope, depth)?))
                    }
                }
            }
            ExprKind::Let { local, value, body } => {
                let mut inner = scope.clone();
                let bind = self.known_value(value, scope).map(|w| Bind::Reg(self.konst(w)));
                inner.locals[local.index()] = bind;
                self.largest(body, &inner, depth)
            }
            ExprKind::Index(base, key) => {
                let (f, src) = self.map_of_state(base, scope)?;
                let key = self.known_value(key, scope)?;
                self.elided_map(f, src)?.keys.contains(&key).then_some(())?;
                let (value, inner) = self.map_value(f, src, key)?;
                self.largest(value, &inner, depth)
            }
            _ => None,
        }
    }

    // Maps read at a constant key.

    /// The function and the state that `e` calls it on, if that is a map over some domain
    /// computed at most once in each run of the entry.
    pub(super) fn map_of_state(&self, e: &Expr, scope: &Scope) -> Option<(FnId, Src)> {
        if !self.specializes() || self.cur_memo.is_none() {
            return None;
        }
        let (f, src) = match &e.kind {
            ExprKind::Local(l) => match scope.locals[l.index()] {
                Some(Bind::MapCall(f, src)) => return Some((f, src)),
                _ => return None,
            },
            ExprKind::Call(f, args) if args.len() == 1 => (*f, self.state_of(&args[0], scope)?),
            _ => return None,
        };
        let func = &self.p.fns[f.index()];
        (!func.recursive
            && matches!(func.body.kind, ExprKind::MapOf { .. })
            && (src == Src::Cur || self.memo_next)
            && !self.cur_memo_active.contains(&MemoKey::State(f, src)))
        .then_some((f, src))
    }

    /// The value at `key` of the map `f` of the state `src` is, and the locals it reads.
    fn map_value(&mut self, f: FnId, src: Src, key: Word) -> Option<(&'p Expr, Scope)> {
        let p = self.p;
        let func = &p.fns[f.index()];
        let ExprKind::MapOf { local, value, .. } = &func.body.kind else { return None };
        let mut inner = Scope::new(func.locals.len());
        inner.set(LocalId(0), Bind::State(src));
        let key = self.konst(key);
        inner.set(*local, Bind::Reg(key));
        Some((value, inner))
    }

    /// What skipping the map that `f` of the state `src` is needs, if it can be skipped.
    pub(super) fn elided_map(&mut self, f: FnId, src: Src) -> Option<Rc<ElidedMap>> {
        if let Some(map) = self.special.maps.get(&(f, src)) {
            return map.clone();
        }
        let mark = self.mark();
        let map = self.find_elided_map(f, src).map(Rc::new);
        self.go_back(mark);
        self.special.maps.insert((f, src), map.clone());
        map
    }

    fn find_elided_map(&mut self, f: FnId, src: Src) -> Option<ElidedMap> {
        let p = self.p;
        let func = &p.fns[f.index()];
        let ExprKind::MapOf { domain, .. } = &func.body.kind else { return None };
        let keys = self.known_keys(domain, &Scope::new(func.locals.len()))?;
        let mut fields = Vec::new();
        for key in &keys {
            let (value, mut inner) = self.map_value(f, src, *key)?;
            if !self.only_reads_slots(value, &mut inner, &mut fields, 0) {
                return None;
            }
        }
        fields.sort_unstable();
        fields.dedup();
        Some(ElidedMap { keys, fields })
    }

    fn known_keys(&mut self, domain: &Domain, scope: &Scope) -> Option<Vec<Word>> {
        let set = match domain {
            Domain::Type(ty) => self.type_values(*ty).ok()?,
            Domain::Set(set) => match self.is_literal(set) {
                true => self.literal(set),
                false => self.known_value(set, scope).or_else(|| self.fold(set, scope))?,
            },
            Domain::Seq(_) => return None,
        };
        if set_len(self.heap.store, set) > MAX_ELIDED_KEYS {
            return None;
        }
        let mut buf = [Word::ABSENT; 56];
        Some(set_words(self.heap.store, set, &mut buf).to_vec())
    }

    /// Whether evaluating `e` can only fail where a map field of the state lacks a key that
    /// has a slot. Adds those fields to `fields`. What known values rule out isn't evaluated.
    fn only_reads_slots(
        &mut self,
        e: &Expr,
        scope: &mut Scope,
        fields: &mut Vec<u32>,
        depth: usize,
    ) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        if self.known_value(e, scope).is_some() {
            return true;
        }
        let depth = depth + 1;
        match &e.kind {
            ExprKind::Index(base, key) if let Some((_, field)) = self.map_field_of(base, scope) => {
                let Some(key) = self.known_value(key, scope) else { return false };
                let layout = &self.code.layout;
                let Some(keys) = layout.fields[field as usize].keys else { return false };
                if layout.domains[keys as usize].index(self.heap.store, key).is_none() {
                    return false;
                }
                fields.push(field);
                true
            }
            ExprKind::Unary(UnOp::Not, a) => self.only_reads_slots(a, scope, fields, depth),
            ExprKind::Binary(op, a, b)
                if decided(*op).is_some()
                    || matches!(
                        op,
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                    ) =>
            {
                if !self.only_reads_slots(a, scope, fields, depth) {
                    return false;
                }
                let left = self.known_value(a, scope).and_then(Word::as_bool);
                decided(*op).is_some_and(|(when, _)| left == Some(when))
                    || self.only_reads_slots(b, scope, fields, depth)
            }
            ExprKind::If { cond, then, otherwise } => {
                self.only_reads_slots(cond, scope, fields, depth)
                    && match self.known_value(cond, scope).and_then(Word::as_bool) {
                        Some(true) => self.only_reads_slots(then, scope, fields, depth),
                        Some(false) => self.only_reads_slots(otherwise, scope, fields, depth),
                        None => {
                            self.only_reads_slots(then, scope, fields, depth)
                                && self.only_reads_slots(otherwise, scope, fields, depth)
                        }
                    }
            }
            ExprKind::Let { local, value, body } => {
                if !self.only_reads_slots(value, scope, fields, depth) {
                    return false;
                }
                let bind = match self.known_value(value, scope) {
                    Some(w) => Bind::Reg(self.konst(w)),
                    None => Bind::Reg(self.reg()),
                };
                scope.set(*local, bind);
                self.only_reads_slots(body, scope, fields, depth)
            }
            ExprKind::Tuple(items) | ExprKind::Struct(_, items) | ExprKind::Ctor(_, _, items) => {
                items.iter().all(|item| self.only_reads_slots(item, scope, fields, depth))
            }
            _ => !self.hoist.can_fail(e),
        }
    }

    /// Fails here if building the map that `f` of the state `src` is would, and otherwise
    /// builds nothing.
    pub(super) fn check_elided_map(&mut self, f: FnId, src: Src, map: &ElidedMap) {
        if !map.fields.is_empty() {
            self.memoized(MemoKey::MapFails(f, src));
        }
    }

    /// The code of [`MemoKey::MapFails`]: while the fields the map reads lack no key it can't
    /// fail, and otherwise building it is how to tell, and gives its error.
    pub(super) fn map_fails(&mut self, f: FnId, src: Src) -> R<Reg> {
        let p = self.p;
        let func = &p.fns[f.index()];
        let (build, done) = (self.label(), self.label());
        let map = self.elided_map(f, src);
        for field in map.iter().flat_map(|map| &map.fields).copied() {
            self.read(src, field);
            let Some(keys) = self.code.layout.fields[field as usize].keys else { continue };
            let keys = self.code.layout.domains[keys as usize].keys.clone();
            for key in keys {
                let (key, has) = (self.konst(key), self.reg());
                self.emit(Inst::HasSlot { dst: has, src, field, key });
                self.emit(Inst::Test { cond: has, when: false, to: build });
            }
        }
        self.emit(Inst::Jump { to: done });
        self.place(build);
        let mut inner = Scope::new(func.locals.len());
        inner.set(LocalId(0), Bind::State(src));
        self.expr(&func.body, &mut inner)?;
        self.place(done);
        Ok(self.konst(Word::TRUE))
    }

    /// `base[key]` without building the map `base` is, if `key` is a known one of its known
    /// keys and building it can't fail.
    pub(super) fn index_unbuilt(
        &mut self,
        base: &Expr,
        key: &Expr,
        scope: &mut Scope,
    ) -> R<Option<Reg>> {
        if self.inlined >= MAX_INLINED {
            return Ok(None);
        }
        if let Some((f, src)) = self.map_of_state(base, scope) {
            let Some(key) = self.known_value(key, scope) else { return Ok(None) };
            let Some(map) = self.elided_map(f, src) else { return Ok(None) };
            if !map.keys.contains(&key) {
                return Ok(None);
            }
            // A local's map was checked where it is bound.
            if matches!(base.kind, ExprKind::Call(..)) {
                self.check_elided_map(f, src, &map);
            }
            let Some((value, mut inner)) = self.map_value(f, src, key) else { return Ok(None) };
            self.inlined += 1;
            let r = self.body_of(f, value, &mut inner);
            self.inlined -= 1;
            return r.map(Some);
        }
        let ExprKind::MapOf { local, domain, value } = &base.kind else { return Ok(None) };
        let Some(key) = self.known_value(key, scope) else { return Ok(None) };
        let Some(keys) = self.known_keys(domain, scope) else { return Ok(None) };
        if !keys.contains(&key) {
            return Ok(None);
        }
        let mark = self.mark();
        let mut fields = Vec::new();
        let total = keys.iter().all(|k| {
            let mut inner = scope.clone();
            let k = self.konst(*k);
            inner.set(*local, Bind::Reg(k));
            self.only_reads_slots(value, &mut inner, &mut fields, 0)
        });
        self.go_back(mark);
        if !total || !fields.is_empty() {
            return Ok(None);
        }
        let key = self.konst(key);
        scope.set(*local, Bind::Reg(key));
        self.where_bound(*local, scope, |c, scope| c.expr(value, scope)).map(Some)
    }

    // Repeated calls.

    /// The calls of `e` worth sharing: made more than once, with arguments that are the same,
    /// to a function that loops or calls.
    fn find_repeated(&self, e: &Expr) -> Vec<Rc<Repeated>> {
        let mut calls: Vec<(FnId, Vec<Expr>)> = Vec::new();
        e.visit(&mut |e| {
            if let ExprKind::Call(f, args) = &e.kind
                && !args.is_empty()
                && args.iter().all(simple_arg)
                && calls.len() <= MAX_SHARED_CALLS
            {
                calls.push((*f, args.clone()));
            }
        });
        let mut repeated: Vec<Rc<Repeated>> = Vec::new();
        if calls.len() > MAX_SHARED_CALLS {
            return repeated;
        }
        for (i, (f, args)) in calls.iter().enumerate() {
            let func = &self.p.fns[f.index()];
            let again = calls[..i].iter().any(|(g, others)| {
                f == g
                    && args.len() == others.len()
                    && args.iter().zip(others).all(|(a, b)| same_arg(a, b))
            });
            if !again
                || func.recursive
                || func.name.starts_with("$rel_")
                || !costly(&func.body)
                || repeated.iter().any(|r| same_call(*f, args, r))
            {
                continue;
            }
            let mut locals = Vec::new();
            for arg in args {
                arg.visit(&mut |e| {
                    if let ExprKind::Local(l) = e.kind
                        && !locals.contains(&l)
                    {
                        locals.push(l);
                    }
                });
            }
            repeated.push(Rc::new(Repeated { f: *f, args: args.clone(), locals }));
        }
        repeated
    }

    /// Gives each repeated call whose arguments are all bound now, `local` the last of them, a
    /// register that has no value yet: here, so on every iteration of the loop that binds
    /// `local`.
    pub(super) fn share_calls(&mut self, local: Option<LocalId>, scope: &Scope) {
        if !self.specializes() || self.in_fn {
            return;
        }
        let Some(repeated) = self.special.repeated.clone() else { return };
        for call in repeated.iter() {
            if local.is_some_and(|l| !call.locals.contains(&l)) {
                continue;
            }
            let binds: Option<Vec<Bind>> = call
                .locals
                .iter()
                .map(|l| scope.locals.get(l.index()).copied().flatten())
                .collect();
            let Some(binds) = binds else { continue };
            // The next state changes while an action makes it.
            let reads_next = binds
                .iter()
                .any(|b| matches!(b, Bind::State(Src::Next) | Bind::StateField(Src::Next, _)));
            // `Compiler::call` memoizes a function of one state alone for the whole entry.
            let memoized = self.cur_memo.is_some()
                && call.args.len() == 1
                && self.state_of(&call.args[0], scope).is_some();
            if (reads_next && !self.memo_next)
                || memoized
                || self.shared_call(call.f, &call.args, scope).is_some()
            {
                continue;
            }
            let value = self.fresh(Word::ABSENT);
            self.special.shared.push(Shared { call: call.clone(), binds, value, thunk: None });
        }
    }

    /// Runs `f` where `local` was just bound.
    pub(super) fn where_bound<T>(
        &mut self,
        local: LocalId,
        scope: &mut Scope,
        f: impl FnOnce(&mut Self, &mut Scope) -> R<T>,
    ) -> R<T> {
        let outer = self.special.shared.len();
        self.share_calls(Some(local), scope);
        let r = f(self, scope);
        self.special.shared.truncate(outer);
        r
    }

    pub(super) fn shared_len(&self) -> usize {
        self.special.shared.len()
    }

    pub(super) fn unshare(&mut self, outer: usize) {
        self.special.shared.truncate(outer);
    }

    /// Compiles `e`, which no expression encloses, with the calls it repeats shared.
    pub(super) fn whole_expr(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        if self.special.repeated.is_some() || !self.specializes() || self.in_fn {
            return self.expr_kind(e, scope);
        }
        let repeated = self.find_repeated(e);
        if repeated.is_empty() {
            // Nothing to share in any part of it either.
            self.special.repeated = Some(Rc::new(repeated));
            let r = self.expr_kind(e, scope);
            self.special.repeated = None;
            return r;
        }
        self.sharing(Rc::new(repeated), scope, |c, scope| c.expr_kind(e, scope))
    }

    /// Compiles `body`, part of the body of `f`, with the calls that `f` repeats shared.
    pub(super) fn body_of(&mut self, f: FnId, body: &Expr, scope: &mut Scope) -> R<Reg> {
        if !self.specializes() || self.in_fn {
            return self.expr(body, scope);
        }
        let repeated = match self.special.of_fns.get(&f) {
            Some(repeated) => repeated.clone(),
            None => {
                let repeated = Rc::new(self.find_repeated(&self.p.fns[f.index()].body));
                self.special.of_fns.insert(f, repeated.clone());
                repeated
            }
        };
        self.sharing(repeated, scope, |c, scope| c.expr(body, scope))
    }

    fn sharing(
        &mut self,
        repeated: Rc<Vec<Rc<Repeated>>>,
        scope: &mut Scope,
        f: impl FnOnce(&mut Self, &mut Scope) -> R<Reg>,
    ) -> R<Reg> {
        let saved = self.special.repeated.replace(repeated);
        let outer = self.special.shared.len();
        self.share_calls(None, scope);
        let r = f(self, scope);
        self.special.shared.truncate(outer);
        self.special.repeated = saved;
        r
    }

    /// The shared call that `f(args)` is, if it is one here.
    pub(super) fn shared_call(&self, f: FnId, args: &[Expr], scope: &Scope) -> Option<usize> {
        if !self.specializes() || self.in_fn {
            return None;
        }
        self.special.shared.iter().rposition(|s| {
            same_call(f, args, &s.call)
                && s.call.locals.iter().zip(&s.binds).all(|(l, bind)| {
                    scope.locals.get(l.index()).copied().flatten().as_ref() == Some(bind)
                })
        })
    }

    /// The value of the shared call `at`, which is `f(args)`: computed by the first use reached.
    pub(super) fn use_shared(
        &mut self,
        at: usize,
        f: FnId,
        args: &[Expr],
        scope: &mut Scope,
    ) -> R<Reg> {
        let Shared { value, thunk, .. } = self.special.shared[at];
        let absent = self.konst(Word::ABSENT);
        let missing = self.op2(Op2::Eq, value, absent);
        let have = self.label();
        self.emit(Inst::Test { cond: missing, when: false, to: have });
        if let Some(thunk) = thunk {
            self.emit(Inst::Call { to: thunk });
        } else {
            let thunk = self.label();
            self.special.shared[at].thunk = Some(thunk);
            self.emit(Inst::Call { to: thunk });
            self.emit(Inst::Jump { to: have });
            self.place(thunk);
            // The uses that call this code later may not be where the calls shared since are:
            // their registers would hold what another element left there.
            let since = self.special.shared.split_off(at + 1);
            let r = self.inline_call(f, args, scope)?;
            self.special.shared.extend(since);
            self.emit(Inst::Move { dst: value, src: r });
            self.emit(Inst::Ret);
        }
        self.place(have);
        Ok(value)
    }

    /// `x[k]` for a known map and key, if it holds the key.
    pub(super) fn fold_get(&mut self, ty: spock_ir::Ty, map: Reg, key: Reg) -> Option<Reg> {
        let (map, key) = (self.known(map)?, self.known(key)?);
        if !matches!(self.p.ty(ty), Type::Map(..)) {
            return None;
        }
        let w = self.heap.get(map, key).ok()?;
        Some(self.konst(w))
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        Backend,
        code::{Build, Inst},
        compile::{CompileOptions, compile_with_options},
        rt::Heap,
        store::Store,
    };

    /// The instructions of a model whose step sets `v` to `value`.
    fn insts(value: &str, rewrites: bool) -> Vec<Inst> {
        let source = format!(
            "struct State {{ m: Map<0..3, Int>, s: Set<Int>, v: Int, b: Bool }}
            impl State {{
                action init() -> State {{ State {{ m: {{}}, s: {{}}, v: 0, b: false }} }}
                action next(self) -> State {{ Self {{ ..self, {value} }} }}
                fn below(self, k: Int) -> Int {{ {{ x for x in self.s if x < k }}.len() }}
                fn ones(self) -> Map<Int, Int> {{
                    {{ k -> if self.m[k] == 1 {{ 1 }} else {{ 0 }} for k in 0..3 }}
                }}
            }}
            model m {{ init = State::init; next = State::next; }}"
        );
        let program = spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
        let store = Store::new(12, 1);
        let mut heap = Heap::new(store.writer(0));
        let options = CompileOptions { rewrites, ..CompileOptions::default() };
        compile_with_options(&program, &[], &[], &mut heap, Backend::Vm, options)
            .expect("the spec compiles")
            .code
            .insts
            .clone()
    }

    fn loops(value: &str, rewrites: bool) -> usize {
        let is_loop = |i: &&Inst| matches!(i, Inst::IterStart { .. } | Inst::IterRange { .. });
        insts(value, rewrites).iter().filter(is_loop).count()
    }

    #[test]
    fn loops_over_few_constants_are_unrolled() {
        for (value, plain) in [
            ("b: all k in 0..3 { self.m[k] > 0 }", 1),
            ("b: exists k in 0..16 { self.v == k }", 1),
            ("s: { k + self.v for k in {1, 5} }", 1),
            ("b: all k in 0..3, j in 0..3 { self.v == k + j }", 2),
        ] {
            assert_eq!((loops(value, true), loops(value, false)), (0, plain), "{value}");
        }
        assert_eq!(loops("b: exists k in 0..17 { self.v == k }", true), 1);
    }

    #[test]
    fn a_loop_over_budget_stays_a_loop() {
        // 16 * 16 * 16 bodies are too many: the outer loops stay, and what is left is small.
        let value = "b: all i in 0..16, j in 0..16, k in 0..16 { self.v != i * j + k }";
        assert!(loops(value, true) > 0);
        assert!(insts(value, true).len() < 2 * super::UNROLL_BUDGET);
    }

    #[test]
    fn a_repeated_call_is_compiled_once() {
        let value = "b: exists k in self.s { self.below(k) == 1 || self.below(k) == 3 }";
        assert_eq!((loops(value, true), loops(value, false)), (2, 3));
    }

    #[test]
    fn a_map_read_at_a_constant_key_is_built_only_to_fail() {
        let builds = |rewrites| {
            let insts = insts("v: self.ones()[1]", rewrites);
            insts.iter().filter(|i| matches!(i, Inst::HasSlot { .. })).count()
        };
        assert_eq!((builds(true), builds(false)), (3, 0));
        let map = |i: &Inst| matches!(i, Inst::BuildFinish { kind: Build::SortedMap, .. });
        assert!(!insts("b: { k -> self.v == k for k in 0..3 }[1]", true).iter().any(map));
        assert!(insts("b: { k -> self.v == k for k in 0..3 }[1]", false).iter().any(map));
    }

    /// The iterators of the model, and the elements loops were unrolled for, where the
    /// invariant is `holds`.
    fn iterators_and_elements(holds: &str) -> (u32, usize) {
        let source = format!(
            "fn zero(n: Int) -> Int {{ if n == 0 {{ 0 }} else {{ zero(n - 1) }} }}
            struct State {{ z: Int }}
            impl State {{
                action init() -> State {{ State {{ z: 0 }} }}
                action next(self) -> State {{ self }}
                fn holds(self) -> Bool {{ {holds} }}
            }}
            model m {{ init = State::init; next = State::next; invariants = [State::holds]; }}"
        );
        let program = spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
        let store = Store::new(12, 1);
        let mut heap = Heap::new(store.writer(0));
        let options = CompileOptions { rewrites: true, ..CompileOptions::default() };
        let compiled = compile_with_options(&program, &[], &[], &mut heap, Backend::Vm, options)
            .expect("the spec compiles");
        (compiled.code.iters, compiled.code.unrolled_elements)
    }

    #[test]
    fn loops_that_compile_to_nothing_still_spend_the_budget() {
        // 16^5 copies of a loop over nothing make no instructions, over ranges and over
        // ranges less an element.
        for domain in ["0..16", "(0..16) - {3}"] {
            let binders: Vec<String> = (0..5).map(|i| format!("v{i} in {domain}")).collect();
            let holds =
                format!("self.z == 0 || all {}, k in 0..0 {{ self.z != k }}", binders.join(", "));
            let (iters, elements) = iterators_and_elements(&holds);
            assert!(iters <= 6, "{domain}: {iters} iterators");
            assert!((1..=super::UNROLL_WORK).contains(&elements), "{domain}: {elements} elements");
        }
        // Nor does working out a bound by a recursive call, which compiles a function of its
        // own for each copy, give the budget back.
        for bound in ["zero(0)", "zero(v0)"] {
            let binders: Vec<String> = (0..4).map(|i| format!("v{i} in 0..16")).collect();
            let holds = format!(
                "self.z == 0 || all {}, k in 0..{bound} {{ self.z != k }}",
                binders.join(", ")
            );
            let (iters, elements) = iterators_and_elements(&holds);
            assert!(iters <= 5, "{bound}: {iters} iterators");
            assert!((1..=super::UNROLL_WORK).contains(&elements), "{bound}: {elements} elements");
        }
        // Within budget they are gone, and take no iterators.
        for (domain, bound, copies) in
            [("0..16", "0", 16), ("(0..16) - {3}", "0", 15), ("0..16", "zero(0)", 16)]
        {
            let holds =
                format!("self.z == 0 || all i in {domain}, k in 0..{bound} {{ self.z != k + i }}");
            assert_eq!(iterators_and_elements(&holds), (0, copies), "{domain}, 0..{bound}");
        }
    }
}

//! The compiler from spock_ir to bytecode (RFD0004).
//!
//! Each action's step tree becomes code with explicit loops and branches. A yield emits the
//! state to the search, binds it for the rest of an action that called this one, or, under
//! `enabled`, says that the action has a successor. A function that doesn't recurse is
//! inlined; a recursive one is a subroutine with a frame for each call. Constants are compiled
//! and run first, so the rest of the code uses their values as literals. The state is never
//! built as a value unless the code uses it as one: `self.f` reads the field.

use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

use spock_ir::{
    ActionId, BinOp, Builtin, Domain, Expr, ExprKind, FnId, LocalId, PathStep, Pattern, Program,
    Span, Step, Ty, Type, TypeDefKind, UnOp,
};

use crate::{
    Backend,
    code::*,
    hoist::Hoist,
    layout::Layout,
    order::int_of,
    rt::{Error, ErrorKind, Heap, MAX_ELEMENTS},
    types::TypeChecks,
    vm::Native,
    vm::Vm,
    word::Word,
};

type R<T> = std::result::Result<T, Error>;

/// The most loop iterations a closed comprehension may take to be worked out while
/// compiling (`closed_value`): about a tenth of a second on the VM's loop. One that takes
/// more is computed where it runs, as any other.
const CLOSED_BUDGET: u64 = 1 << 20;

/// The most instructions a model compiles to.
const MAX_INSTS: usize = 1 << 23;
/// The most calls inlined inside one another before emitting a subroutine call (`CallFn`)
/// instead. Keeps non-recursive call chains from exhausting the compiler's call stack —
/// especially in wasm, where the stack is the JavaScript engine's (P2-BB, RFD0011).
#[cfg(not(target_arch = "wasm32"))]
const MAX_INLINED: usize = 256;
#[cfg(target_arch = "wasm32")]
const MAX_INLINED: usize = 16;
/// The most elements of a finite type whose sets `Domain::Type` enumerates.
const MAX_SET_ELEMENTS: usize = 20;

/// An action being compiled.
#[derive(Clone)]
struct Frame {
    action: ActionId,
    /// Its arguments after `self`.
    args: Vec<Bind>,
    /// Whether it names the steps it emits. A trace names a step by the innermost action it
    /// reaches through tail calls on `self`, as TLC names a step by the innermost disjunct it
    /// went through: a call on a state an action made belongs to the action that made it, so
    /// `let s = self.a(); s.b()` names the action it is in, not `b`.
    names: bool,
}

/// What a local is bound to.
#[derive(Clone, Copy, Debug)]
enum Bind {
    Reg(Reg),
    /// A state that isn't built: its fields are read from the current state or the next one.
    State(Src),
}

/// The locals of the body being compiled, by id.
struct Scope {
    locals: Vec<Option<Bind>>,
    /// The depth of each local: the level of the deepest loop of the action being compiled
    /// whose iterations can change its value, 0 for none, `UNKNOWN` when not worked out.
    depths: Vec<u32>,
}

/// The depth of a local whose value may change anywhere.
const UNKNOWN: u32 = u32::MAX;

impl Scope {
    fn new(n: usize) -> Scope {
        Scope { locals: vec![None; n], depths: vec![UNKNOWN; n] }
    }

    fn set(&mut self, id: LocalId, bind: Bind) {
        self.set_at(id, bind, UNKNOWN);
    }

    fn set_at(&mut self, id: LocalId, bind: Bind, depth: u32) {
        self.locals[id.index()] = Some(bind);
        self.depths[id.index()] = depth;
    }

    /// The depth of `e`: the deepest of the locals it reads. A local it binds itself isn't
    /// bound yet, and doesn't count.
    fn depth(&self, e: &Expr) -> u32 {
        let mut depth = 0;
        e.visit(&mut |e| {
            if let ExprKind::Local(l) = e.kind
                && self.locals[l.index()].is_some()
            {
                depth = depth.max(self.depths[l.index()]);
            }
        });
        depth
    }
}

/// The most integers in a range built when compiling.
const FOLD_MAX: usize = 1 << 12;

/// What stops a check under a symmetry where the symmetric evaluator refuses: code whose
/// answer depends on the names of a permuted type's atoms (RFD0007, "The symmetric evaluator").
const TIE: &str = "under the symmetry, this `choose` has several matches, and which one it \
                   picks depends on the atoms' names: pin one value in its condition, or drop \
                   the type from `symmetry`";
const SUM: &str = "under the symmetry, this sum's positive or negative values add up past an \
                   `Int`, so whether it overflows depends on the order of the atoms' names";
const SEQ_OF: &str = "under a symmetry, a sequence comprehension can't range over a set or a \
                      type that holds atoms the symmetry renames: it would list them in the \
                      order of their names. Range over a sequence, or build a set";

/// The element of `e`, if it is a set literal with one.
/// Whether a domain is a range the code loops over without building it (`Compiler::each`).
fn is_range(domain: &Domain) -> bool {
    matches!(
        domain,
        Domain::Set(set)
            if matches!(set.kind, ExprKind::Builtin(Builtin::RangeSet | Builtin::RangeSetExcl, _))
    )
}

/// Whether loops over `domains` can run more times than a collection that exists has
/// elements: there are several, or the one is over a range. What a comprehension collects in
/// such loops is limited (`Code::limited`); `Hoist::can_fail` knows the same of it.
pub(crate) fn unbounded<'d>(mut domains: impl Iterator<Item = &'d Domain>) -> bool {
    match (domains.next(), domains.next()) {
        (None, _) => false,
        (Some(only), None) => is_range(only),
        (Some(_), Some(_)) => true,
    }
}

/// Whether each combination of the binders' values can be read back from `value`, which
/// can't fail: it is built of tuples and structs of the binders, their components and fields,
/// lets of those, and literals. Distinct combinations then give distinct values, since a
/// domain's elements are distinct, so `{ value for binders if filter }` has as many elements
/// as there are combinations for which `filter` holds, and counting them needs no set.
fn reads_back(p: &Program, value: &Expr, binders: &[(LocalId, Domain)]) -> bool {
    // A sequence's elements needn't be distinct.
    if binders.iter().any(|(_, d)| matches!(d, Domain::Seq(_))) {
        return false;
    }
    /// A binder and the components or fields to its part, outermost first.
    type Path = (LocalId, Vec<u32>);
    fn walk(
        e: &Expr,
        lets: &mut Vec<(LocalId, Path)>,
        binders: &[LocalId],
        leaves: &mut Vec<Path>,
    ) -> bool {
        if let Some(path) = path_of(e, lets, binders) {
            leaves.push(path);
            return true;
        }
        match &e.kind {
            ExprKind::Bool(_) | ExprKind::Int(_) | ExprKind::Atom(..) | ExprKind::Const(_) => true,
            ExprKind::Tuple(items) | ExprKind::Struct(_, items) => {
                items.iter().all(|item| walk(item, lets, binders, leaves))
            }
            ExprKind::Let { local, value, body } => {
                let Some(path) = path_of(value, lets, binders) else { return false };
                lets.push((*local, path));
                let ok = walk(body, lets, binders, leaves);
                lets.pop();
                ok
            }
            _ => false,
        }
    }
    fn path_of(e: &Expr, lets: &[(LocalId, Path)], binders: &[LocalId]) -> Option<Path> {
        match &e.kind {
            ExprKind::Local(l) if binders.contains(l) => Some((*l, Vec::new())),
            ExprKind::Local(l) => lets.iter().rev().find(|(m, _)| m == l).map(|(_, p)| p.clone()),
            ExprKind::Component(base, i) | ExprKind::Field(base, i) => {
                let (l, mut steps) = path_of(base, lets, binders)?;
                steps.push(*i);
                Some((l, steps))
            }
            _ => None,
        }
    }
    // Whether the part at `path`, of type `ty`, can be read back from `leaves`: it is one, or
    // it is a tuple or a struct each of whose parts can.
    fn covered(p: &Program, leaves: &[Path], path: &mut Path, ty: Ty) -> bool {
        if leaves.contains(path) {
            return true;
        }
        let parts: Vec<Ty> = match p.ty(ty) {
            Type::Tuple(items) => items.clone(),
            Type::Def(id) => match &p.types[id.index()].kind {
                TypeDefKind::Struct(fields) => fields.iter().map(|f| f.ty).collect(),
                _ => return false,
            },
            _ => return false,
        };
        // A struct or tuple without parts has one value.
        parts.iter().enumerate().all(|(i, &part)| {
            path.1.push(i as u32);
            let ok = covered(p, leaves, path, part);
            path.1.pop();
            ok
        })
    }
    let locals: Vec<LocalId> = binders.iter().map(|(l, _)| *l).collect();
    let mut leaves = Vec::new();
    if !walk(value, &mut Vec::new(), &locals, &mut leaves) {
        return false;
    }
    binders.iter().all(|(local, domain)| {
        let ty = match domain {
            Domain::Type(ty) => *ty,
            Domain::Set(set) | Domain::Seq(set) => match p.ty(set.ty) {
                Type::Set(elem) | Type::Seq(elem) => *elem,
                _ => return false,
            },
        };
        covered(p, &leaves, &mut (*local, Vec::new()), ty)
    })
}

/// Whether `step` calls an action on `local`'s state: steps from it.
fn steps_from(step: &Step, local: LocalId) -> bool {
    let mut todo = vec![step];
    while let Some(step) = todo.pop() {
        match step {
            Step::Yield(_) | Step::Stop => {}
            Step::Let { then, .. } | Step::OneOf { then, .. } => todo.push(then),
            Step::Random { .. } => {}
            Step::Any(branches) => todo.extend(branches),
            Step::If { then, otherwise, .. } => todo.extend([&**then, &**otherwise]),
            Step::Match { arms, .. } => todo.extend(arms.iter().map(|(_, arm)| arm)),
            Step::Bind { args, then, .. } => {
                if args.first().is_some_and(|a| matches!(a.kind, ExprKind::Local(l) if l == local))
                {
                    return true;
                }
                todo.push(then);
            }
        }
    }
    false
}

fn only_element(e: &Expr) -> Option<&Expr> {
    match &e.kind {
        ExprKind::Set(elements) if elements.len() == 1 => Some(&elements[0]),
        _ => None,
    }
}

/// What a binary operation does once its left operand is in a register.
enum AfterLeft<'e> {
    /// `a && b`, `a || b` and `a ==> b`: `right` unless `a` is `when`, and then `value`.
    Short { when: bool, value: bool, right: &'e Expr },
    /// `op` of `a` and `right`.
    Op2 { op: Op2, right: &'e Expr },
}

/// What `a op b` does once `a` is in a register, if it compiles `a` before anything else, as
/// all but `x in s` and `{x} | s` do.
fn after_left<'e>(op: BinOp, a: &'e Expr, b: &'e Expr) -> Option<AfterLeft<'e>> {
    let short = |when, value| Some(AfterLeft::Short { when, value, right: b });
    let op = match op {
        BinOp::And => return short(false, false),
        BinOp::Or => return short(true, true),
        BinOp::Implies => return short(false, true),
        BinOp::In => return None,
        // A set with one element more or less, without building `{x}`.
        BinOp::Union | BinOp::Diff if let Some(x) = only_element(b) => {
            let op = if op == BinOp::Union { Op2::With } else { Op2::Without };
            return Some(AfterLeft::Op2 { op, right: x });
        }
        BinOp::Union if only_element(a).is_some() => return None,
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
        BinOp::Union => Op2::Union,
        BinOp::Intersect => Op2::Intersect,
        BinOp::Diff => Op2::Diff,
        BinOp::Subset => Op2::Subset,
        BinOp::Concat => Op2::Concat,
    };
    Some(AfterLeft::Op2 { op, right: b })
}

/// Whether `e` loops or calls, so that computing it once is worth a cache.
fn costly(e: &Expr) -> bool {
    let mut costly = false;
    e.visit(&mut |e| {
        costly |= matches!(
            e.kind,
            ExprKind::Quant { .. }
                | ExprKind::SetOf { .. }
                | ExprKind::SeqOf { .. }
                | ExprKind::SumOf { .. }
                | ExprKind::MapOf { .. }
                | ExprKind::Choose { .. }
                | ExprKind::Call(..)
                | ExprKind::Enabled(..)
        );
    });
    costly
}

/// How the next state gets a field.
#[derive(Clone, Copy)]
enum Write {
    /// Copied from the current state when the state is emitted.
    Copy,
    /// Stored from a register when the state is emitted.
    Reg(Reg),
    /// Already written into the next state.
    Done,
}

/// Where a step's yields go.
#[derive(Clone, Copy)]
enum Yield {
    /// To the search, as the action `action` made it.
    Emit,
    /// Into `reg`, then into the rest of the calling action, the subroutine at `at`.
    Cont { reg: Reg, at: Label },
    /// For `enabled`: set `reg` to true, unwind to `mark` and jump to `done`.
    Flag { reg: Reg, mark: Reg, done: Label },
}

/// Machine code for `code`, run from the instructions `entries` (RFD0004, slice 5), or none
/// when `backend` is the VM's loop, which runs it then (RFD0011).
fn machine_code(
    backend: Backend,
    code: &Code,
    entries: &[usize],
    store: &crate::store::Store,
) -> R<Option<Native>> {
    match backend {
        Backend::Vm => Ok(None),
        Backend::MachineCode => native(code, entries, store).map(Some),
    }
}

#[cfg(not(target_family = "wasm"))]
fn native(code: &Code, entries: &[usize], store: &crate::store::Store) -> R<Native> {
    Native::compile(code, entries, store)
        .map_err(|e| Error::new(format!("the engine couldn't make machine code: {e}")))
}

#[cfg(target_family = "wasm")]
fn native(_: &Code, _: &[usize], _: &crate::store::Store) -> R<Native> {
    Err(Error::new("wasm can't run machine code made at run time: check with the VM's loop"))
}

/// Compiles `program` for the search, with `initial` checked on every initial state, and
/// `live`, each with how many states it takes and how many arguments after them, for the
/// liveness check. Its constants are run, and interned in `heap`. With `arms`, each arm of a
/// decision marks itself taken (`Inst::Hit`, `Code::arms`).
pub(crate) fn compile(
    program: &Program,
    initial: &[FnId],
    live: &[(FnId, usize, usize)],
    heap: &mut Heap,
    backend: Backend,
    arms: bool,
    gates: Option<usize>,
) -> R<Compiled> {
    let model = &program.model;
    let unsupported = |what: &str| -> R<Compiled> {
        Err(Error::new(format!("the engine doesn't check {what} yet")).at(model.span))
    };
    // A view changes which states count, so a check without it would give other answers.
    if model.view.is_some() {
        return unsupported("views");
    }
    for def in &program.types {
        if matches!(def.kind, TypeDefKind::Abstract) {
            return Err(Error::new(format!(
                "type {} is unbound: bind `type {} = {{a, b}};` for `spock check`, or run \
                 `spock prove` / `spock check --symbolic`",
                def.name, def.name
            ))
            .at(def.span));
        }
    }
    for k in &program.consts {
        if k.value.is_none() {
            return Err(Error::new(format!(
                "constant {} is unbound: bind `const {} = ..;` for `spock check`, or run \
                 `spock prove` / `spock check --symbolic`",
                k.name, k.name
            ))
            .at(k.span));
        }
    }
    let mut c = Compiler::new(program, heap, backend);
    c.constants()?;
    c.hoist.ints = c.consts.iter().map(|w| w.as_small()).collect();
    c.code.layout = Layout::new(program, c.heap, &c.consts);
    let types = TypeChecks::new(program, &c.code.layout, |bound| {
        int_of(c.heap.store, c.consts[bound.index()])
    });
    types.constants(program, c.heap.store, &c.consts)?;
    c.splits = true;
    let init = c.action_entry(model.init, false)?;
    c.splits = false;
    // Arms are the steps' decisions: `next`'s, not the constants' or `init`'s, which every
    // run takes before its first step.
    c.arms = arms.then(HashMap::new);
    c.gates = gates;
    let next = c.action_entry(model.next, true)?;
    c.gates = None;
    let log = model.log.map(|id| c.log_entry(id)).transpose()?;
    // Arms are the steps' decisions: the checks below (invariants, properties, constraints)
    // compile none. A recursive function, compiled once below, has its arms whoever calls it.
    let arms = c.arms.take();
    let mut checks = |fns: &[FnId], srcs: &[Src]| -> R<Vec<Predicate>> {
        fns.iter()
            .map(|f| {
                let (entry, reads) = c.predicate(*f, srcs)?;
                Ok(Predicate { name: program.fns[f.index()].name.clone(), entry, reads })
            })
            .collect()
    };
    let assumptions = checks(&model.assumptions, &[])?;
    let mut inv_ids = model.invariants.clone();
    for &fid in &model.inductive {
        if !inv_ids.contains(&fid) {
            inv_ids.push(fid);
        }
    }
    let invariants = checks(&inv_ids, &[Src::Cur])?;
    let initial = checks(initial, &[Src::Cur])?;
    let step_properties = checks(&model.step_properties, &[Src::Cur, Src::Next])?;
    let constraints = checks(&model.constraints, &[Src::Cur])?;
    let step_constraints = checks(&model.step_constraints, &[Src::Cur, Src::Next])?;
    let terminal = model
        .terminal
        .map(|f| {
            let (entry, reads) = c.predicate(f, &[Src::Cur])?;
            Ok(Predicate { name: program.fns[f.index()].name.clone(), entry, reads })
        })
        .transpose()?;
    let mut params = HashMap::new();
    for &(f, states, extra) in live {
        let param = c.parametric(f, &[Src::Cur, Src::Next][..states], extra)?;
        params.insert(f, param);
    }
    c.arms = arms;
    c.functions()?;
    c.code.resolve();
    // Every entry the search, the checks and the liveness check run.
    let predicates =
        [&assumptions, &invariants, &initial, &step_properties, &constraints, &step_constraints];
    let entries = [init, next]
        .into_iter()
        .chain(log.iter().map(|p| p.entry))
        .chain(predicates.into_iter().flatten().map(|p| p.entry))
        .chain(terminal.iter().map(|p| p.entry))
        .chain(params.values().map(|p| p.entry))
        .map(|e| c.code.pos(e.at))
        .collect::<Vec<_>>();
    c.code.native = machine_code(c.backend, &c.code, &entries, c.heap.store)?;
    let vars = c.code.layout.slots;
    Ok(Compiled {
        code: c.code,
        vars,
        init,
        next,
        log,
        assumptions,
        types,
        invariants,
        initial,
        step_properties,
        constraints,
        step_constraints,
        params,
        consts: std::mem::take(&mut c.consts),
        symmetry: None,
        deadlock: model.deadlock,
        terminal,
    })
}

struct Compiler<'p, 'h, 's> {
    p: &'p Program,
    heap: &'h mut Heap<'s>,
    code: Code,
    consts: Vec<Word>,
    /// Recursive functions with code, or code to come: their index in `code.functions`.
    fns: HashMap<FnId, u32>,
    pending: Vec<FnId>,
    /// The subroutine functions a step calls, directly or through others: those with arms.
    stepped: HashSet<FnId>,
    type_values: HashMap<Ty, Word>,
    masks: HashMap<Vec<u32>, u32>,
    /// The register that holds each constant word, in `code.consts`.
    pool: HashMap<Word, Reg>,
    /// While compiling a predicate of one state: the fields of it the code reads.
    reads: Option<Fields>,
    /// The loops of the action being compiled that enclose the code being compiled, outside
    /// in: the iterator of each. A local the loop at level `n` binds has depth `n`.
    loops: Vec<u32>,
    hoist: Hoist<'p>,
    /// Each action's body with what can leave its loops moved out of them.
    bodies: Bodies,
    /// Where an error in the code emitted now is reported.
    span: Span,
    /// The actions being compiled, inside one another: to catch an action calling itself, and
    /// to name the action that emits each state.
    actions: Vec<Frame>,
    inlined: usize,
    /// Whether the code being compiled is the model's `log` action's (RFD0008 Slice 2): a step
    /// it emits is named by the call the log action made, not the innermost one (#45).
    log_naming: bool,
    /// In the log action: the calls on `self` it binds to a local, by the local, to name a
    /// step that yields that local.
    bound_calls: HashMap<LocalId, Frame>,
    /// Whether the code being compiled is `init`'s, whose choices are split among workers.
    splits: bool,
    /// What runs the code, its constants' too.
    backend: Backend,
    /// Whether a closed comprehension is being worked out now (`closed_value`), which
    /// compiles it as any other.
    folding: bool,
    /// Whether the action body being compiled is an `enabled` that `Builtin::Defined` wraps
    /// directly: each branch of an `any` and each iteration of a choice is its own `Try`
    /// region, so a branch that is undefined only yields nothing.
    lenient: bool,
    /// The goal action of the `Builtin::Defined` being compiled, if any: the owner of the
    /// `Try` regions in it.
    owner: Option<ActionId>,
    /// Which types can hold an atom the model's symmetry permutes, if it has one
    /// (`atom_ordered`).
    permuted: Option<crate::symmetry::Mentions>,
    /// With `spock check --arms`: each arm's place in `Code::arms`. One arm per place in
    /// the source, however often the compiler inlines the function it is in.
    arms: Option<HashMap<crate::report::Arm, u32>>,
    /// With goals gated (a cover's walks): the first goal action. Each bind of a goal action
    /// in `next` is behind a `Gate` (`Code::gates`).
    gates: Option<usize>,
}

/// The bodies of the actions compiled, each with what can leave its loops moved out of it.
/// They're copies, as deep as their lets, `require`s and `else if`s, deeper than wasm's stack
/// holds their drop glue in some engines (RFD0011), so they're dropped in a loop, as the
/// program is (`spock_ir::drop_step`).
#[derive(Default)]
struct Bodies(HashMap<ActionId, Rc<Step>>);

impl Drop for Bodies {
    fn drop(&mut self) {
        for (_, body) in self.0.drain() {
            // The compiler holds no other copy of a body once it's done.
            if let Ok(body) = Rc::try_unwrap(body) {
                spock_ir::drop_step(body);
            }
        }
    }
}

impl<'p, 'h, 's> Compiler<'p, 'h, 's> {
    fn new(p: &'p Program, heap: &'h mut Heap<'s>, backend: Backend) -> Self {
        Compiler {
            p,
            heap,
            backend,
            folding: false,
            code: Code::default(),
            consts: Vec::new(),
            fns: HashMap::new(),
            pending: Vec::new(),
            stepped: HashSet::new(),
            type_values: HashMap::new(),
            masks: HashMap::new(),
            pool: HashMap::new(),
            reads: None,
            loops: Vec::new(),
            hoist: Hoist::new(p),
            bodies: Bodies::default(),
            span: p.model.span,
            actions: Vec::new(),
            inlined: 0,
            log_naming: false,
            bound_calls: HashMap::new(),
            splits: false,
            lenient: false,
            owner: None,
            permuted: crate::symmetry::Mentions::of_model(p),
            arms: None,
            gates: None,
        }
    }

    /// Marks arm `index` of the decision at `decision` taken, when arms are recorded. Not
    /// while working out a closed value, whose arms the search never takes.
    fn hit(&mut self, decision: Span, kind: crate::report::ArmKind, index: u32, of: u32) {
        if self.folding {
            return;
        }
        let Some(arms) = &mut self.arms else { return };
        let arm = crate::report::Arm { decision, kind, index, of };
        let at = *arms.entry(arm).or_insert_with(|| {
            self.code.arms.push(arm);
            self.code.hits.push(std::sync::atomic::AtomicBool::new(false));
            self.code.arms.len() as u32 - 1
        });
        self.emit(Inst::Hit { arm: at });
    }

    fn error(&self, message: impl Into<String>) -> Error {
        Error::new(message).at(self.span)
    }

    fn emit(&mut self, inst: Inst) {
        self.code.insts.push(inst);
        self.code.spans.push(self.span);
    }

    fn reg(&mut self) -> Reg {
        self.code.regs += 1;
        self.code.regs - 1
    }

    fn label(&mut self) -> Label {
        self.code.labels.push(u32::MAX);
        Label(self.code.labels.len() as u32 - 1)
    }

    fn place(&mut self, label: Label) {
        self.code.labels[label.0 as usize] = self.code.insts.len() as u32;
    }

    /// A register that holds `w`, which no instruction may write.
    fn konst(&mut self, w: Word) -> Reg {
        if let Some(reg) = self.pool.get(&w) {
            return *reg;
        }
        let reg = self.reg();
        self.code.consts.push((reg, w));
        self.pool.insert(w, reg);
        reg
    }

    /// A register of its own set to `w` each time the code gets here, for code that writes
    /// it after.
    fn fresh(&mut self, w: Word) -> Reg {
        let dst = self.reg();
        self.emit(Inst::Const { dst, w });
        dst
    }

    fn op1(&mut self, op: Op1, a: Reg) -> Reg {
        let dst = self.reg();
        self.emit(Inst::Op1 { op, dst, a });
        dst
    }

    fn op2(&mut self, op: Op2, a: Reg, b: Reg) -> Reg {
        let dst = self.reg();
        self.emit(Inst::Op2 { op, dst, a, b });
        dst
    }

    fn fail(&mut self, message: &str, kind: ErrorKind) {
        self.code.messages.push((message.to_string(), kind));
        let message = self.code.messages.len() as u32 - 1;
        self.emit(Inst::Fail { message });
    }

    fn mask(&mut self, vars: Vec<u32>) -> u32 {
        if let Some(m) = self.masks.get(&vars) {
            return *m;
        }
        self.code.masks.push(vars.clone());
        let m = self.code.masks.len() as u32 - 1;
        self.masks.insert(vars, m);
        m
    }

    fn check_size(&self) -> R<()> {
        if self.code.insts.len() > MAX_INSTS {
            return Err(
                self.error(format!("the model compiles to more than {MAX_INSTS} instructions"))
            );
        }
        Ok(())
    }

    fn bound(&self, scope: &Scope, id: LocalId) -> R<Bind> {
        scope.locals[id.index()].ok_or_else(|| self.error(format!("local {} isn't bound", id.0)))
    }

    // Entries.

    /// Runs each constant, in order, and keeps its value.
    fn constants(&mut self) -> R<()> {
        let p = self.p;
        for k in &p.consts {
            let main = std::mem::take(&mut self.code);
            let fns = std::mem::take(&mut self.fns);
            let pool = std::mem::take(&mut self.pool);
            self.span = k.span;
            let at = self.label();
            self.place(at);
            let mut scope = Scope::new(k.locals.len());
            let Some(value) = &k.value else {
                return Err(Error::new(format!("constant {} is unbound", k.name)).at(k.span));
            };
            let result = self.expr(value, &mut scope)?;
            self.emit(Inst::Ret);
            self.functions()?;
            self.code.resolve();
            let mut code = std::mem::replace(&mut self.code, main);
            self.fns = fns;
            self.pool = pool;
            code.native = machine_code(self.backend, &code, &[code.pos(at)], self.heap.store)?;
            let mut vm = Vm::new(&code, 0);
            vm.run(self.heap, &Entry { at, result }, &[], &mut |_, _, _| Ok(true))
                .map_err(|e| e.context(&format!("the constant {}", k.name)))?;
            self.consts.push(vm.regs[result as usize]);
        }
        Ok(())
    }

    /// The value of `e`, a comprehension that reads nothing but its own binders and lets,
    /// constants and literals (`closed`), worked out now, so that code that runs it many
    /// times, as a function called for each cell of each state, uses the value instead.
    /// `None` if working it out fails: the code then fails where and if it runs, as before.
    /// It runs on the VM's loop, which is equal to the machine code (RFD0011) and needs none
    /// compiled for a run this short, within [`CLOSED_BUDGET`] loop iterations: past them it
    /// is `None` too, so a large comprehension costs no more to compile than any other.
    fn closed_value(&mut self, e: &Expr, locals: usize) -> Option<Word> {
        let main = std::mem::take(&mut self.code);
        let fns = std::mem::take(&mut self.fns);
        let pool = std::mem::take(&mut self.pool);
        let span = self.span;
        let at = self.label();
        self.place(at);
        self.folding = true;
        let result = self.expr(e, &mut Scope::new(locals)).ok();
        self.folding = false;
        if result.is_some() {
            self.emit(Inst::Ret);
        }
        // A closed comprehension calls nothing (`closed`), so this code has no subroutines,
        // and the functions pending are the main code's, to compile there.
        let mut code = std::mem::replace(&mut self.code, main);
        self.fns = fns;
        self.pool = pool;
        self.span = span;
        let result = result?;
        code.resolve();
        let mut vm = Vm::budgeted(&code, 0, CLOSED_BUDGET);
        vm.run(self.heap, &Entry { at, result }, &[], &mut |_, _, _| Ok(true)).ok()?;
        Some(vm.regs[result as usize])
    }

    /// Whether `e` reads no local but those it binds itself, no constant not yet worked out,
    /// and calls nothing: its value is the same wherever and whenever it runs.
    fn closed(&self, e: &Expr) -> bool {
        let (mut bound, mut read) = (Vec::new(), Vec::new());
        let mut ok = true;
        e.visit(&mut |e| match &e.kind {
            ExprKind::Local(l) => read.push(*l),
            ExprKind::Const(id) => ok &= id.index() < self.consts.len(),
            ExprKind::Call(..) | ExprKind::Match { .. } | ExprKind::Enabled(..) => ok = false,
            ExprKind::Let { local, .. }
            | ExprKind::Choose { local, .. }
            | ExprKind::MapOf { local, .. } => bound.push(*local),
            ExprKind::Quant { binders, .. }
            | ExprKind::SetOf { binders, .. }
            | ExprKind::SeqOf { binders, .. }
            | ExprKind::SumOf { binders, .. } => bound.extend(binders.iter().map(|(l, _)| *l)),
            _ => {}
        });
        ok && read.iter().all(|l| bound.contains(l))
    }

    fn action_entry(&mut self, id: ActionId, has_self: bool) -> R<Entry> {
        let p = self.p;
        let a = &p.actions[id.index()];
        self.span = a.span;
        let at = self.label();
        self.place(at);
        let mut scope = Scope::new(a.locals.len());
        if has_self {
            scope.set_at(LocalId(0), Bind::State(Src::Cur), 0);
        }
        self.actions.push(Frame { action: id, args: Vec::new(), names: true });
        let body = self.body(id);
        self.step(&body, &mut scope, Yield::Emit)?;
        self.actions.pop();
        self.emit(Inst::Ret);
        self.check_size()?;
        Ok(Entry { at, result: 0 })
    }

    /// The model's `log` action, `(self, line) -> State`: from the current state, with the
    /// line in the one register of its parameters (RFD0008 Slice 2).
    fn log_entry(&mut self, id: ActionId) -> R<Param> {
        let p = self.p;
        let a = &p.actions[id.index()];
        self.span = a.span;
        let at = self.label();
        self.place(at);
        let mut scope = Scope::new(a.locals.len());
        scope.set_at(LocalId(0), Bind::State(Src::Cur), 0);
        let line = self.reg();
        scope.set(LocalId(1), Bind::Reg(line));
        self.actions.push(Frame { action: id, args: Vec::new(), names: true });
        let body = self.body(id);
        self.log_naming = true;
        let stepped = self.step(&body, &mut scope, Yield::Emit);
        self.log_naming = false;
        self.bound_calls.clear();
        stepped?;
        self.actions.pop();
        self.emit(Inst::Ret);
        self.check_size()?;
        Ok(Param { entry: Entry { at, result: 0 }, params: vec![line] })
    }

    /// A check on the state, or on a step: `self`, and `next`, read the fields of `srcs`.
    /// A predicate's code, and the fields of the state it reads: all of them for one on a
    /// step.
    fn predicate(&mut self, f: FnId, srcs: &[Src]) -> R<(Entry, Fields)> {
        let p = self.p;
        let func = &p.fns[f.index()];
        self.span = func.span;
        let at = self.label();
        self.place(at);
        let mut scope = Scope::new(func.locals.len());
        for (i, src) in srcs.iter().enumerate() {
            scope.set(LocalId(i as u32), Bind::State(*src));
        }
        self.reads = (srcs == [Src::Cur]).then_some(Fields::NONE);
        let result = self.expr(&func.body, &mut scope)?;
        let reads = self.reads.take().unwrap_or(Fields::ALL);
        self.emit(Inst::Ret);
        self.check_size()?;
        Ok((Entry { at, result }, reads))
    }

    /// Compiles `f`, whose first locals are the states `srcs` and whose next `extra` are
    /// arguments, for the liveness check to run with any arguments (RFD0006).
    fn parametric(&mut self, f: FnId, srcs: &[Src], extra: usize) -> R<Param> {
        let p = self.p;
        let func = &p.fns[f.index()];
        self.span = func.span;
        let at = self.label();
        self.place(at);
        let mut scope = Scope::new(func.locals.len());
        for (i, src) in srcs.iter().enumerate() {
            scope.set(LocalId(i as u32), Bind::State(*src));
        }
        let params: Vec<Reg> = (0..extra)
            .map(|i| {
                let r = self.reg();
                scope.set(LocalId((srcs.len() + i) as u32), Bind::Reg(r));
                r
            })
            .collect();
        self.reads = None;
        let result = self.expr(&func.body, &mut scope)?;
        self.emit(Inst::Ret);
        self.check_size()?;
        Ok(Param { entry: Entry { at, result }, params })
    }

    /// Notes that the code reads field `i` of the state `src`, for the predicate being
    /// compiled. Every read of a state goes through here: a field loaded or built whole, or
    /// a key of a map field read from its slots.
    fn read(&mut self, src: Src, i: u32) {
        if let (Src::Cur, Some(reads)) = (src, &mut self.reads) {
            reads.0 |= Fields::of(i as usize).0;
        }
    }

    /// Compiles the subroutine functions called so far (recursive, or past `MAX_INLINED`),
    /// each into registers of its own.
    fn functions(&mut self) -> R<()> {
        // With arms on, first the subroutines a step calls (`stepped`, which grows as they
        // are compiled), with arms; then the rest, which only checks and `init` call, without.
        while let Some(i) = self.pending.iter().rposition(|f| self.stepped.contains(f)) {
            let f = self.pending.remove(i);
            self.function(f)?;
        }
        let arms = self.arms.take();
        while let Some(f) = self.pending.pop() {
            self.function(f)?;
        }
        self.arms = arms;
        Ok(())
    }

    fn function(&mut self, f: FnId) -> R<()> {
        let p = self.p;
        {
            let func = &p.fns[f.index()];
            let index = self.fns[&f] as usize;
            let (regs, iters, builders) = (self.code.regs, self.code.iters, self.code.builders);
            let mut scope = Scope::new(func.locals.len());
            let params: Vec<Reg> = (0..func.params)
                .map(|i| {
                    let r = self.reg();
                    scope.set(LocalId(i), Bind::Reg(r));
                    r
                })
                .collect();
            self.span = func.span;
            let at = self.code.functions[index].at;
            self.place(at);
            let result = self.expr(&func.body, &mut scope)?;
            self.emit(Inst::RetFn { src: result });
            self.check_size()?;
            let code = &mut self.code;
            code.functions[index] = FnCode {
                at,
                params,
                regs: (regs, code.regs),
                iters: (iters, code.iters),
                builders: (builders, code.builders),
            };
        }
        Ok(())
    }

    // Steps.

    /// `s`. Lets, `require`s and `else if`s nest each in the last, as deep as a spec writes
    /// them, deeper than wasm's stack holds in some engines (RFD0011), so down a chain of them
    /// in a loop, to the code the recursion would emit. A `require` is an `if` whose `else`
    /// stops, and the chain goes on in its `then`; after an `else if`, in its `else`. The
    /// labels after the `if`s are placed at the chain's end, the last `if`'s first.
    fn step(&mut self, s: &Step, scope: &mut Scope, y: Yield) -> R<()> {
        let mut labels = Vec::new();
        let mut s = s;
        loop {
            match s {
                Step::Let { local, value, then } => {
                    let depth = scope.depth(value);
                    let bind = match self.cache_level(value, depth) {
                        Some(level) => Bind::Reg(self.cached(value, scope, level)?),
                        None => self.bind_value(value, scope)?,
                    };
                    scope.set_at(*local, bind, depth);
                    s = then;
                }
                Step::If { cond, then, otherwise } => {
                    let c = match self.cache_level(cond, scope.depth(cond)) {
                        Some(level) => self.cached(cond, scope, level)?,
                        None => self.expr(cond, scope)?,
                    };
                    let (other, end) = (self.label(), self.label());
                    self.emit(Inst::Test { cond: c, when: false, to: other });
                    if matches!(**otherwise, Step::Stop) {
                        // A `require`: its guard, not a decision.
                        labels.extend([end, other]);
                        s = then;
                    } else {
                        self.hit(cond.span, crate::report::ArmKind::If, 0, 2);
                        self.step(then, scope, y)?;
                        self.emit(Inst::Jump { to: end });
                        self.place(other);
                        self.hit(cond.span, crate::report::ArmKind::If, 1, 2);
                        labels.push(end);
                        s = otherwise;
                    }
                }
                _ => {
                    self.step_one(s, scope, y)?;
                    break;
                }
            }
        }
        for label in labels.into_iter().rev() {
            self.place(label);
        }
        Ok(())
    }

    /// `s`, but for a `let` or an `if`, which [`Compiler::step`] takes.
    fn step_one(&mut self, s: &Step, scope: &mut Scope, y: Yield) -> R<()> {
        match s {
            Step::Let { .. } | Step::If { .. } => unreachable!("`step` takes lets and ifs"),
            Step::Yield(e) => self.yield_state(e, scope, y),
            Step::Stop => Ok(()),
            Step::OneOf { local, domain, then } if self.splits => {
                let nested = self.has_choice(then);
                let it = self.code.iters;
                self.each(domain, scope, |c, scope, elem| {
                    let skip = c.label();
                    c.emit(Inst::Split { it, nested, skip });
                    c.loops.push(it);
                    scope.set_at(*local, Bind::Reg(elem), c.loops.len() as u32);
                    c.step(then, scope, y)?;
                    c.loops.pop();
                    c.emit(Inst::Unsplit);
                    c.place(skip);
                    Ok(())
                })
            }
            Step::OneOf { local, domain, then } => {
                let it = self.code.iters;
                self.each(domain, scope, |c, scope, elem| {
                    c.loops.push(it);
                    scope.set_at(*local, Bind::Reg(elem), c.loops.len() as u32);
                    c.region(|c| c.step(then, scope, y))?;
                    c.loops.pop();
                    Ok(())
                })
            }
            Step::Random { local, domain, outcome } => {
                let it = self.code.iters;
                self.each(domain, scope, |c, scope, elem| {
                    c.loops.push(it);
                    scope.set_at(*local, Bind::Reg(elem), c.loops.len() as u32);
                    // The loop body is compiled once and allocates one Emitted.site.
                    // Replay uses this site for the arm, not the enclosing action ID.
                    c.yield_state(outcome, scope, y)?;
                    c.loops.pop();
                    Ok(())
                })
            }
            Step::Any(branches) => {
                for b in branches {
                    self.region(|c| c.step(b, scope, y))?;
                }
                Ok(())
            }
            Step::Match { scrutinee, arms } => {
                let v = self.expr(scrutinee, scope)?;
                let end = self.label();
                let of = arms.len() as u32;
                for (i, (pattern, arm)) in arms.iter().enumerate() {
                    let next = self.label();
                    self.pattern(pattern, v, scrutinee.ty, scope, next)?;
                    self.hit(scrutinee.span, crate::report::ArmKind::Match, i as u32, of);
                    self.step(arm, scope, y)?;
                    self.emit(Inst::Jump { to: end });
                    self.place(next);
                }
                let saved = std::mem::replace(&mut self.span, scrutinee.span);
                self.fail("no arm of the match matched", ErrorKind::Undefined);
                self.span = saved;
                self.place(end);
                Ok(())
            }
            Step::Bind { local, action, args, then } => {
                self.bind_action(*local, *action, args, then, scope, y)
            }
        }
    }

    /// The body of action `id`, with what can leave its loops moved out of them.
    fn body(&mut self, id: ActionId) -> Rc<Step> {
        if let Some(body) = self.bodies.0.get(&id) {
            return body.clone();
        }
        let body = Rc::new(self.hoist.step(&self.p.actions[id.index()].body));
        self.bodies.0.insert(id, body.clone());
        body
    }

    /// The loop that `e`, of depth `depth`, is computed once in each time it starts, if it is
    /// worth it: the outermost loop around the code whose iterations don't change `e`.
    fn cache_level(&self, e: &Expr, depth: u32) -> Option<usize> {
        ((depth as usize) < self.loops.len() && costly(e)).then_some(depth as usize)
    }

    /// Compiles `e` to be computed once each time the loop at `level` starts. Each evaluation
    /// gives the value `e` would have, since none of the loop's iterations change what it
    /// reads; evaluations stay where they were, so an error is still where it was.
    fn cached(&mut self, e: &Expr, scope: &mut Scope, level: usize) -> R<Reg> {
        let it = self.loops[level];
        let (dst, epoch, have) = (self.reg(), self.reg(), self.label());
        self.emit(Inst::Cached { epoch, it, to: have });
        let src = self.expr(e, scope)?;
        self.emit(Inst::Cache { dst, src, epoch, it });
        self.place(have);
        Ok(dst)
    }

    /// Whether `step` holds a choice of `init`'s that can be split: a `one_of`, here or in
    /// an action it calls.
    fn has_choice(&self, step: &Step) -> bool {
        // The steps still to look in, on a stack: lets, `require`s and `else if`s nest as deep
        // as a spec writes them.
        let mut todo = vec![step];
        while let Some(step) = todo.pop() {
            match step {
                Step::Yield(_) | Step::Stop => {}
                Step::OneOf { .. } => return true,
                Step::Random { .. } => {} // Valid only in next, which is not split.
                Step::Let { then, .. } => todo.push(then),
                Step::Any(branches) => todo.extend(branches),
                Step::If { then, otherwise, .. } => todo.extend([&**then, &**otherwise]),
                Step::Match { arms, .. } => todo.extend(arms.iter().map(|(_, arm)| arm)),
                // Actions don't recurse (spock_ir validates it), so this ends.
                Step::Bind { action, then, .. } => {
                    todo.extend([&self.p.actions[action.index()].body, &**then]);
                }
            }
        }
        false
    }

    /// `then` with `local` bound to each successor of `action(args)`. With goals gated, a
    /// goal action's bind is skipped once its gate is closed: the gate lists the actions of
    /// the steps the bind can make, which are the sites compiled inside it.
    fn bind_action(
        &mut self,
        local: LocalId,
        action: ActionId,
        args: &[Expr],
        then: &Step,
        scope: &mut Scope,
        y: Yield,
    ) -> R<()> {
        let gated = self.gates.is_some_and(|base| action.index() >= base) && !self.folding;
        if !gated {
            return self.bind_action_ungated(local, action, args, then, scope, y);
        }
        let (gate, past) = (self.code.gates.len() as u32, self.label());
        self.code.gates.push(Vec::new());
        self.code.closed.push(std::sync::atomic::AtomicBool::new(false));
        self.code.gate_sites.push((0, 0));
        self.emit(Inst::Gate { gate, to: past });
        let first = self.code.sites.len();
        self.bind_action_ungated(local, action, args, then, scope, y)?;
        let mut actions: Vec<u32> = self.code.sites[first..].iter().map(|s| s.action).collect();
        actions.sort_unstable();
        actions.dedup();
        self.code.gates[gate as usize] = actions;
        self.code.gate_sites[gate as usize] = (first as u32, self.code.sites.len() as u32);
        self.place(past);
        Ok(())
    }

    fn bind_action_ungated(
        &mut self,
        local: LocalId,
        action: ActionId,
        args: &[Expr],
        then: &Step,
        scope: &mut Scope,
        y: Yield,
    ) -> R<()> {
        let p = self.p;
        let a = &p.actions[action.index()];
        if self.actions.iter().any(|f| f.action == action) {
            return Err(Error::new(format!("the action {} calls itself", a.name)).at(a.span));
        }
        let mut inner = Scope::new(a.locals.len());
        let mut binds = Vec::with_capacity(args.len());
        for (i, arg) in args.iter().enumerate() {
            let bind = self.bind_value(arg, scope)?;
            inner.set_at(LocalId(i as u32), bind, scope.depth(arg));
            binds.push(bind);
        }
        // In the log action a chain of calls is the line's steps, one per call. An action it
        // calls that chains calls would make them one step of its own: a chain means what it
        // says only where the log action writes it, so it is refused anywhere else.
        if self.log_naming
            && let Some((first, then_action)) = chained(&self.body(action))
        {
            let name = |id: ActionId| p.actions[id.index()].name.as_str();
            let message = format!(
                "{} steps by {} from the state {} gave, and the log action reaches it: a \
                 line's chain of steps is written in the log action itself, where each call is \
                 one of the line's steps",
                a.name,
                name(then_action),
                name(first)
            );
            return Err(Error::new(message).at(a.span));
        }
        let tail =
            matches!(then, Step::Yield(Expr { kind: ExprKind::Local(l), .. }) if *l == local);
        // A frame that names has the current state as `self`, so a call on `self` is one whose
        // `self` is the current state. Only a tail call can name: any other yields into
        // `then`, which is compiled outside its frame.
        let on_self = match a.locals.first().is_some_and(|l| l.name == "self") {
            true => matches!(binds.remove(0), Bind::State(Src::Cur)),
            false => true,
        };
        // In the log action, its own calls are the line's steps: the first on `self`, each
        // after it on the state the one before gave (RFD0008 slice 2, phase B).
        let line_step = self.log_naming
            && self.actions.len() == 1
            && (on_self
                || args.first().is_some_and(
                    |a| matches!(a.kind, ExprKind::Local(l) if self.bound_calls.contains_key(&l)),
                ));
        let names = line_step || (on_self && self.actions.last().is_some_and(|f| f.names));
        // Each names the step it makes, even when the log action binds its successor and
        // yields it after a `require` (#45).
        if line_step {
            self.bound_calls.insert(local, Frame { action, args: binds.clone(), names: true });
        }
        // A bound step that another call steps from is set aside as one of the line's steps
        // before the rest runs: the engine checks each one, and the witness shows it.
        let noted =
            line_step.then(|| self.bound_calls[&local].clone()).filter(|_| steps_from(then, local));
        let frame = Frame { action, args: binds, names };
        if tail {
            self.actions.push(frame);
            let body = self.body(action);
            self.step(&body, &mut inner, y)?;
            self.actions.pop();
            return Ok(());
        }
        let reg = self.reg();
        let (rest, over) = (self.label(), self.label());
        self.emit(Inst::Jump { to: over });
        self.place(rest);
        scope.set(local, Bind::Reg(reg));
        if let Some(frame) = &noted {
            let ty = p.actions[self.actions[0].action.index()].locals[0].ty;
            let state = Expr { kind: ExprKind::Local(local), ty, span: self.span };
            self.note(&state, scope, frame)?;
        }
        self.step(then, scope, y)?;
        if noted.is_some() {
            self.emit(Inst::Unnote);
        }
        self.emit(Inst::Ret);
        self.place(over);
        self.actions.push(frame);
        let body = self.body(action);
        self.step(&body, &mut inner, Yield::Cont { reg, at: rest })?;
        self.actions.pop();
        Ok(())
    }

    fn yield_state(&mut self, e: &Expr, scope: &mut Scope, y: Yield) -> R<()> {
        let saved = std::mem::replace(&mut self.span, e.span);
        match y {
            Yield::Emit => {
                let mask = self.build_next(e, scope)?;
                let bound = match &e.kind {
                    ExprKind::Local(l) if self.log_naming => self.bound_calls.get(l).cloned(),
                    _ => None,
                };
                let namer = match bound {
                    Some(frame) => Some(frame),
                    // In the log action, the outermost call that names: the one it made.
                    None if self.log_naming => {
                        let mut naming = self.actions.iter().filter(|f| f.names);
                        let log = naming.next();
                        naming.next().or(log).cloned()
                    }
                    None => self.actions.iter().rev().find(|f| f.names).cloned(),
                };
                // The frames between the model's entry (`next`, `init`) and the namer that
                // also name: the actions a line may name the step by.
                let outer: Vec<Frame> = match self.log_naming {
                    true => Vec::new(),
                    false => {
                        let naming: Vec<&Frame> =
                            self.actions.iter().skip(1).filter(|f| f.names).collect();
                        naming[..naming.len().saturating_sub(1)]
                            .iter()
                            .map(|&f| f.clone())
                            .collect()
                    }
                };
                let Frame { action, args: binds, .. } = namer.expect("an action being compiled");
                let site = self.site(action, &binds, &outer);
                self.emit(Inst::Emit { mask, site });
            }
            Yield::Cont { reg, at } => {
                let v = self.expr(e, scope)?;
                self.emit(Inst::Move { dst: reg, src: v });
                self.emit(Inst::Call { to: at });
            }
            Yield::Flag { reg, mark, done } => {
                // The successor must exist, so it is computed: an error in it is an error. It
                // is built as a value, since `enabled` can run while a state is being built.
                // The current state exists already: an action that yields its `self`
                // unchanged, as `--cover guards`' goal steps do, would otherwise store a copy
                // of every state it's enabled in.
                if self.state_of(e, scope) != Some(Src::Cur) {
                    self.expr(e, scope)?;
                }
                self.emit(Inst::Const { dst: reg, w: Word::TRUE });
                // Under a symmetry the action's other choices run too, as `all` and `any`
                // do (`atom_ordered`): stopping at the first successor, in an order that
                // compares atoms, would make whether a state errors depend on their names.
                if self.permuted.is_none() {
                    self.emit(Inst::StackReset { src: mark });
                    self.emit(Inst::Jump { to: done });
                }
            }
        }
        self.span = saved;
        Ok(())
    }

    /// Builds the state `e` as the next state, and returns the mask of the slots it leaves
    /// to be copied from the current state.
    fn build_next(&mut self, e: &Expr, scope: &mut Scope) -> R<u32> {
        self.emit(Inst::Fresh);
        let fields = self.next_fields(e, scope)?;
        let mut copied = Vec::new();
        for (i, write) in fields.into_iter().enumerate() {
            let layout = &self.code.layout;
            let (f, width) = (layout.fields[i], layout.width(i) as u32);
            let field = i as u32;
            match write {
                Write::Copy => copied.extend(f.slot..f.slot + width),
                Write::Reg(src) if f.keys.is_some() => self.emit(Inst::StoreField { field, src }),
                Write::Reg(src) => self.emit(Inst::StoreNext { var: f.slot, src }),
                Write::Done => {}
            }
        }
        Ok(self.mask(copied))
    }

    /// The site of a step `action` takes with the arguments `binds`.
    fn site(&mut self, action: ActionId, binds: &[Bind], outer: &[Frame]) -> u32 {
        let args = |binds: &[Bind]| {
            binds
                .iter()
                .map(|bind| match bind {
                    Bind::Reg(reg) => Arg::Reg(*reg),
                    Bind::State(Src::Cur) => Arg::Cur,
                    Bind::State(Src::Next) => Arg::Next,
                })
                .collect::<Vec<_>>()
        };
        let outer = outer.iter().map(|f| (f.action.0, args(&f.args))).collect();
        self.code.sites.push(Site { action: action.0, args: args(binds), outer });
        self.code.sites.len() as u32 - 1
    }

    /// Sets the state `e`, a step of a chained line that `frame` made, aside (`Inst::Note`).
    fn note(&mut self, e: &Expr, scope: &mut Scope, frame: &Frame) -> R<()> {
        let mask = self.build_next(e, scope)?;
        let site = self.site(frame.action, &frame.args, &[]);
        self.emit(Inst::Note { mask, site });
        Ok(())
    }

    /// How the next state gets each field of the yielded state `e`. A key of a map field
    /// with a slot per key is written into the next state at once.
    fn next_fields(&mut self, e: &Expr, scope: &mut Scope) -> R<Vec<Write>> {
        let p = self.p;
        let n = p.state_fields().len();
        if self.state_of(e, scope) == Some(Src::Cur) {
            return Ok(vec![Write::Copy; n]);
        }
        match &e.kind {
            ExprKind::Struct(_, fields) => {
                fields.iter().map(|f| self.expr(f, scope).map(Write::Reg)).collect()
            }
            ExprKind::Update { base, updates } if self.state_of(base, scope) == Some(Src::Cur) => {
                let mut fields = vec![Write::Copy; n];
                for (path, value) in updates {
                    let Some((PathStep::Field(i), rest)) = path.split_first() else {
                        return Err(self.error("an update of the state that doesn't name a field"));
                    };
                    let i = *i as usize;
                    if rest.is_empty() {
                        fields[i] = Write::Reg(self.expr(value, scope)?);
                        continue;
                    }
                    let ty = p.state_fields()[i].ty;
                    if let (Some(_), Some((PathStep::Index(key), rest)), Type::Map(_, vty)) =
                        (self.code.layout.fields[i].keys, rest.split_first(), p.ty(ty))
                    {
                        self.start_field(i, &mut fields[i]);
                        let field = i as u32;
                        let key = self.expr(key, scope)?;
                        let src = if rest.is_empty() {
                            self.expr(value, scope)?
                        } else {
                            let entry = self.reg();
                            self.emit(Inst::GetSlot { dst: entry, src: Src::Next, field, key });
                            self.update_path(entry, *vty, rest, value, scope)?
                        };
                        self.emit(Inst::PutSlot { field, key, src });
                        continue;
                    }
                    let current = match fields[i] {
                        Write::Reg(r) => r,
                        Write::Copy => self.load_field(Src::Cur, i as u32),
                        Write::Done => self.load_field(Src::Next, i as u32),
                    };
                    fields[i] = Write::Reg(self.update_path(current, ty, rest, value, scope)?);
                }
                Ok(fields)
            }
            _ => {
                let v = self.expr(e, scope)?;
                Ok((0..n)
                    .map(|i| {
                        let dst = self.reg();
                        self.emit(Inst::Field { dst, src: v, index: i as u32 });
                        Write::Reg(dst)
                    })
                    .collect())
            }
        }
    }

    /// Before a key of the map field `i` is written into the next state: the field's slots
    /// there, copied from the current state or laid out from a value assigned to it before.
    fn start_field(&mut self, i: usize, write: &mut Write) {
        let field = i as u32;
        match *write {
            Write::Copy => self.emit(Inst::CopyField { field }),
            Write::Reg(src) => self.emit(Inst::StoreField { field, src }),
            Write::Done => {}
        }
        *write = Write::Done;
    }

    /// Field `i` of an unbuilt state, as a value: a map with a slot per key is built.
    fn load_field(&mut self, src: Src, i: u32) -> Reg {
        self.read(src, i);
        let dst = self.reg();
        let f = self.code.layout.fields[i as usize];
        self.emit(match (f.keys, src) {
            (Some(_), _) => Inst::LoadField { dst, src, field: i },
            (None, Src::Cur) => Inst::LoadCur { dst, var: f.slot },
            (None, Src::Next) => Inst::LoadNext { dst, var: f.slot },
        });
        dst
    }

    /// The unbuilt state and the field that `e` reads, if it is a map with a slot per key.
    fn map_field_of(&self, e: &Expr, scope: &Scope) -> Option<(Src, u32)> {
        let ExprKind::Field(base, i) = &e.kind else { return None };
        let src = self.state_of(base, scope)?;
        self.code.layout.fields[*i as usize].keys.map(|_| (src, *i))
    }

    // Expressions.

    /// What a `let` or an argument binds: a state stays unbuilt if it is one.
    fn bind_value(&mut self, e: &Expr, scope: &mut Scope) -> R<Bind> {
        match self.state_of(e, scope) {
            Some(src) => Ok(Bind::State(src)),
            None => Ok(Bind::Reg(self.expr(e, scope)?)),
        }
    }

    /// The state `e` reads its fields from, if it is a local bound to an unbuilt state.
    fn state_of(&self, e: &Expr, scope: &Scope) -> Option<Src> {
        match e.kind {
            ExprKind::Local(l) => match scope.locals[l.index()] {
                Some(Bind::State(src)) => Some(src),
                _ => None,
            },
            _ => None,
        }
    }

    /// Builds an unbuilt state, because the code uses it as a value.
    fn build_state(&mut self, src: Src) -> Reg {
        let n = self.p.state_fields().len();
        let b = self.builder();
        self.emit(Inst::BuildStart { b });
        for i in 0..n as u32 {
            let r = self.load_field(src, i);
            self.emit(Inst::BuildPush { b, src: r });
        }
        let dst = self.reg();
        self.emit(Inst::BuildFinish { b, dst, kind: Build::Tuple });
        dst
    }

    fn builder(&mut self) -> u32 {
        self.code.builders += 1;
        self.code.limited.push(None);
        self.code.builders - 1
    }

    /// A builder for what a comprehension over `domains` collects, a `kind`: limited to as
    /// many elements as the runtime builds unless one collection bounds its loops.
    fn collector<'d>(&mut self, kind: Build, domains: impl Iterator<Item = &'d Domain>) -> u32 {
        let b = self.builder();
        if unbounded(domains) {
            self.code.limited[b as usize] = Some(kind);
        }
        b
    }

    fn expr(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        let saved = std::mem::replace(&mut self.span, e.span);
        let r = self.expr_kind(e, scope);
        self.span = saved;
        r
    }

    /// `e`, a `let` or an `if`. A block's lets nest each in the last, as an `if`'s `else if`s
    /// do, as deep as a spec writes them, deeper than wasm's stack holds in some engines
    /// (RFD0011), so down a chain of them in a loop, to the code the recursion would emit:
    /// each `if` moves its value into its register at the chain's end, the last `if` first.
    fn chain(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        // Each `if` passed: its register, the label after it, and its span.
        let mut ifs = Vec::new();
        let mut e = e;
        while matches!(e.kind, ExprKind::Let { .. } | ExprKind::If { .. }) {
            // As `expr` sets it for each expression it compiles. Neither is a literal.
            self.span = e.span;
            match &e.kind {
                ExprKind::Let { local, value, body } => {
                    let bind = self.bind_value(value, scope)?;
                    scope.set(*local, bind);
                    e = body;
                }
                ExprKind::If { cond, then, otherwise } => {
                    let c = self.expr(cond, scope)?;
                    let dst = self.reg();
                    let (other, end) = (self.label(), self.label());
                    self.emit(Inst::Test { cond: c, when: false, to: other });
                    self.hit(cond.span, crate::report::ArmKind::If, 0, 2);
                    let t = self.expr(then, scope)?;
                    self.emit(Inst::Move { dst, src: t });
                    self.emit(Inst::Jump { to: end });
                    self.place(other);
                    self.hit(cond.span, crate::report::ArmKind::If, 1, 2);
                    ifs.push((dst, end, e.span));
                    e = otherwise;
                }
                _ => unreachable!("only a `let` or an `if` is in the chain"),
            }
        }
        let mut value = self.expr(e, scope)?;
        for (dst, end, span) in ifs.into_iter().rev() {
            self.span = span;
            self.emit(Inst::Move { dst, src: value });
            self.place(end);
            value = dst;
        }
        Ok(value)
    }

    fn expr_kind(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        let p = self.p;
        if self.is_literal(e) {
            let w = self.literal(e);
            return Ok(self.konst(w));
        }
        if !self.folding
            && matches!(e.kind, ExprKind::SetOf { .. } | ExprKind::MapOf { .. })
            && self.closed(e)
            && let Some(w) = self.closed_value(e, scope.locals.len())
        {
            return Ok(self.konst(w));
        }
        Ok(match &e.kind {
            ExprKind::Bool(b) => self.konst(Word::bool(*b)),
            ExprKind::Int(n) => {
                let w = self.heap.int(*n);
                self.konst(w)
            }
            ExprKind::BitVec(v) => {
                let w = self.heap.bitvec(*v);
                self.konst(w)
            }
            ExprKind::Atom(ty, i) => self.konst(Word::atom(ty.0, *i)),
            ExprKind::Const(id) => self.konst(self.consts[id.index()]),
            ExprKind::Local(l) => match self.bound(scope, *l)? {
                Bind::Reg(r) => r,
                Bind::State(src) => self.build_state(src),
            },
            ExprKind::Field(base, i) => match self.state_of(base, scope) {
                Some(src) => self.load_field(src, *i),
                None => {
                    let src = self.expr(base, scope)?;
                    let dst = self.reg();
                    self.emit(Inst::Field { dst, src, index: *i });
                    dst
                }
            },
            ExprKind::Component(base, i) => {
                let src = self.expr(base, scope)?;
                let dst = self.reg();
                self.emit(Inst::Field { dst, src, index: *i });
                dst
            }
            ExprKind::Index(base, key)
                if let Some((src, field)) = self.map_field_of(base, scope) =>
            {
                let key = self.expr(key, scope)?;
                let dst = self.reg();
                self.read(src, field);
                self.emit(Inst::GetSlot { dst, src, field, key });
                dst
            }
            ExprKind::Index(base, key) => {
                let op = match p.ty(base.ty) {
                    Type::Map(..) => Op2::Get,
                    Type::Seq(_) => Op2::Index,
                    _ => return Err(self.error("indexing a value that isn't a map or a sequence")),
                };
                let (b, k) = (self.expr(base, scope)?, self.expr(key, scope)?);
                self.op2(op, b, k)
            }
            ExprKind::Unary(op, a) => {
                let a = self.expr(a, scope)?;
                self.op1(
                    match op {
                        UnOp::Not => Op1::Not,
                        UnOp::Neg => Op1::Neg,
                    },
                    a,
                )
            }
            ExprKind::Binary(op, a, b) => self.binary(*op, a, b, scope)?,
            ExprKind::Builtin(b, args) => {
                if let Builtin::BitVec(op) = b {
                    op.check_types(p, args, e.ty).map_err(|why| self.error(why))?;
                }
                self.builtin(*b, args, scope)?
            }
            ExprKind::Call(f, args) => self.call(*f, args, scope)?,
            ExprKind::If { .. } | ExprKind::Let { .. } => self.chain(e, scope)?,
            ExprKind::Match { scrutinee, arms } => {
                let v = self.expr(scrutinee, scope)?;
                let dst = self.reg();
                let end = self.label();
                let of = arms.len() as u32;
                for (i, (pattern, arm)) in arms.iter().enumerate() {
                    let next = self.label();
                    self.pattern(pattern, v, scrutinee.ty, scope, next)?;
                    self.hit(scrutinee.span, crate::report::ArmKind::Match, i as u32, of);
                    let r = self.expr(arm, scope)?;
                    self.emit(Inst::Move { dst, src: r });
                    self.emit(Inst::Jump { to: end });
                    self.place(next);
                }
                self.fail("no arm of the match matched", ErrorKind::Undefined);
                self.place(end);
                dst
            }
            ExprKind::Struct(_, fields) | ExprKind::Tuple(fields) => {
                self.build(Build::Tuple, None, fields, scope)?
            }
            ExprKind::Ctor(ty, i, fields) if fields.is_empty() => self.konst(Word::ctor(ty.0, *i)),
            ExprKind::Ctor(ty, i, fields) => {
                self.build(Build::Data, Some(Word::ctor(ty.0, *i)), fields, scope)?
            }
            ExprKind::Set(items) => self.build(Build::Set, None, items, scope)?,
            ExprKind::Seq(items) => self.build(Build::Seq, None, items, scope)?,
            ExprKind::Map(pairs) => {
                let b = self.builder();
                self.emit(Inst::BuildStart { b });
                for (k, v) in pairs {
                    let k = self.expr(k, scope)?;
                    self.emit(Inst::BuildPush { b, src: k });
                    let v = self.expr(v, scope)?;
                    self.emit(Inst::BuildPush { b, src: v });
                }
                let dst = self.reg();
                self.emit(Inst::BuildFinish { b, dst, kind: Build::Map });
                dst
            }
            ExprKind::Update { base, updates } => {
                let mut v = self.expr(base, scope)?;
                for (path, value) in updates {
                    v = self.update_path(v, base.ty, path, value, scope)?;
                }
                v
            }
            ExprKind::Quant { exists, binders, body } => {
                let dst = self.fresh(Word::bool(!exists));
                let out = self.label();
                let exists = *exists;
                let every = binders.iter().any(|(_, d)| self.atom_ordered(d));
                self.nest(binders, scope, &mut |c, scope| {
                    let b = c.expr(body, scope)?;
                    let skip = c.label();
                    // `all` goes on while its body holds, `any` while it doesn't. Over atoms
                    // of a permuted type it goes on to the end (`atom_ordered`).
                    c.emit(Inst::Test { cond: b, when: !exists, to: skip });
                    c.emit(Inst::Const { dst, w: Word::bool(exists) });
                    if !every {
                        c.emit(Inst::Jump { to: out });
                    }
                    c.place(skip);
                    Ok(())
                })?;
                self.place(out);
                dst
            }
            ExprKind::Choose { local, domain, body } if self.atom_ordered(domain) => {
                // The one match, with every element's condition evaluated (`atom_ordered`).
                // Which of several matches is least depends on the atoms' names, so a second
                // match stops the check, as the symmetric evaluator refuses it (RFD0007).
                let dst = self.reg();
                let have = self.fresh(Word::bool(false));
                let found = self.label();
                self.each(domain, scope, |c, scope, elem| {
                    scope.set(*local, Bind::Reg(elem));
                    let b = c.expr(body, scope)?;
                    let (skip, first) = (c.label(), c.label());
                    c.emit(Inst::Test { cond: b, when: false, to: skip });
                    c.emit(Inst::Test { cond: have, when: false, to: first });
                    c.fail(TIE, ErrorKind::Internal);
                    c.place(first);
                    c.emit(Inst::Move { dst, src: elem });
                    c.emit(Inst::Const { dst: have, w: Word::bool(true) });
                    c.place(skip);
                    Ok(())
                })?;
                self.emit(Inst::Test { cond: have, when: true, to: found });
                self.fail(
                    "choose found no element for which its condition holds",
                    ErrorKind::Undefined,
                );
                self.place(found);
                dst
            }
            ExprKind::Choose { local, domain, body } => {
                let dst = self.reg();
                let found = self.label();
                self.each(domain, scope, |c, scope, elem| {
                    scope.set(*local, Bind::Reg(elem));
                    let b = c.expr(body, scope)?;
                    let skip = c.label();
                    c.emit(Inst::Test { cond: b, when: false, to: skip });
                    c.emit(Inst::Move { dst, src: elem });
                    c.emit(Inst::Jump { to: found });
                    c.place(skip);
                    Ok(())
                })?;
                self.fail(
                    "choose found no element for which its condition holds",
                    ErrorKind::Undefined,
                );
                self.place(found);
                dst
            }
            ExprKind::SetOf { binders, filter, value } => {
                self.collect(Build::Set, binders, filter.as_deref(), value, scope)?
            }
            ExprKind::SeqOf { binders, filter, value } => {
                // Its order would be the atoms' names' order, which a renaming changes.
                if binders.iter().any(|(_, d)| self.atom_ordered(d)) {
                    return Err(Error::new(SEQ_OF).at(e.span));
                }
                self.collect(Build::Seq, binders, filter.as_deref(), value, scope)?
            }
            ExprKind::SumOf { binders, value } if self.permuted.is_some() => {
                self.sum_apart(binders, value, scope)?
            }
            ExprKind::SumOf { binders, value } => {
                let zero = self.heap.int(0);
                let dst = self.fresh(zero);
                self.nest(binders, scope, &mut |c, scope| {
                    let v = c.expr(value, scope)?;
                    let more = c.op2(Op2::Add, dst, v);
                    c.emit(Inst::Move { dst, src: more });
                    Ok(())
                })?;
                dst
            }
            ExprKind::MapOf { local, domain, value } => {
                let b = self.collector(Build::SortedMap, std::iter::once(&**domain));
                self.emit(Inst::BuildStart { b });
                self.each(domain, scope, |c, scope, elem| {
                    scope.set(*local, Bind::Reg(elem));
                    let v = c.expr(value, scope)?;
                    c.emit(Inst::BuildPush { b, src: elem });
                    c.emit(Inst::BuildPush { b, src: v });
                    Ok(())
                })?;
                let dst = self.reg();
                // A domain is a set, iterated in order, so the keys come sorted and distinct.
                self.emit(Inst::BuildFinish { b, dst, kind: Build::SortedMap });
                dst
            }
            ExprKind::Enabled(action, args) => self.enabled(*action, args, scope)?,
        })
    }

    /// Whether `e`'s value needs no state, no local and nothing that can fail: integer
    /// arithmetic that doesn't overflow or divide by zero, and sets, sequences, tuples, structs
    /// and constructors of literals and constants, and ranges between known integers of at most
    /// `FOLD_MAX` of them. Such a value is built once, when compiling.
    fn is_literal(&self, e: &Expr) -> bool {
        let leaf = |e: &Expr| match &e.kind {
            ExprKind::Bool(_) | ExprKind::Int(_) | ExprKind::BitVec(_) | ExprKind::Atom(..) => true,
            ExprKind::Const(id) => id.index() < self.consts.len(),
            ExprKind::Ctor(_, _, fields) => fields.is_empty(),
            _ => false,
        };
        let all = |items: &[Expr]| items.iter().all(|item| leaf(item) || self.is_literal(item));
        match &e.kind {
            ExprKind::Unary(UnOp::Neg, _) | ExprKind::Binary(..) => self.known_int(e).is_some(),
            ExprKind::Set(items)
            | ExprKind::Seq(items)
            | ExprKind::Tuple(items)
            | ExprKind::Struct(_, items) => all(items),
            ExprKind::Ctor(_, _, fields) => !fields.is_empty() && all(fields),
            ExprKind::Builtin(Builtin::RangeSet, args) => {
                match (self.known_int(&args[0]), self.known_int(&args[1])) {
                    (Some(lo), Some(hi)) => hi < lo || (hi as i128 - lo as i128) < FOLD_MAX as i128,
                    _ => false,
                }
            }
            ExprKind::Builtin(Builtin::RangeSetExcl, args) => {
                match (self.known_int(&args[0]), self.known_int(&args[1])) {
                    (Some(lo), Some(hi)) => hi <= lo || hi.abs_diff(lo) <= FOLD_MAX as u64,
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// The integer `e` is, if it is a literal, a constant, or arithmetic on them that doesn't
    /// fail: what `Heap::arith` would give.
    fn known_int(&self, e: &Expr) -> Option<i64> {
        // `a + b + c` nests down its left side as deep as it is long, so down that side in a
        // loop (RFD0011). Each right operand on the way, so that a chain of unknowns, as
        // `self.x + self.y + ..`, gives up at its top.
        let mut rights = Vec::new();
        let mut left = e;
        while let ExprKind::Binary(op, a, b) = &left.kind {
            if !matches!(op, BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem) {
                return None;
            }
            rights.push((*op, self.known_int(b)?));
            left = a;
        }
        let mut x = match &left.kind {
            ExprKind::Int(n) => *n,
            ExprKind::Const(id) => self.consts.get(id.index())?.as_small()?,
            ExprKind::Unary(UnOp::Neg, a) => self.known_int(a)?.checked_neg()?,
            _ => return None,
        };
        for (op, y) in rights.into_iter().rev() {
            x = match op {
                BinOp::Add => x.checked_add(y),
                BinOp::Sub => x.checked_sub(y),
                BinOp::Mul => x.checked_mul(y),
                BinOp::Div => x.checked_div(y),
                BinOp::Rem => x.checked_rem(y),
                _ => unreachable!("arithmetic"),
            }?;
        }
        Some(x)
    }

    /// The value of `e`, a leaf or one for which `is_literal` holds.
    fn literal(&mut self, e: &Expr) -> Word {
        let all = |c: &mut Self, items: &[Expr]| -> Vec<Word> {
            items.iter().map(|item| c.literal(item)).collect()
        };
        match &e.kind {
            ExprKind::Bool(b) => Word::bool(*b),
            ExprKind::BitVec(v) => self.heap.bitvec(*v),
            ExprKind::Atom(ty, i) => Word::atom(ty.0, *i),
            ExprKind::Const(id) => self.consts[id.index()],
            ExprKind::Int(_) | ExprKind::Unary(..) | ExprKind::Binary(..) => {
                let n = self.known_int(e).expect("a known integer");
                self.heap.int(n)
            }
            ExprKind::Ctor(ty, i, fields) if fields.is_empty() => Word::ctor(ty.0, *i),
            ExprKind::Ctor(ty, i, fields) => {
                let fields = all(self, fields);
                self.heap.data(Word::ctor(ty.0, *i), &fields)
            }
            ExprKind::Struct(_, fields) | ExprKind::Tuple(fields) => {
                let fields = all(self, fields);
                self.heap.tuple(&fields)
            }
            ExprKind::Set(items) => {
                let mut items = all(self, items);
                self.heap.set(&mut items)
            }
            ExprKind::Seq(items) => {
                let items = all(self, items);
                self.heap.seq(&items)
            }
            ExprKind::Builtin(Builtin::RangeSet, args) => {
                let (lo, hi) = (self.literal(&args[0]), self.literal(&args[1]));
                self.heap.range(lo, hi).expect("a range of at most FOLD_MAX integers")
            }
            ExprKind::Builtin(Builtin::RangeSetExcl, args) => {
                let (lo, hi) = (self.literal(&args[0]), self.literal(&args[1]));
                self.heap.range_excl(lo, hi).expect("a range of at most FOLD_MAX integers")
            }
            kind => unreachable!("not a literal: {kind:?}"),
        }
    }

    fn build(
        &mut self,
        kind: Build,
        first: Option<Word>,
        items: &[Expr],
        scope: &mut Scope,
    ) -> R<Reg> {
        let b = self.builder();
        self.emit(Inst::BuildStart { b });
        if let Some(w) = first {
            let r = self.konst(w);
            self.emit(Inst::BuildPush { b, src: r });
        }
        for item in items {
            let r = self.expr(item, scope)?;
            self.emit(Inst::BuildPush { b, src: r });
        }
        let dst = self.reg();
        self.emit(Inst::BuildFinish { b, dst, kind });
        Ok(dst)
    }

    fn binary(&mut self, op: BinOp, a: &Expr, b: &Expr, scope: &mut Scope) -> R<Reg> {
        let Some(then) = after_left(op, a, b) else {
            if op == BinOp::In {
                return self.membership(a, b, scope);
            }
            // `{x} | s`, without building `{x}`: `x` first, so operands are evaluated in order.
            let x = only_element(a).expect("`{x} | s`");
            let (x, s) = (self.expr(x, scope)?, self.expr(b, scope)?);
            return Ok(self.op2(Op2::With, s, x));
        };
        // A chain such as `a || b || c` or `a + b + c` nests down its left side as deep as it
        // is long, deeper than wasm's stack holds in some engines (RFD0011). So down that side
        // in a loop, while each level compiles its left operand first, and then each level's
        // own code, the deepest's first: the code the recursion would emit, at each level's
        // span.
        let mut levels = vec![(self.span, then)];
        let mut left = a;
        while let ExprKind::Binary(op, a, b) = &left.kind
            && !self.is_literal(left)
            && let Some(then) = after_left(*op, a, b)
        {
            levels.push((left.span, then));
            left = a;
        }
        let span = self.span;
        let mut x = self.expr(left, scope)?;
        for (at, then) in levels.into_iter().rev() {
            self.span = at;
            x = match then {
                AfterLeft::Short { when, value, right } => {
                    // `x` decides it when `x == when`, and then the result is `value`.
                    let dst = self.fresh(Word::bool(value));
                    let end = self.label();
                    self.emit(Inst::Test { cond: x, when, to: end });
                    let y = self.expr(right, scope)?;
                    self.emit(Inst::Move { dst, src: y });
                    self.place(end);
                    dst
                }
                AfterLeft::Op2 { op, right } => {
                    let y = self.expr(right, scope)?;
                    self.op2(op, x, y)
                }
            };
        }
        self.span = span;
        Ok(x)
    }

    /// `x in s`, without building `s` when it is a range or the subsets of a set.
    fn membership(&mut self, x: &Expr, s: &Expr, scope: &mut Scope) -> R<Reg> {
        match &s.kind {
            ExprKind::Builtin(Builtin::RangeSet, args) => {
                let x = self.expr(x, scope)?;
                let (lo, hi) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                let dst = self.op2(Op2::Le, lo, x);
                let end = self.label();
                self.emit(Inst::Test { cond: dst, when: false, to: end });
                self.emit(Inst::Op2 { op: Op2::Le, dst, a: x, b: hi });
                self.place(end);
                Ok(dst)
            }
            ExprKind::Builtin(Builtin::RangeSetExcl, args) => {
                let x = self.expr(x, scope)?;
                let (lo, hi) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                let dst = self.op2(Op2::Le, lo, x);
                let end = self.label();
                self.emit(Inst::Test { cond: dst, when: false, to: end });
                self.emit(Inst::Op2 { op: Op2::Lt, dst, a: x, b: hi });
                self.place(end);
                Ok(dst)
            }
            ExprKind::Builtin(Builtin::Subsets, args) => {
                let (x, t) = (self.expr(x, scope)?, self.expr(&args[0], scope)?);
                Ok(self.op2(Op2::Subset, x, t))
            }
            _ => {
                let (x, s) = (self.expr(x, scope)?, self.expr(s, scope)?);
                Ok(self.op2(Op2::In, x, s))
            }
        }
    }

    fn builtin(&mut self, b: Builtin, args: &[Expr], scope: &mut Scope) -> R<Reg> {
        if let (Builtin::HasKey, [map, key]) = (b, args)
            && let Some((src, field)) = self.map_field_of(map, scope)
        {
            let key = self.expr(key, scope)?;
            let dst = self.reg();
            self.read(src, field);
            self.emit(Inst::HasSlot { dst, src, field, key });
            return Ok(dst);
        }
        // How many elements a range has is its bounds' to say: the set isn't built to be
        // counted, though one too large to build is the same error, where the range is. A
        // loop that counts a range each time round kept every one it built (128 MB each at
        // 2^24 elements) until the check ended.
        if let (Builtin::Len, [set]) = (b, args)
            && let ExprKind::Builtin(range @ (Builtin::RangeSet | Builtin::RangeSetExcl), bounds) =
                &set.kind
        {
            let (lo, hi) = (self.expr(&bounds[0], scope)?, self.expr(&bounds[1], scope)?);
            let op = if *range == Builtin::RangeSet { Op2::RangeLen } else { Op2::RangeLenExcl };
            let outer = std::mem::replace(&mut self.span, set.span);
            let dst = self.op2(op, lo, hi);
            self.span = outer;
            return Ok(dst);
        }
        // A comprehension that is only counted, or whose least or greatest element is all that
        // is wanted, is a loop that keeps a count or the best so far: no set is built,
        // sorted or interned, as GameOfLife's neighbour count was, once for each cell of each
        // state.
        if let ([set], ExprKind::SetOf { binders, filter, value }) = (args, &args[0].kind) {
            let filter = filter.as_deref();
            if b == Builtin::Len && reads_back(self.p, value, binders) {
                return self.count_of(set.span, binders, filter, scope);
            }
            if matches!(b, Builtin::Min | Builtin::Max)
                && !unbounded(binders.iter().map(|(_, d)| d))
                && matches!(self.p.ty(value.ty), Type::Int | Type::Range { .. })
            {
                return self.extreme_of(b == Builtin::Min, set.span, binders, filter, value, scope);
            }
        }
        if b == Builtin::Defined {
            return self.defined(&args[0], scope);
        }
        let regs: Vec<Reg> = args.iter().map(|a| self.expr(a, scope)).collect::<R<_>>()?;
        let arg = |i: usize| regs[i];
        Ok(match b {
            Builtin::Defined => unreachable!("compiled above"),
            Builtin::Len => self.op1(Op1::Len, arg(0)),
            Builtin::Keys => self.op1(Op1::Keys, arg(0)),
            Builtin::HasKey => self.op2(Op2::HasKey, arg(0), arg(1)),
            Builtin::Remove => self.op2(Op2::Remove, arg(0), arg(1)),
            Builtin::RangeSet => self.op2(Op2::Range, arg(0), arg(1)),
            Builtin::RangeSetExcl => self.op2(Op2::RangeExcl, arg(0), arg(1)),
            Builtin::UnionAll => self.op1(Op1::UnionAll, arg(0)),
            Builtin::Subsets => self.op1(Op1::Subsets, arg(0)),
            Builtin::Maps => self.op2(Op2::Maps, arg(0), arg(1)),
            Builtin::Push => self.op2(Op2::Push, arg(0), arg(1)),
            Builtin::Head => self.op1(Op1::Head, arg(0)),
            Builtin::Tail => self.op1(Op1::Tail, arg(0)),
            Builtin::Slice => {
                let dst = self.reg();
                self.emit(Inst::Op3 { op: Op3::Slice, dst, a: arg(0), b: arg(1), c: arg(2) });
                dst
            }
            Builtin::Elements => self.op1(Op1::Elements, arg(0)),
            Builtin::Min => self.op1(Op1::Min, arg(0)),
            Builtin::Max => self.op1(Op1::Max, arg(0)),
            Builtin::ToNat => self.op1(Op1::ToNat, arg(0)),
            Builtin::BitVec(op) => {
                let dst = self.reg();
                self.emit(Inst::BitVec { op, dst, a: arg(0), b: regs.get(1).copied() });
                dst
            }
        })
    }

    /// `{ value for binders if filter }.len()` where `value` reads back the binders
    /// (`reads_back`): how many combinations `filter` holds for. Where no collection bounds
    /// the loops (`unbounded`), the count fails as the set's builder would
    /// (`Vm::build_room`): at the push past `2 * MAX_ELEMENTS`, and at the end past
    /// `MAX_ELEMENTS`.
    /// A set or a sequence comprehension: `value` for each combination of the binders that
    /// passes `filter`, pushed in the order the loops visit them.
    fn collect(
        &mut self,
        kind: Build,
        binders: &[(LocalId, Domain)],
        filter: Option<&Expr>,
        value: &Expr,
        scope: &mut Scope,
    ) -> R<Reg> {
        let b = self.collector(kind, binders.iter().map(|(_, domain)| domain));
        self.emit(Inst::BuildStart { b });
        self.nest(binders, scope, &mut |c, scope| {
            let skip = c.label();
            if let Some(filter) = filter {
                let t = c.expr(filter, scope)?;
                c.emit(Inst::Test { cond: t, when: false, to: skip });
            }
            let v = c.expr(value, scope)?;
            c.emit(Inst::BuildPush { b, src: v });
            c.place(skip);
            Ok(())
        })?;
        let dst = self.reg();
        self.emit(Inst::BuildFinish { b, dst, kind });
        Ok(dst)
    }

    fn count_of(
        &mut self,
        span: Span,
        binders: &[(LocalId, Domain)],
        filter: Option<&Expr>,
        scope: &mut Scope,
    ) -> R<Reg> {
        const TOO_MANY: &str = "this set has more elements than spock builds";
        let outer = std::mem::replace(&mut self.span, span);
        let limited = unbounded(binders.iter().map(|(_, d)| d));
        let zero = self.heap.int(0);
        let n = self.fresh(zero);
        let one = self.heap.int(1);
        let one = self.konst(one);
        let words = self.heap.int(2 * MAX_ELEMENTS as i64);
        let words = self.konst(words);
        self.nest(binders, scope, &mut |c, scope| {
            let skip = c.label();
            if let Some(filter) = filter {
                let t = c.expr(filter, scope)?;
                c.emit(Inst::Test { cond: t, when: false, to: skip });
            }
            if limited {
                let room = c.label();
                let full = c.op2(Op2::Ge, n, words);
                c.emit(Inst::Test { cond: full, when: false, to: room });
                c.fail(TOO_MANY, ErrorKind::Limit);
                c.place(room);
            }
            let more = c.op2(Op2::Add, n, one);
            c.emit(Inst::Move { dst: n, src: more });
            c.place(skip);
            Ok(())
        })?;
        if limited {
            let most = self.heap.int(MAX_ELEMENTS as i64);
            let most = self.konst(most);
            let fits = self.label();
            let over = self.op2(Op2::Gt, n, most);
            self.emit(Inst::Test { cond: over, when: false, to: fits });
            self.fail(TOO_MANY, ErrorKind::Limit);
            self.place(fits);
        }
        self.span = outer;
        Ok(n)
    }

    /// `{ value for binders if filter }.min()` (or `.max()`) of integers, over loops a
    /// collection bounds: the least (greatest) `value` so far, and the same error as the
    /// set's when there is none.
    fn extreme_of(
        &mut self,
        min: bool,
        span: Span,
        binders: &[(LocalId, Domain)],
        filter: Option<&Expr>,
        value: &Expr,
        scope: &mut Scope,
    ) -> R<Reg> {
        let outer = std::mem::replace(&mut self.span, span);
        let best = self.reg();
        let found = self.fresh(Word::bool(false));
        self.nest(binders, scope, &mut |c, scope| {
            let skip = c.label();
            if let Some(filter) = filter {
                let t = c.expr(filter, scope)?;
                c.emit(Inst::Test { cond: t, when: false, to: skip });
            }
            let v = c.expr(value, scope)?;
            let take = c.label();
            c.emit(Inst::Test { cond: found, when: false, to: take });
            let better = c.op2(if min { Op2::Lt } else { Op2::Gt }, v, best);
            c.emit(Inst::Test { cond: better, when: false, to: skip });
            c.place(take);
            c.emit(Inst::Move { dst: best, src: v });
            c.emit(Inst::Const { dst: found, w: Word::bool(true) });
            c.place(skip);
            Ok(())
        })?;
        let some = self.label();
        self.emit(Inst::Test { cond: found, when: true, to: some });
        self.fail(
            if min { "min of an empty set" } else { "max of an empty set" },
            ErrorKind::Undefined,
        );
        self.place(some);
        self.span = outer;
        Ok(best)
    }

    fn call(&mut self, f: FnId, args: &[Expr], scope: &mut Scope) -> R<Reg> {
        let p = self.p;
        let func = &p.fns[f.index()];
        if func.recursive || self.inlined >= MAX_INLINED {
            let regs: Vec<Reg> = args.iter().map(|a| self.expr(a, scope)).collect::<R<_>>()?;
            let func = self.function_index(f);
            let start = self.code.args.len() as u32;
            self.code.args.extend(regs);
            let dst = self.reg();
            self.emit(Inst::CallFn { func, args: start, dst });
            return Ok(dst);
        }
        let mut inner = Scope::new(func.locals.len());
        for (i, arg) in args.iter().enumerate() {
            let bind = self.bind_value(arg, scope)?;
            inner.set(LocalId(i as u32), bind);
        }
        self.inlined += 1;
        let r = self.expr(&func.body, &mut inner);
        self.inlined -= 1;
        r
    }

    /// The index of a subroutine function's code, which is compiled after the entries.
    fn function_index(&mut self, f: FnId) -> u32 {
        if self.arms.is_some() {
            self.stepped.insert(f);
        }
        if let Some(i) = self.fns.get(&f) {
            return *i;
        }
        let at = self.label();
        self.code.functions.push(FnCode {
            at,
            params: Vec::new(),
            regs: (0, 0),
            iters: (0, 0),
            builders: (0, 0),
        });
        let i = self.code.functions.len() as u32 - 1;
        self.fns.insert(f, i);
        self.pending.push(f);
        i
    }

    /// Whether `action(args)` has a successor: the action's code, stopping at its first yield.
    /// `Builtin::Defined`: `e`, or false if evaluating it is undefined. `e` runs in a `Try`
    /// region whose handler sets the result to false. An `enabled` it wraps directly is
    /// lenient: a branch of the action that is undefined yields nothing, and the others are
    /// still tried, so the answer doesn't depend on the order of the branches.
    fn defined(&mut self, e: &Expr, scope: &mut Scope) -> R<Reg> {
        let dst = self.reg();
        let owner = self.owner.or_else(|| self.actions.last().map(|f| f.action));
        let outer = std::mem::replace(&mut self.owner, owner);
        let (handler, end) = (self.label(), self.label());
        let site = self.try_site();
        self.emit(Inst::Try { handler, site });
        let v = match &e.kind {
            ExprKind::Enabled(action, args) => self.enabled_as(*action, args, scope, true)?,
            _ => self.expr(e, scope)?,
        };
        self.emit(Inst::EndTry);
        self.emit(Inst::Move { dst, src: v });
        self.emit(Inst::Jump { to: end });
        self.place(handler);
        self.emit(Inst::Const { dst, w: Word::FALSE });
        self.place(end);
        self.owner = outer;
        Ok(dst)
    }

    /// A new `Try` region's site, owned by the goal being compiled.
    fn try_site(&mut self) -> u32 {
        self.code.tries.push(crate::code::TrySite { owner: self.owner });
        self.code.caught.push(std::sync::atomic::AtomicBool::new(false));
        self.code.tries.len() as u32 - 1
    }

    /// `then`, compiled in a `Try` region of its own when the action is lenient: an
    /// undefined error in it ends only it, and the code after it goes on.
    fn region(&mut self, then: impl FnOnce(&mut Self) -> R<()>) -> R<()> {
        if !self.lenient {
            return then(self);
        }
        let handler = self.label();
        let site = self.try_site();
        self.emit(Inst::Try { handler, site });
        then(self)?;
        self.emit(Inst::EndTry);
        self.place(handler);
        Ok(())
    }

    fn enabled(&mut self, action: ActionId, args: &[Expr], scope: &mut Scope) -> R<Reg> {
        self.enabled_as(action, args, scope, false)
    }

    /// `enabled(action(args))`, lenient or not ([`Compiler::defined`]).
    fn enabled_as(
        &mut self,
        action: ActionId,
        args: &[Expr],
        scope: &mut Scope,
        lenient: bool,
    ) -> R<Reg> {
        let p = self.p;
        let a = &p.actions[action.index()];
        if self.actions.iter().any(|f| f.action == action) {
            return Err(Error::new(format!("the action {} calls itself", a.name)).at(a.span));
        }
        let mut inner = Scope::new(a.locals.len());
        for (i, arg) in args.iter().enumerate() {
            let bind = self.bind_value(arg, scope)?;
            inner.set(LocalId(i as u32), bind);
        }
        // `enabled` asks of every step the action can make, whatever a gate says.
        let gates = self.gates.take();
        let reg = self.fresh(Word::FALSE);
        let mark = self.reg();
        let done = self.label();
        self.emit(Inst::StackMark { dst: mark });
        self.actions.push(Frame { action, args: Vec::new(), names: false });
        let body = self.body(action);
        let outer = std::mem::replace(&mut self.lenient, lenient);
        let stepped = self.step(&body, &mut inner, Yield::Flag { reg, mark, done });
        self.lenient = outer;
        self.gates = gates;
        stepped?;
        self.actions.pop();
        self.place(done);
        Ok(reg)
    }

    /// `base` with the value at `path` replaced by `value`.
    fn update_path(
        &mut self,
        base: Reg,
        ty: Ty,
        path: &[PathStep],
        value: &Expr,
        scope: &mut Scope,
    ) -> R<Reg> {
        let p = self.p;
        let Some((step, rest)) = path.split_first() else {
            return self.expr(value, scope);
        };
        let dst = self.reg();
        match step {
            PathStep::Field(i) | PathStep::Component(i) => {
                let new = if rest.is_empty() {
                    self.expr(value, scope)?
                } else {
                    let inner = self.reg();
                    self.emit(Inst::Field { dst: inner, src: base, index: *i });
                    let inner_ty = self.component_ty(ty, *i)?;
                    self.update_path(inner, inner_ty, rest, value, scope)?
                };
                self.emit(Inst::SetField { dst, src: base, index: *i, value: new });
            }
            PathStep::Index(key) => {
                let k = self.expr(key, scope)?;
                let (get, put, inner_ty) = match p.ty(ty) {
                    Type::Map(_, v) => (Op2::Get, Op3::Put, *v),
                    Type::Seq(t) => (Op2::Index, Op3::SetIndex, *t),
                    _ => {
                        return Err(self.error(
                            "an update that indexes a value that isn't a map or a sequence",
                        ));
                    }
                };
                let new = if rest.is_empty() {
                    self.expr(value, scope)?
                } else {
                    let inner = self.op2(get, base, k);
                    self.update_path(inner, inner_ty, rest, value, scope)?
                };
                self.emit(Inst::Op3 { op: put, dst, a: base, b: k, c: new });
            }
        }
        Ok(dst)
    }

    /// The type of field or component `i` of a struct or tuple type.
    fn component_ty(&self, ty: Ty, i: u32) -> R<Ty> {
        let p = self.p;
        match p.ty(ty) {
            Type::Def(id) => match &p.def(*id).kind {
                TypeDefKind::Struct(fields) => Ok(fields[i as usize].ty),
                _ => Err(self.error("a field of a type that isn't a struct")),
            },
            Type::Tuple(tys) => Ok(tys[i as usize]),
            _ => Err(self.error("a field of a value that isn't a struct or a tuple")),
        }
    }

    // Domains and patterns.

    /// A loop over a domain's elements, in order, with `body` compiled once inside it.
    fn each(
        &mut self,
        domain: &Domain,
        scope: &mut Scope,
        body: impl FnOnce(&mut Self, &mut Scope, Reg) -> R<()>,
    ) -> R<()> {
        let it = self.code.iters;
        self.code.iters += 1;
        match domain {
            Domain::Set(set) => match &set.kind {
                ExprKind::Builtin(Builtin::RangeSet, args) => {
                    let (lo, hi) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                    self.emit(Inst::IterRange { it, lo, hi, inclusive: true });
                }
                ExprKind::Builtin(Builtin::RangeSetExcl, args) => {
                    let (lo, hi) = (self.expr(&args[0], scope)?, self.expr(&args[1], scope)?);
                    self.emit(Inst::IterRange { it, lo, hi, inclusive: false });
                }
                _ => {
                    let src = self.expr(set, scope)?;
                    self.emit(Inst::IterStart { it, src });
                }
            },
            Domain::Type(ty) => {
                let w = self.type_values(*ty)?;
                let src = self.konst(w);
                self.emit(Inst::IterStart { it, src });
            }
            // A sequence's words are its elements, in order.
            Domain::Seq(seq) => {
                let src = self.expr(seq, scope)?;
                self.emit(Inst::IterStart { it, src });
            }
        }
        let (top, done) = (self.label(), self.label());
        let elem = self.reg();
        self.place(top);
        self.emit(Inst::IterNext { it, dst: elem, done });
        body(self, scope, elem)?;
        self.emit(Inst::Jump { to: top });
        self.place(done);
        Ok(())
    }

    /// A sum under a symmetry: its positive and its negative values add up apart, and it
    /// stops the check if either part passes an `Int`. Whether a running total overflows
    /// depends on the order of the values, which compares atoms, so the symmetric evaluator
    /// refuses a sum that can overflow in some order (RFD0007). The two parts' total can't
    /// overflow, one being at least 0 and the other at most 0.
    fn sum_apart(
        &mut self,
        binders: &[(LocalId, Domain)],
        value: &Expr,
        scope: &mut Scope,
    ) -> R<Reg> {
        let zero = self.heap.int(0);
        let (lo, hi) = (self.heap.int(i64::MIN), self.heap.int(i64::MAX));
        let (lo, hi, nought) = (self.konst(lo), self.konst(hi), self.konst(zero));
        let (pos, neg) = (self.fresh(zero), self.fresh(zero));
        self.nest(binders, scope, &mut |c, scope| {
            let v = c.expr(value, scope)?;
            let below = c.op2(Op2::Lt, v, nought);
            let (up, fits, end) = (c.label(), c.label(), c.label());
            c.emit(Inst::Test { cond: below, when: false, to: up });
            // neg + v < MIN, as neg < MIN - v, which is in range for v < 0.
            let room = c.op2(Op2::Sub, lo, v);
            let over = c.op2(Op2::Lt, neg, room);
            c.emit(Inst::Test { cond: over, when: false, to: fits });
            c.fail(SUM, ErrorKind::Internal);
            c.place(fits);
            let less = c.op2(Op2::Add, neg, v);
            c.emit(Inst::Move { dst: neg, src: less });
            c.emit(Inst::Jump { to: end });
            c.place(up);
            // pos + v > MAX, as MAX - v < pos, which is in range for v >= 0.
            let (room, fits) = (c.op2(Op2::Sub, hi, v), c.label());
            let over = c.op2(Op2::Lt, room, pos);
            c.emit(Inst::Test { cond: over, when: false, to: fits });
            c.fail(SUM, ErrorKind::Internal);
            c.place(fits);
            let more = c.op2(Op2::Add, pos, v);
            c.emit(Inst::Move { dst: pos, src: more });
            c.place(end);
            Ok(())
        })?;
        Ok(self.op2(Op2::Add, pos, neg))
    }

    /// Whether a loop over `domain` visits atoms of a type the model's symmetry permutes, in
    /// spock's order, which compares atoms. Then `all`, `any` and `choose` over it evaluate
    /// every element rather than stopping at the first that decides them: stopping early
    /// would make whether a state errors depend on the atoms' names, so the state kept for a
    /// class could hide an error its renamings have (RFD0007, "The symmetric evaluator").
    fn atom_ordered(&self, domain: &Domain) -> bool {
        // A sequence is visited by position, which renaming atoms doesn't change.
        let ty = match domain {
            Domain::Type(ty) => *ty,
            Domain::Set(set) => set.ty,
            Domain::Seq(_) => return false,
        };
        self.permuted.as_ref().is_some_and(|m| m.ty(self.p, ty))
    }

    /// Loops over every combination of the binders' domains, a later domain seeing the
    /// earlier binders, with `inner` compiled once inside them.
    fn nest(
        &mut self,
        binders: &[(LocalId, Domain)],
        scope: &mut Scope,
        inner: &mut dyn FnMut(&mut Self, &mut Scope) -> R<()>,
    ) -> R<()> {
        match binders.split_first() {
            None => inner(self, scope),
            Some(((local, domain), rest)) => self.each(domain, scope, |c, scope, elem| {
                scope.set(*local, Bind::Reg(elem));
                c.nest(rest, scope, inner)
            }),
        }
    }

    /// Code that jumps to `fail` unless `v`, of type `ty`, matches `pattern`, and binds the
    /// pattern's locals if it does.
    fn pattern(
        &mut self,
        pattern: &Pattern,
        v: Reg,
        ty: Ty,
        scope: &mut Scope,
        fail: Label,
    ) -> R<()> {
        let p = self.p;
        match pattern {
            Pattern::Wild => {}
            Pattern::Bind(local) => {
                // Alternatives of an `or` bind a local in the same register.
                let r = match scope.locals[local.index()] {
                    Some(Bind::Reg(r)) => r,
                    _ => {
                        let r = self.reg();
                        scope.set(*local, Bind::Reg(r));
                        r
                    }
                };
                self.emit(Inst::Move { dst: r, src: v });
            }
            Pattern::Bool(b) => self.test_eq(v, Word::bool(*b), fail),
            Pattern::Int(n) => {
                let w = self.heap.int(*n);
                self.test_eq(v, w, fail);
            }
            Pattern::BitVec(n) => {
                let w = self.heap.bitvec(*n);
                self.test_eq(v, w, fail);
            }
            Pattern::Atom(t, i) => self.test_eq(v, Word::atom(t.0, *i), fail),
            Pattern::Ctor(t, i, fields) => {
                let ctor = self.op1(Op1::CtorOf, v);
                self.test_eq(ctor, Word::ctor(t.0, *i), fail);
                let TypeDefKind::Variant(ctors) = &p.def(*t).kind else {
                    return Err(self.error("a constructor pattern on a type that isn't a variant"));
                };
                let decl = &ctors[*i as usize];
                for (j, sub) in fields.iter().enumerate() {
                    if matches!(sub, Pattern::Wild) {
                        continue;
                    }
                    let r = self.reg();
                    self.emit(Inst::Payload { dst: r, src: v, index: j as u32 });
                    self.pattern(sub, r, decl.fields[j].ty, scope, fail)?;
                }
            }
            Pattern::Tuple(items) => {
                let Type::Tuple(tys) = p.ty(ty) else {
                    return Err(self.error("a tuple pattern on a value that isn't a tuple"));
                };
                for (j, sub) in items.iter().enumerate() {
                    if matches!(sub, Pattern::Wild) {
                        continue;
                    }
                    let r = self.reg();
                    self.emit(Inst::Field { dst: r, src: v, index: j as u32 });
                    self.pattern(sub, r, tys[j], scope, fail)?;
                }
            }
            Pattern::Or(alternatives) => {
                let matched = self.label();
                for (k, alt) in alternatives.iter().enumerate() {
                    if k + 1 == alternatives.len() {
                        self.pattern(alt, v, ty, scope, fail)?;
                    } else {
                        let next = self.label();
                        self.pattern(alt, v, ty, scope, next)?;
                        self.emit(Inst::Jump { to: matched });
                        self.place(next);
                    }
                }
                self.place(matched);
            }
        }
        Ok(())
    }

    fn test_eq(&mut self, v: Reg, w: Word, fail: Label) {
        let k = self.konst(w);
        let t = self.op2(Op2::Eq, v, k);
        self.emit(Inst::Test { cond: t, when: false, to: fail });
    }

    // Finite types.

    /// The set of every value of a finite type, built once.
    fn type_values(&mut self, ty: Ty) -> R<Word> {
        if let Some(w) = self.type_values.get(&ty) {
            return Ok(*w);
        }
        let mut values = self.values_of(ty)?;
        let w = self.heap.set(&mut values);
        self.type_values.insert(ty, w);
        Ok(w)
    }

    /// Every value of a finite type, sorted.
    fn values_of(&mut self, ty: Ty) -> R<Vec<Word>> {
        let p = self.p;
        let mut values = match p.ty(ty) {
            Type::Bool => vec![Word::FALSE, Word::TRUE],
            Type::BitVec(_) => {
                return Err(
                    self.error(format!("{} can't be enumerated; use an explicit set", p.show(ty)))
                );
            }
            Type::Int | Type::Nat | Type::Seq(_) => {
                return Err(self.error(format!(
                    "{} has infinitely many values, so it can't be enumerated",
                    p.show(ty)
                )));
            }
            Type::Range { lo, hi } => {
                let (lo, hi) = (self.consts[lo.index()], self.consts[hi.index()]);
                let set = self.heap.range(lo, hi).map_err(|e| e.at(self.span))?;
                self.heap.store.words(set).to_vec()
            }
            Type::Def(id) => match &p.def(*id).kind {
                TypeDefKind::Atoms(atoms) => {
                    (0..atoms.len()).map(|i| Word::atom(id.0, i as u32)).collect()
                }
                TypeDefKind::Abstract => {
                    return Err(Error::new(format!(
                        "abstract type {} can't be enumerated",
                        p.def(*id).name
                    ))
                    .at(self.span));
                }
                TypeDefKind::Variant(ctors) => {
                    let mut out = Vec::new();
                    for (i, ctor) in ctors.iter().enumerate() {
                        let c = Word::ctor(id.0, i as u32);
                        if ctor.fields.is_empty() {
                            out.push(c);
                            continue;
                        }
                        let lists: Vec<Vec<Word>> =
                            ctor.fields.iter().map(|f| self.values_of(f.ty)).collect::<R<_>>()?;
                        for combination in self.product(&lists, ty)? {
                            out.push(self.heap.data(c, &combination));
                        }
                    }
                    out
                }
                TypeDefKind::Struct(fields) => {
                    let lists: Vec<Vec<Word>> =
                        fields.iter().map(|f| self.values_of(f.ty)).collect::<R<_>>()?;
                    let combinations = self.product(&lists, ty)?;
                    combinations.iter().map(|c| self.heap.tuple(c)).collect()
                }
            },
            Type::Tuple(tys) => {
                let lists: Vec<Vec<Word>> =
                    tys.iter().map(|t| self.values_of(*t)).collect::<R<_>>()?;
                let combinations = self.product(&lists, ty)?;
                combinations.iter().map(|c| self.heap.tuple(c)).collect()
            }
            Type::Set(t) => {
                let elements = self.values_of(*t)?;
                if elements.len() > MAX_SET_ELEMENTS {
                    return Err(self.error(format!(
                        "{} has 2^{} values, more than spock enumerates",
                        p.show(ty),
                        elements.len()
                    )));
                }
                let set = self.heap.set_sorted(&elements);
                let subsets = self.heap.subsets(set).map_err(|e| e.at(self.span))?;
                self.heap.store.words(subsets).to_vec()
            }
            Type::Map(k, v) => {
                let (keys, values) = (self.values_of(*k)?, self.values_of(*v)?);
                let count = ((values.len() + 1) as f64).powi(keys.len() as i32);
                if count > MAX_ELEMENTS as f64 {
                    return Err(
                        self.error(format!("{} has more values than spock enumerates", p.show(ty)))
                    );
                }
                // Each key is absent, or mapped to one of the values.
                let choices: Vec<Vec<Option<Word>>> = keys
                    .iter()
                    .map(|_| {
                        std::iter::once(None).chain(values.iter().copied().map(Some)).collect()
                    })
                    .collect();
                let mut out = Vec::new();
                let mut digits = vec![0usize; keys.len()];
                let mut words = Vec::new();
                loop {
                    words.clear();
                    for ((key, choice), d) in keys.iter().zip(&choices).zip(&digits) {
                        if let Some(v) = choice[*d] {
                            words.extend([*key, v]);
                        }
                    }
                    out.push(self.heap.map_sorted(&words));
                    let mut i = keys.len();
                    loop {
                        if i == 0 {
                            break;
                        }
                        i -= 1;
                        digits[i] += 1;
                        if digits[i] < choices[i].len() {
                            break;
                        }
                        digits[i] = 0;
                    }
                    if digits.iter().all(|d| *d == 0) {
                        break;
                    }
                }
                out
            }
        };
        let heap = &*self.heap;
        values.sort_unstable_by(|a, b| heap.cmp(*a, *b));
        Ok(values)
    }

    /// Every combination of one element from each list, in lexicographic order.
    fn product(&self, lists: &[Vec<Word>], ty: Ty) -> R<Vec<Vec<Word>>> {
        let count = lists.iter().map(|l| l.len() as f64).product::<f64>();
        if count > MAX_ELEMENTS as f64 {
            return Err(
                self.error(format!("{} has more values than spock enumerates", self.p.show(ty)))
            );
        }
        let mut out = vec![Vec::new()];
        for list in lists {
            out = out
                .into_iter()
                .flat_map(|prefix| {
                    list.iter().map(move |w| {
                        let mut c = prefix.clone();
                        c.push(*w);
                        c
                    })
                })
                .collect();
        }
        Ok(out)
    }
}

/// A call in `body` on the state an earlier call in it gave, if there is one: the earlier
/// call's action and the later's.
fn chained(body: &Step) -> Option<(ActionId, ActionId)> {
    let mut todo: Vec<(&Step, Vec<(LocalId, ActionId)>)> = vec![(body, Vec::new())];
    while let Some((step, bound)) = todo.pop() {
        match step {
            Step::Yield(_) | Step::Stop | Step::Random { .. } => {}
            Step::Let { then, .. } | Step::OneOf { then, .. } => todo.push((then, bound)),
            Step::Any(branches) => todo.extend(branches.iter().map(|b| (b, bound.clone()))),
            Step::If { then, otherwise, .. } => {
                todo.push((then, bound.clone()));
                todo.push((otherwise, bound));
            }
            Step::Match { arms, .. } => todo.extend(arms.iter().map(|(_, a)| (a, bound.clone()))),
            Step::Bind { local, action, args, then } => {
                let from = args.first().and_then(|a| match a.kind {
                    ExprKind::Local(l) => bound.iter().find(|(b, _)| *b == l),
                    _ => None,
                });
                if let Some(&(_, first)) = from {
                    return Some((first, *action));
                }
                let mut bound = bound;
                bound.push((*local, *action));
                todo.push((then, bound));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    /// Whether the code for a step setting `s` to `value` builds a value while checking.
    fn builds(value: &str) -> bool {
        let source = format!(
            "type Color = | Red | Green | Blue
            const N: Int;
            struct State {{ z: Int, s: Set<Int>, t: (Int, Seq<Int>), b: Bool }}
            impl State {{
                action init() -> State {{ State {{ z: 0, s: {{}}, t: (0, []), b: false }} }}
                action next(self) -> State {{ Self {{ ..self, {value} }} }}
            }}
            model m {{ const N = 3; init = State::init; next = State::next; }}"
        );
        let program = spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
        let store = Store::new(12, 1);
        let mut heap = Heap::new(store.writer(0));
        let compiled = compile(&program, &[], &[], &mut heap, Backend::default(), false, None)
            .expect("the spec compiles");
        compiled.code.insts.iter().any(|inst| {
            matches!(
                inst,
                Inst::BuildFinish { .. } | Inst::Op2 { op: Op2::Range | Op2::RangeExcl, .. }
            )
        })
    }

    #[test]
    fn literal_values_are_built_when_compiling() {
        assert!(!builds("z: 1"));
        assert!(!builds("s: {3, 1, N}"));
        assert!(!builds("s: 1..=N"));
        assert!(!builds("s: (0..N) - {1}"));
        assert!(!builds("t: (N, [2, 1])"));
        assert!(!builds("b: Blue in {Red, Blue}"));
        assert!(!builds("z: (0..=4095).len()"));
    }

    #[test]
    fn a_range_is_counted_without_being_built() {
        // Its bounds say how many elements it has, whenever they are known.
        assert!(!builds("z: (self.z..=self.z + 5).len()"));
        assert!(!builds("z: (self.z..self.z + 5).len()"));
        assert!(!builds("z: (0..=99999999).len()"));
        // As a value, or as an operand, it is a set.
        assert!(builds("s: self.z..=self.z + 5"));
        assert!(builds("z: ((self.z..=self.z + 5) | {0}).len()"));
    }

    #[test]
    fn a_comprehension_counted_or_folded_is_not_built() {
        // Counted, where the value reads the binders back.
        assert!(!builds("z: { x for x in self.s if x > 1 }.len()"));
        assert!(!builds("z: { (x, y) for x in self.s, y in self.s if x < y }.len()"));
        // Its least or greatest integer.
        assert!(!builds("z: { x + self.z for x in self.s }.min()"));
        assert!(!builds("z: { x % 2 for x in self.s if x > 0 }.max()"));
        // Closed: worked out once, when compiling.
        assert!(!builds("s: { x * N for x in 0..4 }"));
        assert!(!builds("z: { (dx, dy) for dx in -1..=1, dy in -1..=1 if dx != 0 }.len()"));
        // A value that may give the same element twice is a set to count.
        assert!(builds("z: { x % 2 for x in self.s }.len()"));
        assert!(builds("z: { self.z for x in self.s }.len()"));
        // A min over loops no collection bounds may be of a set too large to build.
        assert!(builds("z: { x for x in 0..self.z }.min()"));
    }

    #[test]
    fn long_chains_compile_in_a_small_stack() {
        // `a || b || ..` and `a + b + ..` nest down their left side as deep as they are long.
        // In wasm the compiler runs on the JavaScript engine's stack, which in Safari's Workers
        // ran out in chains of 230 terms (RFD0011). They compile in a loop, so a stack the
        // recursion would need many times over holds chains of 3,000 terms.
        let chain = |term: &str, op: &str| vec![term; 3000].join(op);
        let source = format!(
            "struct State {{ x: 0..=1 }}
            impl State {{
                action init() -> State {{ State {{ x: 0 }} }}
                action next(self) -> State {{ Self {{ x: 1 - self.x }} }}
                fn one_holds(self) -> Bool {{ {} }}
                fn all_hold(self) -> Bool {{ {} }}
                fn sum_fits(self) -> Bool {{ {} >= 0 }}
            }}
            model m {{
                init = State::init;
                next = State::next;
                invariants = [State::one_holds, State::all_hold, State::sum_fits];
            }}",
            chain("self.x == 0", " || "),
            chain("self.x <= 1", " && "),
            chain("self.x", " + "),
        );
        let program = spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
        let compiles = || {
            let store = Store::new(12, 1);
            let mut heap = Heap::new(store.writer(0));
            compile(&program, &[], &[], &mut heap, Backend::default(), false, None).is_ok()
        };
        let small = std::thread::Builder::new().stack_size(256 * 1024);
        let compiled = std::thread::scope(|s| small.spawn_scoped(s, compiles).map(|t| t.join()));
        assert!(matches!(compiled, Ok(Ok(true))), "the spec compiles");
    }

    #[test]
    fn long_lets_and_else_ifs_compile_in_a_small_stack() {
        // A block's lets nest each in the last, as an `if`'s `else if`s and an action's
        // `require`s do, as deep as a spec writes them. The compiler goes down them in a loop,
        // as do its copies of the actions' bodies, hoisted and dropped, and the naming of a
        // trace's steps, so a stack the recursion would need many times over holds chains of
        // 3,000 (RFD0011).
        let n = 3000;
        let lets: String = (1..n).map(|i| format!("let v{i} = v{} + 1; ", i - 1)).collect();
        let else_ifs: String =
            (0..n).map(|i| format!("if self.x == {i} {{ {i} }} else ")).collect();
        let statements = |v: &str| -> String {
            (1..n).map(|i| format!("let {v}{i} = {v}{}; require {v}{i} <= 1; ", i - 1)).collect()
        };
        let else_steps: String = (0..n)
            .map(|i| format!("if self.x == {i} {{ Self {{ x: {} }} }} else ", (i + 1) % 2))
            .collect();
        let source = format!(
            "struct State {{ x: 0..=1 }}
            impl State {{
                action init() -> State {{ let i0 = one_of(0..=1); {init}State {{ x: i{last} }} }}
                action flip(self) -> State {{ let s0 = self.x; {flip}Self {{ x: 1 - s{last} }} }}
                action pick(self) -> State {{ let k = one_of(0..=1); {pick}{{ Self {{ x: k }} }} }}
                action next(self) -> State {{ any {{ self.flip(), self.pick() }} }}
                fn lets(self) -> Int {{ let v0 = self.x; {lets}v{last} - {last} }}
                fn else_ifs(self) -> Int {{ {else_ifs}{{ 7 }} }}
                fn fits(self) -> Bool {{ self.lets() == self.x && self.else_ifs() <= 1 }}
            }}
            model m {{ init = State::init; next = State::next; invariants = [State::fits]; }}",
            init = statements("i"),
            flip = statements("s"),
            pick = else_steps,
            last = n - 1,
        );
        let program = spock_types::load("test.spock", &source, Some("m")).expect("the spec loads");
        let compiles = || {
            let store = Store::new(12, 1);
            let mut heap = Heap::new(store.writer(0));
            // The VM's loop, as in wasm: machine code would take seconds in cranelift.
            let compiled = compile(&program, &[], &[], &mut heap, Backend::Vm, false, None).is_ok();
            compiled && crate::trace::step_actions(&program) == ["State::flip", "State::pick"]
        };
        let small = std::thread::Builder::new().stack_size(256 * 1024);
        let compiled = std::thread::scope(|s| small.spawn_scoped(s, compiles).map(|t| t.join()));
        assert!(matches!(compiled, Ok(Ok(true))), "the spec compiles");
    }

    #[test]
    fn values_that_read_the_state_are_built_when_checking() {
        assert!(builds("s: {3, self.z}"));
        assert!(builds("s: 1..=self.z"));
        assert!(builds("t: (N, [2, self.z])"));
        assert!(builds("b: Blue in {Red, if self.b { Blue } else { Green }}"));
        // Longer ranges, which may never be evaluated, aren't built when compiling.
        assert!(builds("s: 0..=4096"));
        assert!(builds("z: ((0..=4096) - {1}).len()"));
    }
}

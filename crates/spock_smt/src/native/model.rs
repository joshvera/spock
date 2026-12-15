//! Concrete model construction, expression evaluation, SMT-LIB2 Sexp formatting, and
//! SAT self-verification for the native CDCL(T) solver.

use rustc_hash::FxHashMap;

use crate::cdcl::Lit;
use crate::native::adt::AdtTheory;
use crate::native::arrays::ArrayTheory;
use crate::native::ast::{Sort, SortId, Term, TermArena, TermId};
use crate::native::euf::{EufSolver, NodeId};
use crate::native::lia::LiaSolver;
use crate::native::rational::{BigInt, BigRat};
use crate::sexp::Sexp;

/// Concrete semantic value produced by the native solver's model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelVal {
    Bool(bool),
    Int(BigInt),
    Real(BigRat),
    Uninterpreted(String),
    Datatype { ctor: String, args: Vec<ModelVal> },
    Array { sort: SortId, default: Box<ModelVal>, entries: Vec<(ModelVal, ModelVal)> },
}

impl ModelVal {
    /// Formats this value as an SMT-LIB2 `Sexp` directly consumable by `decode.rs`.
    pub fn to_sexp(&self, arena: &TermArena) -> Sexp {
        match self {
            ModelVal::Bool(b) => Sexp::Atom(if *b { "true" } else { "false" }.to_owned()),
            ModelVal::Int(n) => {
                if n.is_neg() {
                    Sexp::List(vec![Sexp::Atom("-".to_owned()), Sexp::Atom(n.abs().to_string())])
                } else {
                    Sexp::Atom(n.to_string())
                }
            }
            ModelVal::Real(r) => {
                let mag = if r.den().is_one() {
                    Sexp::Atom(format!("{}.0", r.num().abs()))
                } else {
                    Sexp::List(vec![
                        Sexp::Atom("/".to_owned()),
                        Sexp::Atom(format!("{}.0", r.num().abs())),
                        Sexp::Atom(format!("{}.0", r.den())),
                    ])
                };
                if r.is_neg() {
                    Sexp::List(vec![Sexp::Atom("-".to_owned()), mag])
                } else {
                    mag
                }
            }
            ModelVal::Uninterpreted(atom) => Sexp::Atom(atom.clone()),
            ModelVal::Datatype { ctor, args } => {
                if args.is_empty() {
                    Sexp::Atom(ctor.clone())
                } else {
                    let mut items = Vec::with_capacity(args.len() + 1);
                    items.push(Sexp::Atom(ctor.clone()));
                    for a in args {
                        items.push(a.to_sexp(arena));
                    }
                    Sexp::List(items)
                }
            }
            ModelVal::Array { sort, default, entries } => {
                let sort_sexp = sort_to_sexp(arena, *sort);
                let mut acc = Sexp::List(vec![
                    Sexp::List(vec![
                        Sexp::Atom("as".to_owned()),
                        Sexp::Atom("const".to_owned()),
                        sort_sexp,
                    ]),
                    default.to_sexp(arena),
                ]);
                for (k, v) in entries {
                    acc = Sexp::List(vec![
                        Sexp::Atom("store".to_owned()),
                        acc,
                        k.to_sexp(arena),
                        v.to_sexp(arena),
                    ]);
                }
                acc
            }
        }
    }

    /// Structural array equality (comparing default + all keys present in either array).
    pub fn array_eq(&self, other: &ModelVal) -> bool {
        match (self, other) {
            (
                ModelVal::Array { default: d1, entries: e1, .. },
                ModelVal::Array { default: d2, entries: e2, .. },
            ) => {
                if !d1.sem_eq(d2) {
                    return false;
                }
                for (k, _) in e1.iter().chain(e2.iter()) {
                    if !self.array_select(k).sem_eq(&other.array_select(k)) {
                        return false;
                    }
                }
                true
            }
            _ => self == other,
        }
    }

    pub fn sem_eq(&self, other: &ModelVal) -> bool {
        match (self, other) {
            (ModelVal::Array { .. }, ModelVal::Array { .. }) => self.array_eq(other),
            (
                ModelVal::Datatype { ctor: c1, args: a1 },
                ModelVal::Datatype { ctor: c2, args: a2 },
            ) => c1 == c2 && a1.len() == a2.len() && a1.iter().zip(a2).all(|(x, y)| x.sem_eq(y)),
            _ => self == other,
        }
    }

    pub fn array_select(&self, key: &ModelVal) -> ModelVal {
        let ModelVal::Array { default, entries, .. } = self else {
            return self.clone();
        };
        for (k, v) in entries.iter().rev() {
            if k.sem_eq(key) {
                return v.clone();
            }
        }
        (**default).clone()
    }
}

fn sort_to_sexp(arena: &TermArena, sort: SortId) -> Sexp {
    match arena.sort(sort) {
        Sort::Bool => Sexp::Atom("Bool".to_owned()),
        Sort::Int => Sexp::Atom("Int".to_owned()),
        Sort::Real => Sexp::Atom("Real".to_owned()),
        Sort::String => Sexp::Atom("String".to_owned()),
        Sort::BitVec(w) => Sexp::List(vec![
            Sexp::Atom("_".to_owned()),
            Sexp::Atom("BitVec".to_owned()),
            Sexp::Atom(w.to_string()),
        ]),
        Sort::Seq(e) => Sexp::List(vec![Sexp::Atom("Seq".to_owned()), sort_to_sexp(arena, *e)]),
        Sort::Array(k, v) => Sexp::List(vec![
            Sexp::Atom("Array".to_owned()),
            sort_to_sexp(arena, *k),
            sort_to_sexp(arena, *v),
        ]),
        Sort::Uninterpreted(n) | Sort::Datatype(n) => Sexp::Atom(n.clone()),
    }
}

/// Complete model extracted from a `Sat` CDCL(T) state.
#[derive(Debug, Clone, Default)]
pub struct Model {
    /// Assigned value for every EUF equivalence-class representative `TermId` / `Var` name.
    pub var_vals: FxHashMap<String, ModelVal>,
    /// Function interpretation tables: `func_name -> list of (args, result)`.
    pub func_tables: FxHashMap<String, Vec<(Vec<ModelVal>, ModelVal)>>,
    /// Direct values for interned terms present during solving.
    pub term_vals: FxHashMap<TermId, ModelVal>,
}

impl Model {
    /// Builds a concrete [`Model`] from a consistent SAT + EUF + LIA + Arrays + ADT state.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        arena: &TermArena,
        sat_model: &[bool],
        term_to_lit: &FxHashMap<TermId, Lit>,
        euf: &EufSolver,
        lia: &LiaSolver,
        arrays: &ArrayTheory,
        adt: &AdtTheory,
    ) -> Self {
        let lia_vals = lia.compute_concrete_model();
        let mut builder = ModelBuilder {
            arena,
            sat_model,
            term_to_lit,
            euf,
            lia,
            lia_vals,
            arrays,
            adt,
            class_vals: FxHashMap::default(),
            uninterp_counters: FxHashMap::default(),
            in_progress: FxHashMap::default(),
        };

        // Pre-index constructors and const-arrays by EUF root.
        let mut class_ctor: FxHashMap<NodeId, usize> = FxHashMap::default();
        for (i, c) in adt.ctors.iter().enumerate() {
            class_ctor.entry(euf.find(c.node)).or_insert(i);
        }
        let mut class_const_arr: FxHashMap<NodeId, TermId> = FxHashMap::default();
        for ca in &arrays.consts {
            class_const_arr.entry(euf.find(ca.node)).or_insert(ca.val_term);
        }

        // First assign concrete values to all non-array EUF equivalence classes.
        let mut model = Model::default();
        for tid_raw in 0..arena.num_terms() {
            let tid = TermId(tid_raw as u32);
            if let Some(node) = euf.node_of(tid)
                && !matches!(arena.sort(arena.term_sort(tid)), Sort::Array(_, _))
            {
                let v = builder.resolve_node(node, &class_ctor, &class_const_arr);
                model.term_vals.insert(tid, v);
            }
        }

        // Next build Array values for every array EUF class using all selects and stores.
        // Group selects and stores by EUF root.
        let mut array_roots: Vec<(NodeId, SortId)> = Vec::new();
        let mut seen_arr_roots = rustc_hash::FxHashSet::default();
        for tid_raw in 0..arena.num_terms() {
            let tid = TermId(tid_raw as u32);
            let sort = arena.term_sort(tid);
            if matches!(arena.sort(sort), Sort::Array(_, _))
                && let Some(node) = euf.node_of(tid)
            {
                let root = euf.find(node);
                if seen_arr_roots.insert(root) {
                    array_roots.push((root, sort));
                }
            }
        }

        // Assign array values (multi-pass for nested arrays if needed).
        for &(root, sort) in &array_roots {
            let val = builder.resolve_array_root(root, sort, &class_ctor, &class_const_arr);
            builder.class_vals.insert(root, val);
        }

        // Populate `model.term_vals`, `model.var_vals`, and `model.func_tables`.
        for tid_raw in 0..arena.num_terms() {
            let tid = TermId(tid_raw as u32);
            let val = if let Some(node) = euf.node_of(tid) {
                let root = euf.find(node);
                builder
                    .class_vals
                    .get(&root)
                    .cloned()
                    .unwrap_or_else(|| builder.resolve_node(node, &class_ctor, &class_const_arr))
            } else if let Some(&lit) = term_to_lit.get(&tid) {
                ModelVal::Bool(eval_lit(sat_model, lit))
            } else if let Some(av) = lia.var_of(tid) {
                let r = &builder.lia_vals[av as usize];
                if arena.term_sort(tid) == arena.int_sort {
                    ModelVal::Int(r.num().clone())
                } else {
                    ModelVal::Real(r.clone())
                }
            } else {
                continue;
            };
            model.term_vals.insert(tid, val.clone());
            match arena.term(tid) {
                Term::Var { name, .. } => {
                    model.var_vals.insert(name.clone(), val);
                }
                Term::App { func, args, .. }
                    if !arena.ctor_lookup.contains_key(func.as_str())
                        && !arena.selector_lookup.contains_key(func.as_str()) =>
                {
                    let arg_vals: Vec<ModelVal> = args
                        .iter()
                        .map(|&a| {
                            euf.node_of(a)
                                .and_then(|n| builder.class_vals.get(&euf.find(n)).cloned())
                                .unwrap_or_else(|| default_val_for_sort(arena, arena.term_sort(a)))
                        })
                        .collect();
                    let entry = model.func_tables.entry(func.clone()).or_default();
                    if !entry.iter().any(|(k, _)| {
                        k.len() == arg_vals.len()
                            && k.iter().zip(&arg_vals).all(|(x, y)| x.sem_eq(y))
                    }) {
                        entry.push((arg_vals, val));
                    }
                }
                _ => {}
            }
        }

        model
    }

    /// Evaluates an arbitrary term in this model.
    pub fn eval(&self, arena: &TermArena, term: TermId) -> ModelVal {
        // Prefer direct structural evaluation for compound expressions so newly parsed
        // `(get-value ...)` queries (not in assertions) always evaluate accurately.
        match arena.term(term) {
            Term::BoolConst(b) => ModelVal::Bool(*b),
            Term::IntConst(n) => ModelVal::Int(n.clone()),
            Term::RealConst(r) => ModelVal::Real(r.clone()),
            Term::Var { name, sort } => self
                .var_vals
                .get(name)
                .cloned()
                .or_else(|| self.term_vals.get(&term).cloned())
                .unwrap_or_else(|| default_val_for_sort(arena, *sort)),
            Term::Not(a) => ModelVal::Bool(!self.eval_bool(arena, *a)),
            Term::And(args) => ModelVal::Bool(args.iter().all(|&a| self.eval_bool(arena, a))),
            Term::Or(args) => ModelVal::Bool(args.iter().any(|&a| self.eval_bool(arena, a))),
            Term::Xor(a, b) => ModelVal::Bool(self.eval_bool(arena, *a) ^ self.eval_bool(arena, *b)),
            Term::Implies(a, b) => {
                ModelVal::Bool(!self.eval_bool(arena, *a) || self.eval_bool(arena, *b))
            }
            Term::Eq(a, b) => {
                let va = self.eval(arena, *a);
                let vb = self.eval(arena, *b);
                ModelVal::Bool(va.sem_eq(&vb))
            }
            Term::Distinct(args) => {
                let vals: Vec<ModelVal> = args.iter().map(|&a| self.eval(arena, a)).collect();
                for i in 0..vals.len() {
                    for j in (i + 1)..vals.len() {
                        if vals[i].sem_eq(&vals[j]) {
                            return ModelVal::Bool(false);
                        }
                    }
                }
                ModelVal::Bool(true)
            }
            Term::Ite(c, t, f) => {
                if self.eval_bool(arena, *c) {
                    self.eval(arena, *t)
                } else {
                    self.eval(arena, *f)
                }
            }
            Term::Neg(a) => match self.eval(arena, *a) {
                ModelVal::Int(n) => ModelVal::Int(n.negate()),
                ModelVal::Real(r) => ModelVal::Real(r.negate()),
                other => other,
            },
            Term::Add(args) => {
                if arena.term_sort(term) == arena.real_sort {
                    let mut acc = BigRat::ZERO;
                    for &a in args {
                        acc = acc.add_ref(&self.eval_rat(arena, a));
                    }
                    ModelVal::Real(acc)
                } else {
                    let mut acc = BigInt::ZERO;
                    for &a in args {
                        acc = acc.add_ref(&self.eval_int(arena, a));
                    }
                    ModelVal::Int(acc)
                }
            }
            Term::Sub(args) => {
                if arena.term_sort(term) == arena.real_sort {
                    let mut acc = self.eval_rat(arena, args[0]);
                    for &a in &args[1..] {
                        acc = acc.sub_ref(&self.eval_rat(arena, a));
                    }
                    ModelVal::Real(acc)
                } else {
                    let mut acc = self.eval_int(arena, args[0]);
                    for &a in &args[1..] {
                        acc = acc.sub_ref(&self.eval_int(arena, a));
                    }
                    ModelVal::Int(acc)
                }
            }
            Term::Mul(args) => {
                if arena.term_sort(term) == arena.real_sort {
                    let mut acc = BigRat::ONE;
                    for &a in args {
                        acc = acc.mul_ref(&self.eval_rat(arena, a));
                    }
                    ModelVal::Real(acc)
                } else {
                    let mut acc = BigInt::ONE;
                    for &a in args {
                        acc = acc.mul_ref(&self.eval_int(arena, a));
                    }
                    ModelVal::Int(acc)
                }
            }
            Term::RealDiv(a, b) => {
                let va = self.eval_rat(arena, *a);
                let vb = self.eval_rat(arena, *b);
                if vb.is_zero() {
                    self.term_vals
                        .get(&term)
                        .cloned()
                        .unwrap_or(ModelVal::Real(BigRat::ZERO))
                } else {
                    ModelVal::Real(va.div_ref(&vb))
                }
            }
            Term::IntDiv(a, b) => {
                let va = self.eval_int(arena, *a);
                let vb = self.eval_int(arena, *b);
                if vb.is_zero() {
                    self.term_vals
                        .get(&term)
                        .cloned()
                        .unwrap_or(ModelVal::Int(BigInt::ZERO))
                } else {
                    ModelVal::Int(va.div_rem_euclid(&vb).0)
                }
            }
            Term::IntMod(a, b) => {
                let va = self.eval_int(arena, *a);
                let vb = self.eval_int(arena, *b);
                if vb.is_zero() {
                    self.term_vals
                        .get(&term)
                        .cloned()
                        .unwrap_or(ModelVal::Int(BigInt::ZERO))
                } else {
                    ModelVal::Int(va.div_rem_euclid(&vb).1)
                }
            }
            Term::Abs(a) => match self.eval(arena, *a) {
                ModelVal::Int(n) => ModelVal::Int(n.abs()),
                ModelVal::Real(r) => ModelVal::Real(r.abs()),
                other => other,
            },
            Term::Lt(a, b) => ModelVal::Bool(self.eval_rat(arena, *a) < self.eval_rat(arena, *b)),
            Term::Le(a, b) => ModelVal::Bool(self.eval_rat(arena, *a) <= self.eval_rat(arena, *b)),
            Term::Gt(a, b) => ModelVal::Bool(self.eval_rat(arena, *a) > self.eval_rat(arena, *b)),
            Term::Ge(a, b) => ModelVal::Bool(self.eval_rat(arena, *a) >= self.eval_rat(arena, *b)),
            Term::ToReal(a) => ModelVal::Real(BigRat::from_bigint(self.eval_int(arena, *a))),
            Term::ToInt(a) => ModelVal::Int(self.eval_rat(arena, *a).floor()),
            Term::IsInt(a) => ModelVal::Bool(self.eval_rat(arena, *a).is_integer()),
            Term::Select(arr, idx) => {
                let va = self.eval(arena, *arr);
                let vi = self.eval(arena, *idx);
                va.array_select(&vi)
            }
            Term::Store(arr, idx, val) => {
                let va = self.eval(arena, *arr);
                let vi = self.eval(arena, *idx);
                let vv = self.eval(arena, *val);
                if let ModelVal::Array { sort, default, mut entries } = va {
                    entries.push((vi, vv));
                    ModelVal::Array { sort, default, entries }
                } else {
                    va
                }
            }
            Term::ConstArray { sort, value } => ModelVal::Array {
                sort: *sort,
                default: Box::new(self.eval(arena, *value)),
                entries: Vec::new(),
            },
            Term::MapArray { op, args, sort } => {
                let arg_arrs: Vec<ModelVal> = args.iter().map(|&a| self.eval(arena, a)).collect();
                let defaults: Vec<ModelVal> = arg_arrs
                    .iter()
                    .map(|a| match a {
                        ModelVal::Array { default, .. } => (**default).clone(),
                        other => other.clone(),
                    })
                    .collect();
                let default = eval_map_op(op, &defaults);
                let mut keys: Vec<ModelVal> = Vec::new();
                for a in &arg_arrs {
                    if let ModelVal::Array { entries, .. } = a {
                        for (k, _) in entries {
                            if !keys.iter().any(|ek| ek.sem_eq(k)) {
                                keys.push(k.clone());
                            }
                        }
                    }
                }
                let mut entries = Vec::new();
                for k in keys {
                    let vals: Vec<ModelVal> = arg_arrs.iter().map(|a| a.array_select(&k)).collect();
                    let out_v = eval_map_op(op, &vals);
                    if !out_v.sem_eq(&default) {
                        entries.push((k, out_v));
                    }
                }
                ModelVal::Array { sort: *sort, default: Box::new(default), entries }
            }
            Term::Tester { ctor, arg } => {
                let va = self.eval(arena, *arg);
                match va {
                    ModelVal::Datatype { ctor: c, .. } => ModelVal::Bool(c == *ctor),
                    _ => ModelVal::Bool(false),
                }
            }
            Term::App { func, args, sort } => {
                if arena.ctor_lookup.contains_key(func.as_str()) {
                    let eval_args = args.iter().map(|&a| self.eval(arena, a)).collect();
                    return ModelVal::Datatype { ctor: func.clone(), args: eval_args };
                }
                if let Some((dt_name, ctor_idx, field_idx)) =
                    arena.selector_lookup.get(func.as_str())
                    && args.len() == 1
                {
                    let scr = self.eval(arena, args[0]);
                    if let ModelVal::Datatype { ctor, args: fields } = scr
                        && arena.datatypes[dt_name].ctors[*ctor_idx].name == ctor
                        && let Some(fv) = fields.get(*field_idx)
                    {
                        return fv.clone();
                    }
                }
                let arg_vals: Vec<ModelVal> = args.iter().map(|&a| self.eval(arena, a)).collect();
                if let Some(table) = self.func_tables.get(func.as_str()) {
                    for (k, v) in table {
                        if k.len() == arg_vals.len()
                            && k.iter().zip(&arg_vals).all(|(x, y)| x.sem_eq(y))
                        {
                            return v.clone();
                        }
                    }
                }
                self.term_vals
                    .get(&term)
                    .cloned()
                    .unwrap_or_else(|| default_val_for_sort(arena, *sort))
            }
            _ => self
                .term_vals
                .get(&term)
                .cloned()
                .unwrap_or_else(|| default_val_for_sort(arena, arena.term_sort(term))),
        }
    }

    /// Verifies that every quantifier-free assertion evaluates to `true` in this model.
    /// Verifies that every quantifier-free assertion evaluates to `true` in this model.
    pub fn verify_assertions(&self, arena: &TermArena, assertions: &[TermId]) -> Result<(), String> {
        for (i, &a) in assertions.iter().enumerate() {
            if let Err(detail) = self.verify_conjunct(arena, a) {
                return Err(format!("assertion #{i}: {detail}"));
            }
        }
        Ok(())
    }

    /// Verifies all quantifier-free conjuncts; skips conjuncts containing quantifiers
    /// already verified by MBQI / Skolemization.
    pub fn verify_assertions_skip_quants(
        &self,
        arena: &TermArena,
        assertions: &[TermId],
    ) -> Result<(), String> {
        for (i, &a) in assertions.iter().enumerate() {
            if let Err(detail) = self.verify_conjunct_skip_quants(arena, a) {
                return Err(format!("assertion #{i}: {detail}"));
            }
        }
        Ok(())
    }

    fn verify_conjunct_skip_quants(&self, arena: &TermArena, term: TermId) -> Result<(), String> {
        if let Term::And(args) = arena.term(term) {
            for &sub in args {
                self.verify_conjunct_skip_quants(arena, sub)?;
            }
            return Ok(());
        }
        if contains_quantifier(arena, term) {
            return Ok(());
        }
        self.verify_conjunct(arena, term)
    }

    fn verify_conjunct(&self, arena: &TermArena, term: TermId) -> Result<(), String> {
        if let Term::And(args) = arena.term(term) {
            for &sub in args {
                self.verify_conjunct(arena, sub)?;
            }
            return Ok(());
        }
        let v = self.eval(arena, term);
        if v != ModelVal::Bool(true) {
            let detail = match arena.term(term) {
                Term::Eq(a, b) => format!(
                    "Eq({:?}, {:?}) evaluated to lhs={:?}, rhs={:?}",
                    arena.term(*a),
                    arena.term(*b),
                    self.eval(arena, *a),
                    self.eval(arena, *b)
                ),
                other => format!("{other:?} evaluated to {v:?}"),
            };
            return Err(format!("term {}: {detail}", term.0));
        }
        Ok(())
    }

    fn eval_bool(&self, arena: &TermArena, t: TermId) -> bool {
        matches!(self.eval(arena, t), ModelVal::Bool(true))
    }

    fn eval_int(&self, arena: &TermArena, t: TermId) -> BigInt {
        match self.eval(arena, t) {
            ModelVal::Int(n) => n,
            ModelVal::Real(r) => r.floor(),
            _ => BigInt::ZERO,
        }
    }

    fn eval_rat(&self, arena: &TermArena, t: TermId) -> BigRat {
        match self.eval(arena, t) {
            ModelVal::Real(r) => r,
            ModelVal::Int(n) => BigRat::from_bigint(n),
            _ => BigRat::ZERO,
        }
    }
}

fn contains_quantifier(arena: &TermArena, t: TermId) -> bool {
    let mut stack = vec![t];
    let mut seen = rustc_hash::FxHashSet::default();
    while let Some(cur) = stack.pop() {
        if !seen.insert(cur) {
            continue;
        }
        match arena.term(cur) {
            Term::Forall { .. } | Term::Exists { .. } | Term::Lambda { .. } => return true,
            Term::Not(a)
            | Term::Neg(a)
            | Term::Abs(a)
            | Term::ToReal(a)
            | Term::ToInt(a)
            | Term::IsInt(a)
            | Term::Tester { arg: a, .. }
            | Term::ConstArray { value: a, .. } => stack.push(*a),
            Term::Xor(a, b)
            | Term::Implies(a, b)
            | Term::Eq(a, b)
            | Term::Lt(a, b)
            | Term::Le(a, b)
            | Term::Gt(a, b)
            | Term::Ge(a, b)
            | Term::RealDiv(a, b)
            | Term::IntDiv(a, b)
            | Term::IntMod(a, b)
            | Term::Select(a, b) => {
                stack.push(*a);
                stack.push(*b);
            }
            Term::Ite(a, b, c) | Term::Store(a, b, c) => {
                stack.push(*a);
                stack.push(*b);
                stack.push(*c);
            }
            Term::And(args)
            | Term::Or(args)
            | Term::Distinct(args)
            | Term::Add(args)
            | Term::Sub(args)
            | Term::Mul(args)
            | Term::App { args, .. }
            | Term::MapArray { args, .. } => stack.extend(args),
            _ => {}
        }
    }
    false
}

fn eval_map_op(op: &str, args: &[ModelVal]) -> ModelVal {
    match op {
        "and" => ModelVal::Bool(args.iter().all(|a| matches!(a, ModelVal::Bool(true)))),
        "or" => ModelVal::Bool(args.iter().any(|a| matches!(a, ModelVal::Bool(true)))),
        "not" => ModelVal::Bool(!matches!(args.first(), Some(ModelVal::Bool(true)))),
        "=>" if args.len() == 2 => ModelVal::Bool(
            !matches!(args[0], ModelVal::Bool(true)) || matches!(args[1], ModelVal::Bool(true)),
        ),
        "xor" if args.len() == 2 => ModelVal::Bool(
            matches!(args[0], ModelVal::Bool(true)) ^ matches!(args[1], ModelVal::Bool(true)),
        ),
        "=" if args.len() == 2 => ModelVal::Bool(args[0].sem_eq(&args[1])),
        _ => ModelVal::Bool(false),
    }
}

struct ModelBuilder<'a> {
    arena: &'a TermArena,
    sat_model: &'a [bool],
    term_to_lit: &'a FxHashMap<TermId, Lit>,
    euf: &'a EufSolver,
    lia: &'a LiaSolver,
    lia_vals: Vec<BigRat>,
    arrays: &'a ArrayTheory,
    adt: &'a AdtTheory,
    class_vals: FxHashMap<NodeId, ModelVal>,
    uninterp_counters: FxHashMap<String, u32>,
    in_progress: FxHashMap<NodeId, bool>,
}

impl<'a> ModelBuilder<'a> {
    fn resolve_node(
        &mut self,
        node: NodeId,
        class_ctor: &FxHashMap<NodeId, usize>,
        class_const_arr: &FxHashMap<NodeId, TermId>,
    ) -> ModelVal {
        let root = self.euf.find(node);
        if let Some(v) = self.class_vals.get(&root) {
            return v.clone();
        }
        let rep_term = self.euf.term_of(root);
        let sort = self.arena.term_sort(rep_term);
        if matches!(self.arena.sort(sort), Sort::Array(_, _)) {
            return self.resolve_array_root(root, sort, class_ctor, class_const_arr);
        }
        if self.in_progress.get(&root).copied().unwrap_or(false) {
            return default_val_for_sort(self.arena, sort);
        }
        self.in_progress.insert(root, true);

        let val = match self.arena.sort(sort).clone() {
            Sort::Bool => {
                let mut found = None;
                for &m in self.euf.class_members(root) {
                    let t = self.euf.term_of(m);
                    if let Term::BoolConst(b) = *self.arena.term(t) {
                        found = Some(b);
                        break;
                    }
                    if let Some(&lit) = self.term_to_lit.get(&t) {
                        found = Some(eval_lit(self.sat_model, lit));
                        break;
                    }
                }
                ModelVal::Bool(found.unwrap_or(false))
            }
            Sort::Int => {
                let mut found = None;
                for &m in self.euf.class_members(root) {
                    let t = self.euf.term_of(m);
                    if let Term::IntConst(n) = self.arena.term(t) {
                        found = Some(n.clone());
                        break;
                    }
                    if let Some(av) = self.lia.var_of(t) {
                        let r = &self.lia_vals[av as usize];
                        found = Some(r.floor());
                        break;
                    }
                }
                ModelVal::Int(found.unwrap_or(BigInt::ZERO))
            }
            Sort::Real => {
                let mut found = None;
                for &m in self.euf.class_members(root) {
                    let t = self.euf.term_of(m);
                    if let Term::RealConst(r) = self.arena.term(t) {
                        found = Some(r.clone());
                        break;
                    }
                    if let Some(av) = self.lia.var_of(t) {
                        found = Some(self.lia_vals[av as usize].clone());
                        break;
                    }
                }
                ModelVal::Real(found.unwrap_or(BigRat::ZERO))
            }
            Sort::Uninterpreted(name) => {
                let idx = self.uninterp_counters.entry(name.clone()).or_insert(0);
                let atom = format!("{name}!val!{idx}");
                *idx += 1;
                ModelVal::Uninterpreted(atom)
            }
            Sort::Datatype(dt_name) => {
                if let Some(&ci) = class_ctor.get(&root) {
                    let c = &self.adt.ctors[ci];
                    let ctor_name = self.arena.datatypes[&c.dt_name].ctors[c.ctor_idx].name.clone();
                    let mut args = Vec::with_capacity(c.args.len());
                    for &(_, arg_node) in &c.args {
                        let av = self.resolve_node(arg_node, class_ctor, class_const_arr);
                        args.push(av);
                    }
                    ModelVal::Datatype { ctor: ctor_name, args }
                } else {
                    // Pick the constructor selected by an active True tester, if any.
                    let active_ctor = self
                        .adt
                        .testers
                        .iter()
                        .find(|t| {
                            self.euf.find(t.arg_node) == root
                                && eval_lit(self.sat_model, t.lit)
                        })
                        .map(|t| t.ctor_idx);
                    if let Some(def) = self.arena.datatypes.get(&dt_name) {
                        let ci = active_ctor.unwrap_or(0);
                        let ctor = &def.ctors[ci];
                        let mut args = Vec::with_capacity(ctor.fields.len());
                        for (fi, (_, fsort)) in ctor.fields.iter().enumerate() {
                            // Check if a selector `sel_fi(x)` for this class exists in EUF.
                            let sel_val = self
                                .adt
                                .selectors
                                .iter()
                                .find(|s| {
                                    self.euf.find(s.arg_node) == root
                                        && s.dt_name == dt_name
                                        && s.ctor_idx == ci
                                        && s.field_idx == fi
                                })
                                .map(|s| self.resolve_node(s.node, class_ctor, class_const_arr))
                                .unwrap_or_else(|| default_val_for_sort(self.arena, *fsort));
                            args.push(sel_val);
                        }
                        ModelVal::Datatype { ctor: ctor.name.clone(), args }
                    } else {
                        default_val_for_sort(self.arena, sort)
                    }
                }
            }
            Sort::Array(_, _) => {
                self.resolve_array_root(root, sort, class_ctor, class_const_arr)
            }
            _ => default_val_for_sort(self.arena, sort),
        };

        self.in_progress.insert(root, false);
        self.class_vals.insert(root, val.clone());
        val
    }

    fn resolve_array_root(
        &mut self,
        root: NodeId,
        sort: SortId,
        class_ctor: &FxHashMap<NodeId, usize>,
        class_const_arr: &FxHashMap<NodeId, TermId>,
    ) -> ModelVal {
        if let Some(v) = self.class_vals.get(&root) {
            return v.clone();
        }
        if self.in_progress.get(&root).copied().unwrap_or(false) {
            return default_val_for_sort(self.arena, sort);
        }
        self.in_progress.insert(root, true);

        let val_sort = match *self.arena.sort(sort) {
            Sort::Array(_, v) => v,
            _ => self.arena.int_sort,
        };

        // 1. Determine base array value: prefer `ConstArray`, else `Store` chain, else `MapArray`,
        //    else default constant array for `val_sort`.
        let (default, mut entries) = if let Some(&val_term) = class_const_arr.get(&root) {
            let def = if let Some(vn) = self.euf.node_of(val_term) {
                self.resolve_node(vn, class_ctor, class_const_arr)
            } else {
                default_val_for_sort(self.arena, val_sort)
            };
            (def, Vec::new())
        } else if let Some(st) = self
            .arrays
            .stores
            .iter()
            .find(|st| self.euf.find(st.node) == root && self.euf.find(st.base_node) != root)
            .cloned()
        {
            let base_root = self.euf.find(st.base_node);
            let base_val = self.resolve_array_root(base_root, sort, class_ctor, class_const_arr);
            let k = self.resolve_node(st.idx_node, class_ctor, class_const_arr);
            let v = self.resolve_node(st.val_node, class_ctor, class_const_arr);
            if let ModelVal::Array { default, mut entries, .. } = base_val {
                entries.retain(|(ek, _)| !ek.sem_eq(&k));
                if !v.sem_eq(&default) {
                    entries.push((k, v));
                }
                (*default, entries)
            } else {
                (default_val_for_sort(self.arena, val_sort), vec![(k, v)])
            }
        } else if let Some(ma) =
            self.arrays.maps.iter().find(|ma| self.euf.find(ma.node) == root).cloned()
        {
            let mut arg_arrs = Vec::with_capacity(ma.args.len());
            for &a in &ma.args {
                let a_sort = self.arena.term_sort(a);
                let av = if let Some(an) = self.euf.node_of(a) {
                    self.resolve_array_root(self.euf.find(an), a_sort, class_ctor, class_const_arr)
                } else {
                    default_val_for_sort(self.arena, a_sort)
                };
                arg_arrs.push(av);
            }
            let defaults: Vec<ModelVal> = arg_arrs
                .iter()
                .map(|a| match a {
                    ModelVal::Array { default, .. } => (**default).clone(),
                    other => other.clone(),
                })
                .collect();
            let def = eval_map_op(&ma.op, &defaults);
            let mut keys: Vec<ModelVal> = Vec::new();
            for a in &arg_arrs {
                if let ModelVal::Array { entries, .. } = a {
                    for (k, _) in entries {
                        if !keys.iter().any(|ek| ek.sem_eq(k)) {
                            keys.push(k.clone());
                        }
                    }
                }
            }
            let mut ents = Vec::new();
            for k in keys {
                let vals: Vec<ModelVal> = arg_arrs.iter().map(|a| a.array_select(&k)).collect();
                let out_v = eval_map_op(&ma.op, &vals);
                if !out_v.sem_eq(&def) {
                    ents.push((k, out_v));
                }
            }
            (def, ents)
        } else {
            (default_val_for_sort(self.arena, val_sort), Vec::new())
        };

        // 2. Overlay all explicit `select` reads observed on this array class.
        for sel in &self.arrays.selects {
            if self.euf.find(sel.arr_node) == root {
                let k = self.resolve_node(sel.idx_node, class_ctor, class_const_arr);
                let v = self.resolve_node(sel.node, class_ctor, class_const_arr);
                entries.retain(|(ek, _)| !ek.sem_eq(&k));
                if !v.sem_eq(&default) {
                    entries.push((k, v));
                }
            }
        }
        // 3. Overlay any remaining `store` writes on this array class.
        for st in &self.arrays.stores {
            if self.euf.find(st.node) == root {
                let k = self.resolve_node(st.idx_node, class_ctor, class_const_arr);
                let v = self.resolve_node(st.val_node, class_ctor, class_const_arr);
                entries.retain(|(ek, _)| !ek.sem_eq(&k));
                if !v.sem_eq(&default) {
                    entries.push((k, v));
                }
            }
        }

        let val = ModelVal::Array { sort, default: Box::new(default), entries };
        self.in_progress.insert(root, false);
        self.class_vals.insert(root, val.clone());
        val
    }
}

#[inline]
fn eval_lit(sat_model: &[bool], lit: Lit) -> bool {
    let v = sat_model.get(lit.var() as usize).copied().unwrap_or(false);
    if lit.is_neg() { !v } else { v }
}

/// Synthesizes a well-typed canonical default value for `sort` (avoiding infinite recursion on
/// recursive datatypes by picking a 0-ary / non-self-referential constructor first).
pub fn default_val_for_sort(arena: &TermArena, sort: SortId) -> ModelVal {
    default_val_rec(arena, sort, 0)
}

fn default_val_rec(arena: &TermArena, sort: SortId, depth: u32) -> ModelVal {
    match arena.sort(sort).clone() {
        Sort::Bool => ModelVal::Bool(false),
        Sort::Int => ModelVal::Int(BigInt::ZERO),
        Sort::Real => ModelVal::Real(BigRat::ZERO),
        Sort::Uninterpreted(name) => ModelVal::Uninterpreted(format!("{name}!val!0")),
        Sort::Array(_, v) => {
            let dv = default_val_rec(arena, v, depth + 1);
            ModelVal::Array { sort, default: Box::new(dv), entries: Vec::new() }
        }
        Sort::Datatype(dt_name) => {
            if let Some(def) = arena.datatypes.get(&dt_name) {
                // Prefer a constructor with no recursive self-fields (base case).
                let chosen = def
                    .ctors
                    .iter()
                    .find(|c| c.fields.is_empty())
                    .or_else(|| {
                        def.ctors
                            .iter()
                            .find(|c| c.fields.iter().all(|(_, fs)| *fs != sort))
                    })
                    .unwrap_or(&def.ctors[0]);
                let args = if depth > 16 {
                    Vec::new()
                } else {
                    chosen
                        .fields
                        .iter()
                        .map(|(_, fs)| default_val_rec(arena, *fs, depth + 1))
                        .collect()
                };
                ModelVal::Datatype { ctor: chosen.name.clone(), args }
            } else {
                ModelVal::Uninterpreted(format!("{dt_name}!val!0"))
            }
        }
        _ => ModelVal::Int(BigInt::ZERO),
    }
}

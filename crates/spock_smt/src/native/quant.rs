//! Quantifier reasoning for the native CDCL(T) solver:
//! 1. Capture-avoiding term substitution
//! 2. Exact finite-domain & bounded-integer-range expansion (complete elimination)
//! 3. Polarity-aware Skolemization (`+exists`, `-forall`)
//! 4. E-matching with `:pattern` triggers and synthesized triggers modulo EUF
//! 5. Lambda beta-reduction (`select((lambda ((x S)) body), k) = body[x := k]`)
//! 6. Model-Based Quantifier Instantiation (MBQI) to certify SAT models or find refuting witnesses

use rustc_hash::{FxHashMap, FxHashSet};

use crate::cdcl::Lit;
use crate::native::ast::{Sort, SortId, Term, TermArena, TermId};
use crate::native::euf::{EufSolver, NodeId};
use crate::native::model::{Model, ModelVal};
use crate::native::rational::{BigInt, BigRat};

/// Maximum domain size for eager exact finite-domain expansion of a quantifier.
const MAX_FINITE_EXPANSION: usize = 64;
/// Maximum instantiations per universal quantifier per solve to prevent runaway E-matching.
const MAX_INSTS_PER_QUANT: usize = 256;

/// Capture-avoiding substitution of named variables `subst` into `term`.
pub fn substitute(
    arena: &mut TermArena,
    term: TermId,
    subst: &FxHashMap<String, TermId>,
) -> TermId {
    if subst.is_empty() {
        return term;
    }
    let mut memo = FxHashMap::default();
    subst_rec(arena, term, subst, &mut memo)
}

fn subst_rec(
    arena: &mut TermArena,
    term: TermId,
    subst: &FxHashMap<String, TermId>,
    memo: &mut FxHashMap<TermId, TermId>,
) -> TermId {
    if let Some(&res) = memo.get(&term) {
        return res;
    }
    let sort = arena.term_sort(term);
    let out = match arena.term(term).clone() {
        Term::BoolConst(_)
        | Term::IntConst(_)
        | Term::RealConst(_)
        | Term::BvConst { .. }
        | Term::StrConst(_) => term,
        Term::Var { name, .. } => subst.get(&name).copied().unwrap_or(term),
        Term::Not(a) => {
            let sa = subst_rec(arena, a, subst, memo);
            arena.mk_not(sa)
        }
        Term::And(args) => {
            let sargs = args.into_iter().map(|a| subst_rec(arena, a, subst, memo)).collect();
            arena.mk_and(sargs)
        }
        Term::Or(args) => {
            let sargs = args.into_iter().map(|a| subst_rec(arena, a, subst, memo)).collect();
            arena.mk_or(sargs)
        }
        Term::Xor(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::Xor(sa, sb), sort)
        }
        Term::Implies(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.mk_implies(sa, sb)
        }
        Term::Eq(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.mk_eq(sa, sb)
        }
        Term::Distinct(args) => {
            let sargs = args.into_iter().map(|a| subst_rec(arena, a, subst, memo)).collect();
            arena.intern_term(Term::Distinct(sargs), sort)
        }
        Term::Ite(c, t, f) => {
            let sc = subst_rec(arena, c, subst, memo);
            let st = subst_rec(arena, t, subst, memo);
            let sf = subst_rec(arena, f, subst, memo);
            arena.mk_ite(sc, st, sf)
        }
        Term::Neg(a) => {
            let sa = subst_rec(arena, a, subst, memo);
            arena.intern_term(Term::Neg(sa), sort)
        }
        Term::Add(args) => {
            let sargs = args.into_iter().map(|a| subst_rec(arena, a, subst, memo)).collect();
            arena.intern_term(Term::Add(sargs), sort)
        }
        Term::Sub(args) => {
            let sargs = args.into_iter().map(|a| subst_rec(arena, a, subst, memo)).collect();
            arena.intern_term(Term::Sub(sargs), sort)
        }
        Term::Mul(args) => {
            let sargs = args.into_iter().map(|a| subst_rec(arena, a, subst, memo)).collect();
            arena.intern_term(Term::Mul(sargs), sort)
        }
        Term::RealDiv(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::RealDiv(sa, sb), sort)
        }
        Term::IntDiv(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::IntDiv(sa, sb), sort)
        }
        Term::IntMod(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::IntMod(sa, sb), sort)
        }
        Term::Abs(a) => {
            let sa = subst_rec(arena, a, subst, memo);
            arena.intern_term(Term::Abs(sa), sort)
        }
        Term::Lt(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::Lt(sa, sb), sort)
        }
        Term::Le(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::Le(sa, sb), sort)
        }
        Term::Gt(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::Gt(sa, sb), sort)
        }
        Term::Ge(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::Ge(sa, sb), sort)
        }
        Term::ToReal(a) => {
            let sa = subst_rec(arena, a, subst, memo);
            arena.intern_term(Term::ToReal(sa), sort)
        }
        Term::ToInt(a) => {
            let sa = subst_rec(arena, a, subst, memo);
            arena.intern_term(Term::ToInt(sa), sort)
        }
        Term::IsInt(a) => {
            let sa = subst_rec(arena, a, subst, memo);
            arena.intern_term(Term::IsInt(sa), sort)
        }
        Term::Select(a, i) => {
            let sa = subst_rec(arena, a, subst, memo);
            let si = subst_rec(arena, i, subst, memo);
            arena.mk_select(sa, si)
        }
        Term::Store(a, i, v) => {
            let sa = subst_rec(arena, a, subst, memo);
            let si = subst_rec(arena, i, subst, memo);
            let sv = subst_rec(arena, v, subst, memo);
            arena.mk_store(sa, si, sv)
        }
        Term::ConstArray { sort: asort, value } => {
            let sv = subst_rec(arena, value, subst, memo);
            arena.intern_term(Term::ConstArray { sort: asort, value: sv }, sort)
        }
        Term::MapArray { op, args, sort: msort } => {
            let sargs = args.into_iter().map(|a| subst_rec(arena, a, subst, memo)).collect();
            arena.intern_term(Term::MapArray { op, args: sargs, sort: msort }, sort)
        }
        Term::SeqEmpty(_) => term,
        Term::SeqUnit(e, ssort) => {
            let se = subst_rec(arena, e, subst, memo);
            arena.mk_seq_unit(se, ssort)
        }
        Term::SeqConcat(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.mk_seq_concat(sa, sb)
        }
        Term::SeqLen(s) => {
            let ss = subst_rec(arena, s, subst, memo);
            arena.mk_seq_len(ss)
        }
        Term::SeqNth(s, i) => {
            let ss = subst_rec(arena, s, subst, memo);
            let si = subst_rec(arena, i, subst, memo);
            arena.mk_seq_nth(ss, si)
        }
        Term::SeqExtract(s, o, l) => {
            let ss = subst_rec(arena, s, subst, memo);
            let so = subst_rec(arena, o, subst, memo);
            let sl = subst_rec(arena, l, subst, memo);
            arena.mk_seq_extract(ss, so, sl)
        }
        Term::BvUnary { op, arg, width } => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::BvUnary { op, arg: sa, width }, sort)
        }
        Term::BvBinary { op, lhs, rhs, width } => {
            let sl = subst_rec(arena, lhs, subst, memo);
            let sr = subst_rec(arena, rhs, subst, memo);
            arena.intern_term(Term::BvBinary { op, lhs: sl, rhs: sr, width }, sort)
        }
        Term::BvCmp { op, lhs, rhs } => {
            let sl = subst_rec(arena, lhs, subst, memo);
            let sr = subst_rec(arena, rhs, subst, memo);
            arena.intern_term(Term::BvCmp { op, lhs: sl, rhs: sr }, sort)
        }
        Term::BvToNat(arg) => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::BvToNat(sa), sort)
        }
        Term::IntToBv { arg, width } => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::IntToBv { arg: sa, width }, sort)
        }
        Term::RoundingModeConst(_) | Term::FpConst { .. } => term,
        Term::FpFromParts { sign, exp, sig, eb, sb } => {
            let ss = subst_rec(arena, sign, subst, memo);
            let se = subst_rec(arena, exp, subst, memo);
            let sf = subst_rec(arena, sig, subst, memo);
            arena.intern_term(Term::FpFromParts { sign: ss, exp: se, sig: sf, eb, sb }, sort)
        }
        Term::FpPred { op, arg } => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::FpPred { op, arg: sa }, sort)
        }
        Term::FpCmp { op, lhs, rhs } => {
            let sl = subst_rec(arena, lhs, subst, memo);
            let sr = subst_rec(arena, rhs, subst, memo);
            arena.intern_term(Term::FpCmp { op, lhs: sl, rhs: sr }, sort)
        }
        Term::FpUnary { op, arg, eb, sb } => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::FpUnary { op, arg: sa, eb, sb }, sort)
        }
        Term::FpBinary { op, lhs, rhs, eb, sb } => {
            let sl = subst_rec(arena, lhs, subst, memo);
            let sr = subst_rec(arena, rhs, subst, memo);
            arena.intern_term(Term::FpBinary { op, lhs: sl, rhs: sr, eb, sb }, sort)
        }
        Term::FpFromReal { rm, arg, eb, sb } => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::FpFromReal { rm, arg: sa, eb, sb }, sort)
        }
        Term::FpFromBv { arg, eb, sb, signed, unsigned } => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::FpFromBv { arg: sa, eb, sb, signed, unsigned }, sort)
        }
        Term::FpToBv { rm, arg, width, signed } => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::FpToBv { rm, arg: sa, width, signed }, sort)
        }
        Term::FpToReal(arg) => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::FpToReal(sa), sort)
        }
        Term::StrFromCode(c) => {
            let sc = subst_rec(arena, c, subst, memo);
            arena.intern_term(Term::StrFromCode(sc), sort)
        }
        Term::StrToCode(s) => {
            let ss = subst_rec(arena, s, subst, memo);
            arena.intern_term(Term::StrToCode(ss), sort)
        }
        Term::StrPrefixOf(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::StrPrefixOf(sa, sb), sort)
        }
        Term::StrSuffixOf(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::StrSuffixOf(sa, sb), sort)
        }
        Term::StrContains(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::StrContains(sa, sb), sort)
        }
        Term::StrLt(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::StrLt(sa, sb), sort)
        }
        Term::StrLe(a, b) => {
            let sa = subst_rec(arena, a, subst, memo);
            let sb = subst_rec(arena, b, subst, memo);
            arena.intern_term(Term::StrLe(sa, sb), sort)
        }
        Term::StrInCharRanges { str_term, ranges } => {
            let ss = subst_rec(arena, str_term, subst, memo);
            arena.intern_term(Term::StrInCharRanges { str_term: ss, ranges }, sort)
        }
        Term::App { func, args, sort: asort } => {
            let sargs = args.into_iter().map(|a| subst_rec(arena, a, subst, memo)).collect();
            arena.intern_term(Term::App { func, args: sargs, sort: asort }, sort)
        }
        Term::Tester { ctor, arg } => {
            let sa = subst_rec(arena, arg, subst, memo);
            arena.intern_term(Term::Tester { ctor, arg: sa }, sort)
        }
        Term::Forall { vars, body, patterns } => {
            let mut inner = subst.clone();
            for (v, _) in &vars {
                inner.remove(v);
            }
            if inner.is_empty() {
                term
            } else {
                let mut imemo = FxHashMap::default();
                let sb = subst_rec(arena, body, &inner, &mut imemo);
                let sp = patterns
                    .into_iter()
                    .map(|g| g.into_iter().map(|p| subst_rec(arena, p, &inner, &mut imemo)).collect())
                    .collect();
                arena.intern_term(Term::Forall { vars, body: sb, patterns: sp }, sort)
            }
        }
        Term::Exists { vars, body, patterns } => {
            let mut inner = subst.clone();
            for (v, _) in &vars {
                inner.remove(v);
            }
            if inner.is_empty() {
                term
            } else {
                let mut imemo = FxHashMap::default();
                let sb = subst_rec(arena, body, &inner, &mut imemo);
                let sp = patterns
                    .into_iter()
                    .map(|g| g.into_iter().map(|p| subst_rec(arena, p, &inner, &mut imemo)).collect())
                    .collect();
                arena.intern_term(Term::Exists { vars, body: sb, patterns: sp }, sort)
            }
        }
        Term::Lambda { vars, body, sort: lsort } => {
            let mut inner = subst.clone();
            for (v, _) in &vars {
                inner.remove(v);
            }
            if inner.is_empty() {
                term
            } else {
                let mut imemo = FxHashMap::default();
                let sb = subst_rec(arena, body, &inner, &mut imemo);
                arena.intern_term(Term::Lambda { vars, body: sb, sort: lsort }, sort)
            }
        }
    };
    memo.insert(term, out);
    out
}

/// Enumerates all ground inhabitants of `sort` if it is a small finite sort (`Bool` or finite
/// non-recursive ADT with total cardinality `<= limit`).
pub fn enumerate_finite_sort(
    arena: &mut TermArena,
    sort: SortId,
    limit: usize,
) -> Option<Vec<TermId>> {
    enumerate_rec(arena, sort, limit, &mut FxHashSet::default())
}

fn enumerate_rec(
    arena: &mut TermArena,
    sort: SortId,
    limit: usize,
    visiting: &mut FxHashSet<SortId>,
) -> Option<Vec<TermId>> {
    match arena.sort(sort).clone() {
        Sort::Bool => Some(vec![arena.false_term, arena.true_term]),
        Sort::Datatype(dt_name) => {
            if !visiting.insert(sort) {
                return None; // recursive datatype is infinite
            }
            let def = arena.datatypes.get(&dt_name)?.clone();
            let mut result = Vec::new();
            for ctor in &def.ctors {
                if ctor.fields.is_empty() {
                    let t = arena.intern_term(
                        Term::App { func: ctor.name.clone(), args: Vec::new(), sort },
                        sort,
                    );
                    result.push(t);
                    if result.len() > limit {
                        visiting.remove(&sort);
                        return None;
                    }
                } else {
                    let mut field_domains = Vec::with_capacity(ctor.fields.len());
                    let mut prod = 1usize;
                    for (_, fs) in &ctor.fields {
                        let dom = enumerate_rec(arena, *fs, limit, visiting)?;
                        prod = prod.saturating_mul(dom.len());
                        if prod > limit || result.len().saturating_add(prod) > limit {
                            visiting.remove(&sort);
                            return None;
                        }
                        field_domains.push(dom);
                    }
                    let mut combos = vec![Vec::new()];
                    for dom in field_domains {
                        let mut next = Vec::with_capacity(combos.len() * dom.len());
                        for prefix in &combos {
                            for &d in &dom {
                                let mut row = prefix.clone();
                                row.push(d);
                                next.push(row);
                            }
                        }
                        combos = next;
                    }
                    for args in combos {
                        let t = arena.intern_term(
                            Term::App { func: ctor.name.clone(), args, sort },
                            sort,
                        );
                        result.push(t);
                    }
                }
            }
            visiting.remove(&sort);
            Some(result)
        }
        _ => None,
    }
}

/// Attempts to expand `(forall vars body)` or `(exists vars body)` completely into a ground
/// conjunction/disjunction when every bound variable either has a small finite sort OR has an
/// explicit bounded integer interval guard (`lo <= x <= hi`) in the body.
pub fn try_expand_finite_quantifier(
    arena: &mut TermArena,
    is_forall: bool,
    vars: &[(String, SortId)],
    body: TermId,
) -> Option<TermId> {
    let mut domains: Vec<Vec<TermId>> = Vec::with_capacity(vars.len());
    let mut total = 1usize;

    for (vname, vsort) in vars {
        let dom = if let Some(fin) = enumerate_finite_sort(arena, *vsort, MAX_FINITE_EXPANSION) {
            fin
        } else if *vsort == arena.int_sort {
            // Check for bounded integer interval guard in `(=> guard rest)` (for forall)
            // or `(and guard rest)` (for exists).
            let (lo, hi) = extract_int_range_bounds(arena, vname, body, is_forall)?;
            let count_big = hi.sub_ref(&lo).add_ref(&BigInt::ONE);
            let count = count_big.to_i64()?;
            if count < 0 || count as usize > MAX_FINITE_EXPANSION {
                return None;
            }
            let mut vals = Vec::with_capacity(count as usize);
            let mut cur = lo;
            while cur <= hi {
                vals.push(arena.mk_int(cur.clone()));
                cur = cur.add_ref(&BigInt::ONE);
            }
            vals
        } else {
            return None;
        };
        total = total.saturating_mul(dom.len());
        if total > MAX_FINITE_EXPANSION {
            return None;
        }
        domains.push(dom);
    }

    let mut instances = Vec::with_capacity(total);
    let mut combos: Vec<Vec<TermId>> = vec![Vec::new()];
    for dom in domains {
        let mut next = Vec::with_capacity(combos.len() * dom.len());
        for prefix in &combos {
            for &val in &dom {
                let mut row = prefix.clone();
                row.push(val);
                next.push(row);
            }
        }
        combos = next;
    }

    for combo in combos {
        let mut subst = FxHashMap::default();
        for ((vname, _), val) in vars.iter().zip(combo) {
            subst.insert(vname.clone(), val);
        }
        instances.push(substitute(arena, body, &subst));
    }

    Some(if is_forall { arena.mk_and(instances) } else { arena.mk_or(instances) })
}

/// Extracts tight constant integer bounds `(lo, hi)` (`lo <= v <= hi`) from a guarded body:
/// - For `forall`: `(=> (and (<= lo v) (<= v hi) ...) rest)`
/// - For `exists`: `(and (<= lo v) (<= v hi) ...)`
pub(crate) fn extract_int_range_bounds(
    arena: &TermArena,
    var_name: &str,
    body: TermId,
    is_forall: bool,
) -> Option<(BigInt, BigInt)> {
    let mut guards = Vec::new();
    if is_forall {
        let mut cur = body;
        while let Term::Implies(lhs, rhs) = *arena.term(cur) {
            collect_conjuncts(arena, lhs, &mut guards);
            cur = rhs;
        }
    } else {
        collect_conjuncts(arena, body, &mut guards);
    }

    let mut lo: Option<BigInt> = None;
    let mut hi: Option<BigInt> = None;
    for g in guards {
        match arena.term(g) {
            Term::Le(a, b) => {
                if is_named_var(arena, *a, var_name)
                    && let Term::IntConst(c) = arena.term(*b)
                {
                    hi = Some(match hi {
                        Some(prev) => prev.min(c.clone()),
                        None => c.clone(),
                    });
                } else if is_named_var(arena, *b, var_name)
                    && let Term::IntConst(c) = arena.term(*a)
                {
                    lo = Some(match lo {
                        Some(prev) => prev.max(c.clone()),
                        None => c.clone(),
                    });
                }
            }
            Term::Lt(a, b) => {
                if is_named_var(arena, *a, var_name)
                    && let Term::IntConst(c) = arena.term(*b)
                {
                    let c_m1 = c.sub_ref(&BigInt::ONE);
                    hi = Some(match hi {
                        Some(prev) => prev.min(c_m1),
                        None => c_m1,
                    });
                } else if is_named_var(arena, *b, var_name)
                    && let Term::IntConst(c) = arena.term(*a)
                {
                    let c_p1 = c.add_ref(&BigInt::ONE);
                    lo = Some(match lo {
                        Some(prev) => prev.max(c_p1),
                        None => c_p1,
                    });
                }
            }
            Term::Ge(a, b) => {
                if is_named_var(arena, *a, var_name)
                    && let Term::IntConst(c) = arena.term(*b)
                {
                    lo = Some(match lo {
                        Some(prev) => prev.max(c.clone()),
                        None => c.clone(),
                    });
                } else if is_named_var(arena, *b, var_name)
                    && let Term::IntConst(c) = arena.term(*a)
                {
                    hi = Some(match hi {
                        Some(prev) => prev.min(c.clone()),
                        None => c.clone(),
                    });
                }
            }
            Term::Gt(a, b) => {
                if is_named_var(arena, *a, var_name)
                    && let Term::IntConst(c) = arena.term(*b)
                {
                    let c_p1 = c.add_ref(&BigInt::ONE);
                    lo = Some(match lo {
                        Some(prev) => prev.max(c_p1),
                        None => c_p1,
                    });
                } else if is_named_var(arena, *b, var_name)
                    && let Term::IntConst(c) = arena.term(*a)
                {
                    let c_m1 = c.sub_ref(&BigInt::ONE);
                    hi = Some(match hi {
                        Some(prev) => prev.min(c_m1),
                        None => c_m1,
                    });
                }
            }
            _ => {}
        }
    }
    Some((lo?, hi?))
}

fn collect_conjuncts(arena: &TermArena, t: TermId, out: &mut Vec<TermId>) {
    if let Term::And(args) = arena.term(t) {
        for &a in args {
            collect_conjuncts(arena, a, out);
        }
    } else {
        out.push(t);
    }
}

fn is_named_var(arena: &TermArena, t: TermId, name: &str) -> bool {
    matches!(arena.term(t), Term::Var { name: n, .. } if n == name)
}

/// A tracked unbounded universal quantifier `(forall vars body)` bound to SAT literal `active_lit`
/// (meaning when `active_lit` is `True`, `forall vars body` holds; for `(exists vars body)` with
/// literal `e_lit`, we store `active_lit = e_lit.not()` and `body = not(orig_body)`!).
#[derive(Debug, Clone)]
pub struct UniversalQuant {
    pub active_lit: Lit,
    /// Formula term that implies `forall vars. body` (the `Forall` term itself, or `not(Exists)`).
    pub guard_term: TermId,
    pub vars: Vec<(String, SortId)>,
    pub body: TermId,
    pub triggers: Vec<Vec<TermId>>,
    /// Already-instantiated ground argument tuples (normalized by EUF root or TermId).
    pub seen_insts: FxHashSet<Vec<TermId>>,
}

/// A tracked lambda array term `term = (lambda ((var K)) body)`.
#[derive(Debug, Clone)]
pub struct LambdaTerm {
    pub term: TermId,
    pub node: NodeId,
    pub var_name: String,
    pub body: TermId,
}

/// Quantifier & lambda manager integrated with CDCL(T).
#[derive(Debug, Default)]
pub struct QuantTheory {
    pub universals: Vec<UniversalQuant>,
    pub lambdas: Vec<LambdaTerm>,
    seen_lambdas: FxHashSet<TermId>,
    lambda_beta_done: FxHashSet<(TermId, TermId)>,
    skolem_counter: u32,
}

impl QuantTheory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn fresh_skolem(&mut self, arena: &mut TermArena, prefix: &str, sort: SortId) -> TermId {
        let id = self.skolem_counter;
        self.skolem_counter += 1;
        arena.mk_var(format!("__sk_{prefix}_{id}"), sort)
    }

    pub fn register_lambda(
        &mut self,
        term: TermId,
        node: NodeId,
        var_name: String,
        body: TermId,
    ) {
        if self.seen_lambdas.insert(term) {
            self.lambdas.push(LambdaTerm { term, node, var_name, body });
        }
    }

    pub fn register_universal(
        &mut self,
        arena: &TermArena,
        active_lit: Lit,
        guard_term: TermId,
        vars: Vec<(String, SortId)>,
        body: TermId,
        explicit_patterns: Vec<Vec<TermId>>,
    ) {
        let triggers = if !explicit_patterns.is_empty() {
            explicit_patterns
        } else {
            synthesize_triggers(arena, &vars, body)
        };
        self.universals.push(UniversalQuant {
            active_lit,
            guard_term,
            vars,
            body,
            triggers,
            seen_insts: FxHashSet::default(),
        });
    }

    /// Beta-reduces `select(arr, k)` whenever `arr` is EUF-equal to `(lambda ((x K)) body)`.
    /// Returns `(premises, sel_term, beta_reduced_rhs)`.
    pub fn check_lambdas(
        &mut self,
        arena: &mut TermArena,
        euf: &EufSolver,
        selects: &[crate::native::arrays::SelectTerm],
    ) -> Vec<(Vec<Lit>, TermId, TermId)> {
        let mut out = Vec::new();
        for lam in &self.lambdas {
            let lam_root = euf.find(lam.node);
            for sel in selects {
                if euf.find(sel.arr_node) == lam_root
                    && self.lambda_beta_done.insert((lam.term, sel.idx_term))
                {
                    let mut subst = FxHashMap::default();
                    subst.insert(lam.var_name.clone(), sel.idx_term);
                    let rhs = substitute(arena, lam.body, &subst);
                    let premises = euf.explain_as_conflict_lits(sel.arr_node, lam.node);
                    out.push((premises, sel.term, rhs));
                }
            }
        }
        out
    }

    /// Runs one round of E-matching + sort-directed ground instantiation for all currently active
    /// universal quantifiers (`sat_val(q.active_lit) == Some(true)`).
    /// Returns `(active_lit, instantiated_body)` pairs to inject as `[!active_lit, inst_body]`.
    pub fn ematch_round(
        &mut self,
        arena: &mut TermArena,
        euf: &EufSolver,
        sat_val: impl Fn(Lit) -> Option<bool>,
    ) -> Vec<(Lit, TermId)> {
        if self.universals.is_empty() {
            return Vec::new();
        }

        // Index all ground terms currently registered in EUF by sort and by head operator.
        let mut ground_by_sort: FxHashMap<SortId, Vec<TermId>> = FxHashMap::default();
        let mut ground_selects: Vec<TermId> = Vec::new();
        let mut ground_stores: Vec<TermId> = Vec::new();
        let mut ground_seq_nths: Vec<TermId> = Vec::new();
        let mut ground_apps: FxHashMap<String, Vec<TermId>> = FxHashMap::default();
        let mut ground_testers: FxHashMap<String, Vec<TermId>> = FxHashMap::default();

        for tid_raw in 0..arena.num_terms() {
            let tid = TermId(tid_raw as u32);
            if euf.node_of(tid).is_none() {
                continue;
            }
            let s = arena.term_sort(tid);
            // Keep one representative per EUF equivalence class to avoid duplicate matches.
            let list = ground_by_sort.entry(s).or_default();
            let node = euf.node_of(tid).unwrap();
            if !list.iter().any(|&prev| euf.node_of(prev).is_some_and(|pn| euf.are_equal(pn, node)))
            {
                list.push(tid);
            }
            match arena.term(tid) {
                Term::Select(_, _) => ground_selects.push(tid),
                Term::Store(_, _, _) => ground_stores.push(tid),
                Term::SeqNth(_, _) => ground_seq_nths.push(tid),
                Term::App { func, .. } => {
                    ground_apps.entry(func.clone()).or_default().push(tid);
                }
                Term::Tester { ctor, .. } => {
                    ground_testers.entry(ctor.clone()).or_default().push(tid);
                }
                _ => {}
            }
        }

        let mut out = Vec::new();
        for q in &mut self.universals {
            if sat_val(q.active_lit) != Some(true) {
                continue;
            }
            if q.seen_insts.len() >= MAX_INSTS_PER_QUANT {
                continue;
            }
            let var_names: FxHashSet<&str> = q.vars.iter().map(|(n, _)| n.as_str()).collect();
            let mut pat_ground_cache: FxHashMap<TermId, bool> = FxHashMap::default();
            let mut candidate_substs: Vec<FxHashMap<String, TermId>> = Vec::new();
            let mut ematch_steps: usize = 0;

            // 1. Trigger-based E-matching modulo EUF.
            for pat_group in &q.triggers {
                let mut partial: Vec<FxHashMap<String, TermId>> = vec![FxHashMap::default()];
                for &pat in pat_group {
                    let cands = candidate_ground_terms_for_pattern(
                        arena,
                        pat,
                        &ground_selects,
                        &ground_stores,
                        &ground_seq_nths,
                        &ground_apps,
                        &ground_testers,
                        &ground_by_sort,
                    );
                    let mut next = Vec::new();
                    let mut seen_cand_sigs: FxHashSet<(Option<NodeId>, Option<NodeId>, Option<NodeId>)> =
                        FxHashSet::default();
                    let mut uniq_cands: Vec<TermId> = Vec::with_capacity(cands.len());
                    for &g in &cands {
                        let sig = match arena.term(g) {
                            Term::Select(a, i) | Term::SeqNth(a, i) => (
                                euf.node_of(*a).map(|n| euf.find(n)),
                                euf.node_of(*i).map(|n| euf.find(n)),
                                None,
                            ),
                            Term::Store(a, i, v) => (
                                euf.node_of(*a).map(|n| euf.find(n)),
                                euf.node_of(*i).map(|n| euf.find(n)),
                                euf.node_of(*v).map(|n| euf.find(n)),
                            ),
                            Term::Tester { arg, .. } => (
                                euf.node_of(*arg).map(|n| euf.find(n)),
                                None,
                                None,
                            ),
                            Term::App { args, .. } if args.len() <= 3 => (
                                args.first().and_then(|t| euf.node_of(*t)).map(|n| euf.find(n)),
                                args.get(1).and_then(|t| euf.node_of(*t)).map(|n| euf.find(n)),
                                args.get(2).and_then(|t| euf.node_of(*t)).map(|n| euf.find(n)),
                            ),
                            _ => {
                                uniq_cands.push(g);
                                continue;
                            }
                        };
                        if seen_cand_sigs.insert(sig) {
                            uniq_cands.push(g);
                        }
                    }
                    for env in &partial {
                        for &g in &uniq_cands {
                            for merged in ematch_term(
                                arena,
                                euf,
                                pat,
                                g,
                                &var_names,
                                env,
                                true,
                                &mut pat_ground_cache,
                                &mut ematch_steps,
                            ) {
                                next.push(merged);
                                if next.len() >= 128 {
                                    break;
                                }
                            }
                            if next.len() >= 128 || ematch_steps >= 32_768 {
                                break;
                            }
                        }
                        if next.len() >= 128 || ematch_steps >= 32_768 {
                            break;
                        }
                    }
                    partial = next;
                    if partial.is_empty() || ematch_steps >= 32_768 {
                        break;
                    }
                }
                for env in partial {
                    if q.vars.iter().all(|(n, _)| env.contains_key(n)) {
                        candidate_substs.push(env);
                    }
                }
            }

            // 2. Fallback: if no trigger produced any instantiation yet for this quantifier,
            //    instantiate with existing ground terms of matching sorts (capped small).
            if candidate_substs.is_empty() && q.seen_insts.is_empty() {
                let mut per_var: Vec<Vec<TermId>> = Vec::with_capacity(q.vars.len());
                let mut total = 1usize;
                let mut ok = true;
                for (_, vsort) in &q.vars {
                    let terms = ground_by_sort.get(vsort).cloned().unwrap_or_default();
                    let terms = if terms.is_empty() {
                        // Synthesize a canonical witness term for the sort so vacuous-free
                        // quantification is always exercised at least once.
                        if let Some(w) = canonical_witness_term(arena, *vsort) {
                            vec![w]
                        } else {
                            ok = false;
                            break;
                        }
                    } else {
                        terms.into_iter().take(6).collect()
                    };
                    total = total.saturating_mul(terms.len());
                    if total > 32 {
                        ok = false;
                        break;
                    }
                    per_var.push(terms);
                }
                if ok {
                    let mut combos: Vec<Vec<TermId>> = vec![Vec::new()];
                    for dom in per_var {
                        let mut next = Vec::new();
                        for prefix in &combos {
                            for &t in &dom {
                                let mut row = prefix.clone();
                                row.push(t);
                                next.push(row);
                            }
                        }
                        combos = next;
                    }
                    for combo in combos {
                        let mut env = FxHashMap::default();
                        for ((n, _), t) in q.vars.iter().zip(combo) {
                            env.insert(n.clone(), t);
                        }
                        candidate_substs.push(env);
                    }
                }
            }

            for env in candidate_substs {
                if q.seen_insts.len() >= MAX_INSTS_PER_QUANT {
                    break;
                }
                let key: Vec<TermId> = q
                    .vars
                    .iter()
                    .map(|(n, _)| {
                        let t = env[n];
                        // Canonicalize key by EUF class representative term so equal terms
                        // don't produce duplicate instantiations.
                        euf.node_of(t).map(|nd| euf.term_of(euf.find(nd))).unwrap_or(t)
                    })
                    .collect();
                if q.seen_insts.insert(key) {
                    let inst = substitute(arena, q.body, &env);
                    out.push((q.active_lit, inst));
                }
            }
        }

        out
    }
}

/// Converts a concrete [`ModelVal`] back into a ground [`TermId`] for MBQI instantiation.
pub fn model_val_to_term(
    arena: &mut TermArena,
    val: &ModelVal,
    sort: SortId,
    uninterp_reps: &FxHashMap<String, TermId>,
) -> Option<TermId> {
    match val {
        ModelVal::Bool(b) => Some(arena.mk_bool(*b)),
        ModelVal::Int(n) => Some(arena.mk_int(n.clone())),
        ModelVal::Real(r) => Some(arena.mk_real(r.clone())),
        ModelVal::Bv { value, width } => {
            let bvs = arena.intern_sort(Sort::BitVec(*width));
            Some(arena.intern_term(Term::BvConst { value: value.clone(), width: *width }, bvs))
        }
        ModelVal::Fp { eb, sb, bits } => {
            let fps = arena.intern_sort(Sort::FloatingPoint { eb: *eb, sb: *sb });
            Some(arena.intern_term(
                Term::FpConst { eb: *eb, sb: *sb, bits: bits.clone() },
                fps,
            ))
        }
        ModelVal::Rm(rm) => {
            let rms = arena.intern_sort(Sort::RoundingMode);
            Some(arena.intern_term(Term::RoundingModeConst(*rm), rms))
        }
        ModelVal::Str(s) => Some(arena.mk_str(s.clone())),
        ModelVal::Seq(esort, elems) => {
            let seq_sort = arena.intern_sort(Sort::Seq(*esort));
            if elems.is_empty() {
                Some(arena.mk_seq_empty(seq_sort))
            } else {
                let mut acc = None;
                for e in elems {
                    let et = model_val_to_term(arena, e, *esort, uninterp_reps)?;
                    let u = arena.mk_seq_unit(et, seq_sort);
                    acc = Some(match acc {
                        None => u,
                        Some(prev) => arena.mk_seq_concat(prev, u),
                    });
                }
                acc
            }
        }
        ModelVal::Uninterpreted(atom) => uninterp_reps.get(atom).copied(),
        ModelVal::Datatype { ctor, args } => {
            let sig = arena.funcs.get(ctor.as_str())?.clone();
            let mut targs = Vec::with_capacity(args.len());
            for (a, &ps) in args.iter().zip(&sig.params) {
                targs.push(model_val_to_term(arena, a, ps, uninterp_reps)?);
            }
            Some(arena.intern_term(
                Term::App { func: ctor.clone(), args: targs, sort },
                sort,
            ))
        }
        ModelVal::Array { sort: asort, default, entries } => {
            let (ksort, vsort) = match *arena.sort(*asort) {
                Sort::Array(k, v) => (k, v),
                _ => return None,
            };
            let def_t = model_val_to_term(arena, default, vsort, uninterp_reps)?;
            let mut acc =
                arena.intern_term(Term::ConstArray { sort: *asort, value: def_t }, *asort);
            for (k, v) in entries {
                let kt = model_val_to_term(arena, k, ksort, uninterp_reps)?;
                let vt = model_val_to_term(arena, v, vsort, uninterp_reps)?;
                acc = arena.mk_store(acc, kt, vt);
            }
            Some(acc)
        }
        ModelVal::Lambda { .. } => None,
    }
}

/// Like [`model_val_to_term`], but also lifts `ModelVal::Lambda` values into `Term::Lambda`
/// (with free variables evaluated under `model`) wrapped in any `store` overrides.
fn model_val_to_term_in_mbqi(
    arena: &mut TermArena,
    val: &ModelVal,
    sort: SortId,
    model: &Model,
    uninterp_reps: &FxHashMap<String, TermId>,
) -> Option<TermId> {
    thread_local! {
        static MBQI_LAMBDA_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    }
    struct DepthGuard;
    impl Drop for DepthGuard {
        fn drop(&mut self) {
            MBQI_LAMBDA_DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
        }
    }
    match val {
        ModelVal::Lambda { sort: asort, var, var_sort, body_term, overrides, .. } => {
            let depth = MBQI_LAMBDA_DEPTH.with(|d| {
                let cur = d.get();
                d.set(cur + 1);
                cur
            });
            let _guard = DepthGuard;
            if depth >= 16 {
                return None;
            }
            let mut inner_bound = FxHashMap::default();
            let vterm = arena.mk_var(var.clone(), *var_sort);
            inner_bound.insert(var.clone(), vterm);
            let mut sub_memo = FxHashMap::default();
            let sbody =
                mbqi_subst_rec(arena, *body_term, model, &inner_bound, uninterp_reps, &mut sub_memo)?;
            let mut acc = arena.intern_term(
                Term::Lambda { vars: vec![(var.clone(), *var_sort)], body: sbody, sort: *asort },
                *asort,
            );
            if let Sort::Array(ksort, vsort) = *arena.sort(*asort) {
                for (k, v) in overrides {
                    let kt = model_val_to_term_in_mbqi(arena, k, ksort, model, uninterp_reps)?;
                    let vt = model_val_to_term_in_mbqi(arena, v, vsort, model, uninterp_reps)?;
                    acc = arena.mk_store(acc, kt, vt);
                }
            }
            Some(acc)
        }
        ModelVal::Datatype { ctor, args } => {
            let sig = arena.funcs.get(ctor.as_str())?.clone();
            let mut targs = Vec::with_capacity(args.len());
            for (a, &ps) in args.iter().zip(&sig.params) {
                targs.push(model_val_to_term_in_mbqi(arena, a, ps, model, uninterp_reps)?);
            }
            Some(arena.intern_term(Term::App { func: ctor.clone(), args: targs, sort }, sort))
        }
        ModelVal::Array { sort: asort, default, entries } => {
            let (ksort, vsort) = match *arena.sort(*asort) {
                Sort::Array(k, v) => (k, v),
                _ => return None,
            };
            let def_t = model_val_to_term_in_mbqi(arena, default, vsort, model, uninterp_reps)?;
            let mut acc =
                arena.intern_term(Term::ConstArray { sort: *asort, value: def_t }, *asort);
            for (k, v) in entries {
                let kt = model_val_to_term_in_mbqi(arena, k, ksort, model, uninterp_reps)?;
                let vt = model_val_to_term_in_mbqi(arena, v, vsort, model, uninterp_reps)?;
                acc = arena.mk_store(acc, kt, vt);
            }
            Some(acc)
        }
        ModelVal::Seq(esort, elems) => {
            let seq_sort = arena.intern_sort(Sort::Seq(*esort));
            if elems.is_empty() {
                Some(arena.mk_seq_empty(seq_sort))
            } else {
                let mut acc = None;
                for e in elems {
                    let et = model_val_to_term_in_mbqi(arena, e, *esort, model, uninterp_reps)?;
                    let u = arena.mk_seq_unit(et, seq_sort);
                    acc = Some(match acc {
                        None => u,
                        Some(prev) => arena.mk_seq_concat(prev, u),
                    });
                }
                acc
            }
        }
        _ => model_val_to_term(arena, val, sort, uninterp_reps),
    }
}

/// Evaluates `term` partially under `model` while keeping `bound_vars` symbolic, producing a
/// quantifier-free formula over `bound_vars` for MBQI counterexample search.
pub fn eval_under_model_for_mbqi(
    arena: &mut TermArena,
    term: TermId,
    model: &Model,
    bound_vars: &FxHashMap<String, TermId>,
    uninterp_reps: &FxHashMap<String, TermId>,
) -> Option<TermId> {
    let mut memo = FxHashMap::default();
    mbqi_subst_rec(arena, term, model, bound_vars, uninterp_reps, &mut memo)
}

fn mbqi_subst_rec(
    arena: &mut TermArena,
    term: TermId,
    model: &Model,
    bound_vars: &FxHashMap<String, TermId>,
    uninterp_reps: &FxHashMap<String, TermId>,
    memo: &mut FxHashMap<TermId, TermId>,
) -> Option<TermId> {
    if let Some(&res) = memo.get(&term) {
        return Some(res);
    }
    let sort = arena.term_sort(term);
    let out = match arena.term(term).clone() {
        Term::BoolConst(_) | Term::IntConst(_) | Term::RealConst(_) => term,
        Term::Var { name, .. } => {
            if let Some(&bv) = bound_vars.get(&name) {
                bv
            } else {
                let val = model.eval(arena, term);
                model_val_to_term_in_mbqi(arena, &val, sort, model, uninterp_reps)?
            }
        }
        Term::Not(a) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_not(sa)
        }
        Term::And(args) => {
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                sargs.push(mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?);
            }
            arena.mk_and(sargs)
        }
        Term::Or(args) => {
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                sargs.push(mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?);
            }
            arena.mk_or(sargs)
        }
        Term::Xor(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::Xor(sa, sb), sort)
        }
        Term::Implies(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_implies(sa, sb)
        }
        Term::Eq(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            // For arrays indexed by an Uninterpreted sort, evaluate extensional equality
            // strictly over the model's finite universe `D_K` so ArrayTheory's extensionality
            // Skolems cannot silently enlarge `|D_K|` inside the MBQI sub-query!
            if let Sort::Array(ksort, _) = *arena.sort(arena.term_sort(sa))
                && matches!(arena.sort(ksort), Sort::Uninterpreted(_))
            {
                let mut elems: Vec<TermId> = uninterp_reps
                    .values()
                    .copied()
                    .filter(|&t| arena.term_sort(t) == ksort)
                    .collect();
                elems.sort_unstable();
                elems.dedup();
                if !elems.is_empty() && elems.len() <= 32 {
                    let mut eqs = Vec::with_capacity(elems.len());
                    for k in elems {
                        let sel_a = arena.mk_select(sa, k);
                        let sel_b = arena.mk_select(sb, k);
                        eqs.push(arena.mk_eq(sel_a, sel_b));
                    }
                    return Some(arena.mk_and(eqs));
                }
            }
            arena.mk_eq(sa, sb)
        }
        Term::Distinct(args) => {
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                sargs.push(mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?);
            }
            arena.intern_term(Term::Distinct(sargs), sort)
        }
        Term::Ite(c, t, f) => {
            let sc = mbqi_subst_rec(arena, c, model, bound_vars, uninterp_reps, memo)?;
            let st = mbqi_subst_rec(arena, t, model, bound_vars, uninterp_reps, memo)?;
            let sf = mbqi_subst_rec(arena, f, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_ite(sc, st, sf)
        }
        Term::Neg(a) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::Neg(sa), sort)
        }
        Term::Add(args) => {
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                sargs.push(mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?);
            }
            arena.intern_term(Term::Add(sargs), sort)
        }
        Term::Sub(args) => {
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                sargs.push(mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?);
            }
            arena.intern_term(Term::Sub(sargs), sort)
        }
        Term::Mul(args) => {
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                sargs.push(mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?);
            }
            arena.intern_term(Term::Mul(sargs), sort)
        }
        Term::RealDiv(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::RealDiv(sa, sb), sort)
        }
        Term::IntDiv(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::IntDiv(sa, sb), sort)
        }
        Term::IntMod(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::IntMod(sa, sb), sort)
        }
        Term::Abs(a) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::Abs(sa), sort)
        }
        Term::Lt(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::Lt(sa, sb), sort)
        }
        Term::Le(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::Le(sa, sb), sort)
        }
        Term::Gt(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::Gt(sa, sb), sort)
        }
        Term::Ge(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::Ge(sa, sb), sort)
        }
        Term::ToReal(a) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::ToReal(sa), sort)
        }
        Term::ToInt(a) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::ToInt(sa), sort)
        }
        Term::IsInt(a) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::IsInt(sa), sort)
        }
        Term::Select(a, i) => {
            let si = mbqi_subst_rec(arena, i, model, bound_vars, uninterp_reps, memo)?;
            // If `a` is a ground array interpreted as a pointwise `ModelVal::Lambda`,
            // beta-reduce `(select a si)` directly into `body[var := si]` (plus any store overrides)!
            let bound_names: FxHashSet<&str> = bound_vars.keys().map(String::as_str).collect();
            let mut a_vars = FxHashSet::default();
            collect_free_bound_vars(arena, a, &bound_names, &mut a_vars);
            if a_vars.is_empty()
                && let ModelVal::Lambda {
                    sort: asort,
                    var,
                    body_term,
                    overrides,
                    ..
                } = model.eval(arena, a)
            {
                let mut inner_bound = bound_vars.clone();
                inner_bound.insert(var, si);
                let mut sub_memo = FxHashMap::default();
                let mut acc = mbqi_subst_rec(
                    arena,
                    body_term,
                    model,
                    &inner_bound,
                    uninterp_reps,
                    &mut sub_memo,
                )?;
                if let Sort::Array(ksort, vsort) = *arena.sort(asort) {
                    for (k, v) in overrides {
                        let kt =
                            model_val_to_term_in_mbqi(arena, &k, ksort, model, uninterp_reps)?;
                        let vt =
                            model_val_to_term_in_mbqi(arena, &v, vsort, model, uninterp_reps)?;
                        let cond = arena.mk_eq(si, kt);
                        acc = arena.mk_ite(cond, vt, acc);
                    }
                }
                acc
            } else {
                let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
                arena.mk_select(sa, si)
            }
        }
        Term::Store(a, i, v) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let si = mbqi_subst_rec(arena, i, model, bound_vars, uninterp_reps, memo)?;
            let sv = mbqi_subst_rec(arena, v, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_store(sa, si, sv)
        }
        Term::ConstArray { sort: asort, value } => {
            let sv = mbqi_subst_rec(arena, value, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::ConstArray { sort: asort, value: sv }, sort)
        }
        Term::MapArray { op, args, sort: msort } => {
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                sargs.push(mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?);
            }
            arena.intern_term(Term::MapArray { op, args: sargs, sort: msort }, sort)
        }
        Term::SeqEmpty(_) | Term::StrConst(_) => term,
        Term::SeqUnit(e, ssort) => {
            let se = mbqi_subst_rec(arena, e, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_seq_unit(se, ssort)
        }
        Term::SeqConcat(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_seq_concat(sa, sb)
        }
        Term::SeqLen(s) => {
            let ss = mbqi_subst_rec(arena, s, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_seq_len(ss)
        }
        Term::SeqNth(s, i) => {
            let ss = mbqi_subst_rec(arena, s, model, bound_vars, uninterp_reps, memo)?;
            let si = mbqi_subst_rec(arena, i, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_seq_nth(ss, si)
        }
        Term::SeqExtract(s, o, l) => {
            let ss = mbqi_subst_rec(arena, s, model, bound_vars, uninterp_reps, memo)?;
            let so = mbqi_subst_rec(arena, o, model, bound_vars, uninterp_reps, memo)?;
            let sl = mbqi_subst_rec(arena, l, model, bound_vars, uninterp_reps, memo)?;
            arena.mk_seq_extract(ss, so, sl)
        }
        Term::StrFromCode(c) => {
            let sc = mbqi_subst_rec(arena, c, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::StrFromCode(sc), sort)
        }
        Term::StrToCode(s) => {
            let ss = mbqi_subst_rec(arena, s, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::StrToCode(ss), sort)
        }
        Term::StrPrefixOf(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::StrPrefixOf(sa, sb), sort)
        }
        Term::StrSuffixOf(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::StrSuffixOf(sa, sb), sort)
        }
        Term::StrContains(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::StrContains(sa, sb), sort)
        }
        Term::StrLt(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::StrLt(sa, sb), sort)
        }
        Term::StrLe(a, b) => {
            let sa = mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?;
            let sb = mbqi_subst_rec(arena, b, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::StrLe(sa, sb), sort)
        }
        Term::StrInCharRanges { str_term, ranges } => {
            let ss = mbqi_subst_rec(arena, str_term, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::StrInCharRanges { str_term: ss, ranges }, sort)
        }
        Term::Tester { ctor, arg } => {
            let sa = mbqi_subst_rec(arena, arg, model, bound_vars, uninterp_reps, memo)?;
            arena.intern_term(Term::Tester { ctor, arg: sa }, sort)
        }
        Term::App { func, args, sort: asort } => {
            // Fast path: if this application mentions no bound variables and has a scalar sort,
            // evaluate it directly in `model` instead of expanding an entire enclosing struct.
            if matches!(
                arena.sort(asort),
                Sort::Bool | Sort::Int | Sort::Real | Sort::String | Sort::Uninterpreted(_)
            ) {
                let bound_names: FxHashSet<&str> = bound_vars.keys().map(String::as_str).collect();
                let mut free_vars = FxHashSet::default();
                collect_free_bound_vars(arena, term, &bound_names, &mut free_vars);
                if free_vars.is_empty() {
                    let val = model.eval(arena, term);
                    if let Some(t) = model_val_to_term(arena, &val, asort, uninterp_reps) {
                        memo.insert(term, t);
                        return Some(t);
                    }
                }
            }
            // Constructors and selectors stay symbolic; uninterpreted functions expand to an
            // ITE chain over their finite model table!
            let mut sargs = Vec::with_capacity(args.len());
            for a in args {
                sargs.push(mbqi_subst_rec(arena, a, model, bound_vars, uninterp_reps, memo)?);
            }
            if arena.ctor_lookup.contains_key(func.as_str())
                || arena.selector_lookup.contains_key(func.as_str())
            {
                arena.intern_term(Term::App { func, args: sargs, sort: asort }, sort)
            } else {
                // Build finite ITE interpretation from `model.func_tables[func]`.
                let def_val = crate::native::model::default_val_for_sort(arena, asort);
                let mut acc =
                    model_val_to_term_in_mbqi(arena, &def_val, asort, model, uninterp_reps)?;
                if let Some(table) = model.func_tables.get(func.as_str()) {
                    for (kvals, rval) in table {
                        if kvals.len() != sargs.len() {
                            continue;
                        }
                        let mut conds = Vec::with_capacity(sargs.len());
                        for (&sa, kv) in sargs.iter().zip(kvals) {
                            let ks = arena.term_sort(sa);
                            let kt =
                                model_val_to_term_in_mbqi(arena, kv, ks, model, uninterp_reps)?;
                            conds.push(arena.mk_eq(sa, kt));
                        }
                        let cond = arena.mk_and(conds);
                        let res_t =
                            model_val_to_term_in_mbqi(arena, rval, asort, model, uninterp_reps)?;
                        acc = arena.mk_ite(cond, res_t, acc);
                    }
                }
                acc
            }
        }
        Term::Forall { vars, body, .. } | Term::Exists { vars, body, .. } => {
            let is_forall = matches!(arena.term(term), Term::Forall { .. });
            // Try exact finite-domain expansion over the model's universe for Bool / finite
            // Datatypes / Uninterpreted sorts so the MBQI sub-query stays quantifier-free!
            let mut domains: Vec<Vec<TermId>> = Vec::with_capacity(vars.len());
            let mut total_size = 1usize;
            let mut all_finite = true;
            for (vi, (_, vsort)) in vars.iter().enumerate() {
                let dom = match arena.sort(*vsort).clone() {
                    Sort::Bool => Some(vec![arena.false_term, arena.true_term]),
                    Sort::Datatype(_) => enumerate_finite_sort(arena, *vsort, 64),
                    Sort::Uninterpreted(_) => {
                        let mut elems: Vec<TermId> = uninterp_reps
                            .values()
                            .copied()
                            .filter(|&t| arena.term_sort(t) == *vsort)
                            .collect();
                        elems.sort_unstable();
                        elems.dedup();
                        if elems.is_empty() {
                            elems.push(arena.mk_var(
                                format!("__mbqi_nested_def_{}_{vi}", vsort.0),
                                *vsort,
                            ));
                        }
                        Some(elems)
                    }
                    _ => None,
                };
                if let Some(d) = dom
                    && !d.is_empty()
                    && total_size.saturating_mul(d.len()) <= 64
                {
                    total_size *= d.len();
                    domains.push(d);
                } else {
                    all_finite = false;
                    break;
                }
            }
            if all_finite {
                let mut instances = Vec::with_capacity(total_size);
                let mut cur = vec![0usize; vars.len()];
                loop {
                    let mut inner_bound = bound_vars.clone();
                    for (i, (vname, _)) in vars.iter().enumerate() {
                        inner_bound.insert(vname.clone(), domains[i][cur[i]]);
                    }
                    let mut sub_memo = FxHashMap::default();
                    instances.push(mbqi_subst_rec(
                        arena,
                        body,
                        model,
                        &inner_bound,
                        uninterp_reps,
                        &mut sub_memo,
                    )?);
                    let mut pos = vars.len();
                    while pos > 0 {
                        pos -= 1;
                        cur[pos] += 1;
                        if cur[pos] < domains[pos].len() {
                            break;
                        }
                        cur[pos] = 0;
                        if pos == 0 {
                            pos = usize::MAX;
                            break;
                        }
                    }
                    if pos == usize::MAX {
                        break;
                    }
                }
                if is_forall {
                    arena.mk_and(instances)
                } else {
                    arena.mk_or(instances)
                }
            } else {
                // Keep non-finite inner quantifier symbolic, shadowing inner bound variables.
                let mut inner_bound = bound_vars.clone();
                for (vname, vsort) in &vars {
                    let vt = arena.mk_var(vname.clone(), *vsort);
                    inner_bound.insert(vname.clone(), vt);
                }
                let mut sub_memo = FxHashMap::default();
                let sbody = mbqi_subst_rec(
                    arena,
                    body,
                    model,
                    &inner_bound,
                    uninterp_reps,
                    &mut sub_memo,
                )?;
                let qterm = if is_forall {
                    Term::Forall { vars, body: sbody, patterns: Vec::new() }
                } else {
                    Term::Exists { vars, body: sbody, patterns: Vec::new() }
                };
                arena.intern_term(qterm, arena.bool_sort)
            }
        }
        Term::Lambda { vars, body, sort: lsort } => {
            let bound_names: FxHashSet<&str> = bound_vars.keys().map(String::as_str).collect();
            let mut free_vars = FxHashSet::default();
            collect_free_bound_vars(arena, term, &bound_names, &mut free_vars);
            if free_vars.is_empty() {
                let val = model.eval(arena, term);
                if let Some(t) =
                    model_val_to_term_in_mbqi(arena, &val, lsort, model, uninterp_reps)
                {
                    return Some(t);
                }
            }
            let mut inner_bound = bound_vars.clone();
            for (vname, vsort) in &vars {
                let vt = arena.mk_var(vname.clone(), *vsort);
                inner_bound.insert(vname.clone(), vt);
            }
            let mut sub_memo = FxHashMap::default();
            let sbody =
                mbqi_subst_rec(arena, body, model, &inner_bound, uninterp_reps, &mut sub_memo)?;
            arena.intern_term(Term::Lambda { vars, body: sbody, sort: lsort }, sort)
        }
        _ => return None, // unsupported terms in MBQI body
    };
    memo.insert(term, out);
    Some(out)
}

// --- Trigger synthesis & E-matching helpers ---

fn synthesize_triggers(
    arena: &TermArena,
    vars: &[(String, SortId)],
    body: TermId,
) -> Vec<Vec<TermId>> {
    let var_names: FxHashSet<&str> = vars.iter().map(|(n, _)| n.as_str()).collect();
    let mut cands: Vec<(TermId, FxHashSet<String>)> = Vec::new();
    let mut visited = FxHashSet::default();
    collect_trigger_cands(arena, body, &var_names, &mut visited, &mut cands);

    // Prefer single triggers that cover ALL bound variables.
    let mut out = Vec::new();
    for (t, covered) in &cands {
        if covered.len() == var_names.len() {
            out.push(vec![*t]);
        }
    }
    if !out.is_empty() {
        return out;
    }

    // Otherwise greedily build a multi-trigger covering all bound variables.
    let mut covered_all: FxHashSet<String> = FxHashSet::default();
    let mut multi = Vec::new();
    for (t, cov) in &cands {
        if cov.iter().any(|v| !covered_all.contains(v)) {
            multi.push(*t);
            covered_all.extend(cov.iter().cloned());
            if covered_all.len() == var_names.len() {
                break;
            }
        }
    }
    if covered_all.len() == var_names.len() && !multi.is_empty() {
        out.push(multi);
    }
    out
}

fn collect_trigger_cands(
    arena: &TermArena,
    t: TermId,
    var_names: &FxHashSet<&str>,
    visited: &mut FxHashSet<TermId>,
    out: &mut Vec<(TermId, FxHashSet<String>)>,
) {
    if !visited.insert(t) {
        return;
    }
    match arena.term(t) {
        Term::Select(a, i) | Term::SeqNth(a, i) => {
            collect_trigger_cands(arena, *a, var_names, visited, out);
            collect_trigger_cands(arena, *i, var_names, visited, out);
            let mut vars = FxHashSet::default();
            collect_free_bound_vars(arena, t, var_names, &mut vars);
            if !vars.is_empty() {
                out.push((t, vars));
            }
        }
        Term::App { args, .. } => {
            for &a in args {
                collect_trigger_cands(arena, a, var_names, visited, out);
            }
            let mut vars = FxHashSet::default();
            collect_free_bound_vars(arena, t, var_names, &mut vars);
            if !vars.is_empty() && !args.is_empty() {
                out.push((t, vars));
            }
        }
        Term::Tester { arg, .. } => {
            collect_trigger_cands(arena, *arg, var_names, visited, out);
            let mut vars = FxHashSet::default();
            collect_free_bound_vars(arena, t, var_names, &mut vars);
            if !vars.is_empty() {
                out.push((t, vars));
            }
        }
        Term::Not(a)
        | Term::Neg(a)
        | Term::Abs(a)
        | Term::ToReal(a)
        | Term::ToInt(a)
        | Term::IsInt(a)
        | Term::SeqUnit(a, _)
        | Term::SeqLen(a)
        | Term::StrFromCode(a)
        | Term::StrToCode(a)
        | Term::StrInCharRanges { str_term: a, .. } => {
            collect_trigger_cands(arena, *a, var_names, visited, out)
        }
        Term::And(args)
        | Term::Or(args)
        | Term::Distinct(args)
        | Term::Add(args)
        | Term::Sub(args)
        | Term::Mul(args)
        | Term::MapArray { args, .. } => {
            for &a in args {
                collect_trigger_cands(arena, a, var_names, visited, out);
            }
        }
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
        | Term::SeqConcat(a, b)
        | Term::StrPrefixOf(a, b)
        | Term::StrSuffixOf(a, b)
        | Term::StrContains(a, b)
        | Term::StrLt(a, b)
        | Term::StrLe(a, b) => {
            collect_trigger_cands(arena, *a, var_names, visited, out);
            collect_trigger_cands(arena, *b, var_names, visited, out);
        }
        Term::Store(a, i, v) => {
            collect_trigger_cands(arena, *a, var_names, visited, out);
            collect_trigger_cands(arena, *i, var_names, visited, out);
            collect_trigger_cands(arena, *v, var_names, visited, out);
            let mut vars = FxHashSet::default();
            collect_free_bound_vars(arena, t, var_names, &mut vars);
            if !vars.is_empty() {
                out.push((t, vars));
            }
        }
        Term::Ite(c, th, el) | Term::SeqExtract(c, th, el) => {
            collect_trigger_cands(arena, *c, var_names, visited, out);
            collect_trigger_cands(arena, *th, var_names, visited, out);
            collect_trigger_cands(arena, *el, var_names, visited, out);
        }
        Term::ConstArray { value, .. } => {
            collect_trigger_cands(arena, *value, var_names, visited, out);
        }
        _ => {}
    }
}

fn collect_free_bound_vars(
    arena: &TermArena,
    t: TermId,
    var_names: &FxHashSet<&str>,
    out: &mut FxHashSet<String>,
) {
    match arena.term(t) {
        Term::Var { name, .. } if var_names.contains(name.as_str()) => {
            out.insert(name.clone());
        }
        Term::Not(a)
        | Term::Neg(a)
        | Term::Abs(a)
        | Term::ToReal(a)
        | Term::ToInt(a)
        | Term::IsInt(a)
        | Term::Tester { arg: a, .. }
        | Term::ConstArray { value: a, .. }
        | Term::SeqUnit(a, _)
        | Term::SeqLen(a)
        | Term::StrFromCode(a)
        | Term::StrToCode(a)
        | Term::StrInCharRanges { str_term: a, .. } => {
            collect_free_bound_vars(arena, *a, var_names, out)
        }
        Term::Select(a, b)
        | Term::SeqNth(a, b)
        | Term::SeqConcat(a, b)
        | Term::StrPrefixOf(a, b)
        | Term::StrSuffixOf(a, b)
        | Term::StrContains(a, b)
        | Term::StrLt(a, b)
        | Term::StrLe(a, b)
        | Term::Xor(a, b)
        | Term::Implies(a, b)
        | Term::Eq(a, b)
        | Term::Lt(a, b)
        | Term::Le(a, b)
        | Term::Gt(a, b)
        | Term::Ge(a, b)
        | Term::RealDiv(a, b)
        | Term::IntDiv(a, b)
        | Term::IntMod(a, b) => {
            collect_free_bound_vars(arena, *a, var_names, out);
            collect_free_bound_vars(arena, *b, var_names, out);
        }
        Term::Ite(a, b, c) | Term::Store(a, b, c) | Term::SeqExtract(a, b, c) => {
            collect_free_bound_vars(arena, *a, var_names, out);
            collect_free_bound_vars(arena, *b, var_names, out);
            collect_free_bound_vars(arena, *c, var_names, out);
        }
        Term::And(args)
        | Term::Or(args)
        | Term::Distinct(args)
        | Term::Add(args)
        | Term::Sub(args)
        | Term::Mul(args)
        | Term::App { args, .. }
        | Term::MapArray { args, .. } => {
            for &a in args {
                collect_free_bound_vars(arena, a, var_names, out);
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn candidate_ground_terms_for_pattern(
    arena: &TermArena,
    pat: TermId,
    ground_selects: &[TermId],
    ground_stores: &[TermId],
    ground_seq_nths: &[TermId],
    ground_apps: &FxHashMap<String, Vec<TermId>>,
    ground_testers: &FxHashMap<String, Vec<TermId>>,
    ground_by_sort: &FxHashMap<SortId, Vec<TermId>>,
) -> Vec<TermId> {
    match arena.term(pat) {
        Term::Select(_, _) => ground_selects.to_vec(),
        Term::Store(_, _, _) => ground_stores.to_vec(),
        Term::SeqNth(_, _) => ground_seq_nths.to_vec(),
        Term::App { func, .. } => ground_apps.get(func.as_str()).cloned().unwrap_or_default(),
        Term::Tester { ctor, .. } => ground_testers.get(ctor.as_str()).cloned().unwrap_or_default(),
        _ => ground_by_sort.get(&arena.term_sort(pat)).cloned().unwrap_or_default(),
    }
}

/// E-matches pattern `pat` against ground term `ground` modulo EUF equivalence classes,
/// returning all consistent variable substitutions.
///
/// When `top_level` is true, matches `pat`'s head directly against `ground` (since `ematch_round`
/// already iterates over every candidate ground term); when false (sub-pattern), explores all
/// members of `ground`'s EUF equivalence class.
#[allow(clippy::too_many_arguments)]
fn ematch_term(
    arena: &TermArena,
    euf: &EufSolver,
    pat: TermId,
    ground: TermId,
    var_names: &FxHashSet<&str>,
    env: &FxHashMap<String, TermId>,
    top_level: bool,
    pat_ground_cache: &mut FxHashMap<TermId, bool>,
    steps: &mut usize,
) -> Vec<FxHashMap<String, TermId>> {
    const MAX_EMATCH_STEPS: usize = 32_768;
    const MAX_RESULTS: usize = 16;
    if *steps >= MAX_EMATCH_STEPS {
        return Vec::new();
    }
    *steps += 1;
    if arena.term_sort(pat) != arena.term_sort(ground) {
        return Vec::new();
    }
    if let Term::Var { name, .. } = arena.term(pat)
        && var_names.contains(name.as_str())
    {
        if let Some(&existing) = env.get(name.as_str()) {
            let eq = match (euf.node_of(existing), euf.node_of(ground)) {
                (Some(na), Some(nb)) => euf.are_equal(na, nb),
                _ => existing == ground,
            };
            return if eq { vec![env.clone()] } else { Vec::new() };
        }
        let mut next = env.clone();
        next.insert(name.clone(), ground);
        return vec![next];
    }

    // If `pat` is ground (contains no bound vars), compare modulo EUF (cached O(1))!
    let is_ground = *pat_ground_cache.entry(pat).or_insert_with(|| {
        let mut pat_vars = FxHashSet::default();
        collect_free_bound_vars(arena, pat, var_names, &mut pat_vars);
        pat_vars.is_empty()
    });
    if is_ground {
        let eq = match (euf.node_of(pat), euf.node_of(ground)) {
            (Some(na), Some(nb)) => euf.are_equal(na, nb),
            _ => pat == ground,
        };
        return if eq { vec![env.clone()] } else { Vec::new() };
    }

    let mut results = Vec::new();
    let single = [ground];
    let member_nodes: &[NodeId] = if top_level {
        &[]
    } else if let Some(gn) = euf.node_of(ground) {
        euf.class_members(gn)
    } else {
        &[]
    };
    let count = if member_nodes.is_empty() { 1 } else { member_nodes.len() };
    let mut seen_sigs: FxHashSet<(Option<NodeId>, Option<NodeId>)> = FxHashSet::default();

    for idx in 0..count {
        if results.len() >= MAX_RESULTS || *steps >= MAX_EMATCH_STEPS {
            break;
        }
        let m = if member_nodes.is_empty() { single[0] } else { euf.term_of(member_nodes[idx]) };
        match (arena.term(pat), arena.term(m)) {
            (Term::Select(pa, pi), Term::Select(ga, gi))
            | (Term::SeqNth(pa, pi), Term::SeqNth(ga, gi)) => {
                let sig = (
                    euf.node_of(*ga).map(|n| euf.find(n)),
                    euf.node_of(*gi).map(|n| euf.find(n)),
                );
                if !top_level && !seen_sigs.insert(sig) {
                    continue;
                }
                for e1 in ematch_term(
                    arena,
                    euf,
                    *pa,
                    *ga,
                    var_names,
                    env,
                    false,
                    pat_ground_cache,
                    steps,
                ) {
                    for e2 in ematch_term(
                        arena,
                        euf,
                        *pi,
                        *gi,
                        var_names,
                        &e1,
                        false,
                        pat_ground_cache,
                        steps,
                    ) {
                        results.push(e2);
                        if results.len() >= MAX_RESULTS {
                            return results;
                        }
                    }
                    if *steps >= MAX_EMATCH_STEPS {
                        return results;
                    }
                }
            }
            (Term::Store(pa, pi, pv), Term::Store(ga, gi, gv)) => {
                for e1 in ematch_term(
                    arena,
                    euf,
                    *pa,
                    *ga,
                    var_names,
                    env,
                    false,
                    pat_ground_cache,
                    steps,
                ) {
                    for e2 in ematch_term(
                        arena,
                        euf,
                        *pi,
                        *gi,
                        var_names,
                        &e1,
                        false,
                        pat_ground_cache,
                        steps,
                    ) {
                        for e3 in ematch_term(
                            arena,
                            euf,
                            *pv,
                            *gv,
                            var_names,
                            &e2,
                            false,
                            pat_ground_cache,
                            steps,
                        ) {
                            results.push(e3);
                            if results.len() >= MAX_RESULTS {
                                return results;
                            }
                        }
                        if *steps >= MAX_EMATCH_STEPS {
                            return results;
                        }
                    }
                }
            }
            (Term::App { func: pf, args: pa, .. }, Term::App { func: gf, args: ga, .. })
                if pf == gf && pa.len() == ga.len() =>
            {
                if !top_level && pa.len() <= 2 {
                    let sig = (
                        ga.first().and_then(|t| euf.node_of(*t)).map(|n| euf.find(n)),
                        ga.get(1).and_then(|t| euf.node_of(*t)).map(|n| euf.find(n)),
                    );
                    if !seen_sigs.insert(sig) {
                        continue;
                    }
                }
                let mut envs = vec![env.clone()];
                for (&p_arg, &g_arg) in pa.iter().zip(ga.iter()) {
                    let mut next = Vec::new();
                    for cur in &envs {
                        for matched in ematch_term(
                            arena,
                            euf,
                            p_arg,
                            g_arg,
                            var_names,
                            cur,
                            false,
                            pat_ground_cache,
                            steps,
                        ) {
                            next.push(matched);
                            if next.len() >= MAX_RESULTS {
                                break;
                            }
                        }
                        if next.len() >= MAX_RESULTS || *steps >= MAX_EMATCH_STEPS {
                            break;
                        }
                    }
                    envs = next;
                    if envs.is_empty() {
                        break;
                    }
                }
                results.extend(envs);
            }
            (Term::Tester { ctor: pc, arg: pa }, Term::Tester { ctor: gc, arg: ga })
                if pc == gc =>
            {
                results.extend(ematch_term(
                    arena,
                    euf,
                    *pa,
                    *ga,
                    var_names,
                    env,
                    false,
                    pat_ground_cache,
                    steps,
                ));
            }
            _ => {}
        }
    }
    results
}

fn canonical_witness_term(arena: &mut TermArena, sort: SortId) -> Option<TermId> {
    match arena.sort(sort).clone() {
        Sort::Bool => Some(arena.false_term),
        Sort::Int => Some(arena.mk_int(BigInt::ZERO)),
        Sort::Real => Some(arena.mk_real(BigRat::ZERO)),
        Sort::Uninterpreted(name) => Some(arena.mk_var(format!("__wit_{name}_0"), sort)),
        Sort::Datatype(dt_name) => {
            let def = arena.datatypes.get(&dt_name)?.clone();
            let ctor = def.ctors.iter().find(|c| c.fields.is_empty()).or_else(|| {
                def.ctors.iter().find(|c| c.fields.iter().all(|(_, fs)| *fs != sort))
            })?;
            let mut args = Vec::with_capacity(ctor.fields.len());
            for (_, fs) in &ctor.fields {
                args.push(canonical_witness_term(arena, *fs)?);
            }
            Some(arena.intern_term(Term::App { func: ctor.name.clone(), args, sort }, sort))
        }
        _ => None,
    }
}

/// Destructive Equality Resolution (DER): eliminates bound variables uniquely determined by
/// top-level equalities (`forall x. (x = t => P(x))` -> `P(t)`, `exists x. (x = t /\ P(x))` ->
/// `P(t)`), including single-constructor datatype projections `C(x_0, ..., x_{m-1}) = rhs`.
pub fn simplify_quantifier_der(
    arena: &mut TermArena,
    is_forall: bool,
    vars: &[(String, SortId)],
    body: TermId,
) -> (Vec<(String, SortId)>, TermId) {
    simplify_quantifier_der_with_supports(arena, is_forall, vars, body, &FxHashMap::default())
}

pub(crate) fn simplify_quantifier_der_with_supports(
    arena: &mut TermArena,
    is_forall: bool,
    vars: &[(String, SortId)],
    body: TermId,
    known_supports: &FxHashMap<TermId, Vec<TermId>>,
) -> (Vec<(String, SortId)>, TermId) {
    let mut rem_vars = vars.to_vec();
    let mut cur_body = body;

    loop {
        let var_set: FxHashSet<&str> = rem_vars.iter().map(|(n, _)| n.as_str()).collect();
        let mut eqs: Vec<(TermId, TermId)> = Vec::new();

        if is_forall {
            let mut cur = cur_body;
            loop {
                match arena.term(cur).clone() {
                    Term::Implies(ant, cons) => {
                        collect_conj_eqs(arena, ant, &mut eqs);
                        cur = cons;
                    }
                    Term::Not(inner) => {
                        collect_conj_eqs(arena, inner, &mut eqs);
                        break;
                    }
                    Term::Or(disj) => {
                        for d in disj {
                            if let Term::Not(inner) = arena.term(d).clone()
                                && let Term::Eq(a, b) = arena.term(inner).clone()
                            {
                                eqs.push((a, b));
                            }
                        }
                        break;
                    }
                    _ => break,
                }
            }
        } else {
            collect_conj_eqs(arena, cur_body, &mut eqs);
        }

        // Expand constructor equalities `C(a_0, ...) = C(b_0, ...)` and single-ctor `C(a_0, ...) = rhs`.
        let mut idx = 0;
        while idx < eqs.len() && eqs.len() < 64 {
            let (a, b) = eqs[idx];
            idx += 1;
            match (arena.term(a).clone(), arena.term(b).clone()) {
                (
                    Term::App { func: fa, args: aa, .. },
                    Term::App { func: fb, args: ab, .. },
                ) if fa == fb
                    && aa.len() == ab.len()
                    && arena.ctor_lookup.contains_key(fa.as_str()) =>
                {
                    for (xa, xb) in aa.into_iter().zip(ab) {
                        eqs.push((xa, xb));
                    }
                }
                (Term::App { func: f, args, .. }, _) => {
                    if let Some((dt_name, ci)) = arena.ctor_lookup.get(f.as_str()).cloned()
                        && arena.datatypes[&dt_name].ctors.len() == 1
                    {
                        let fields = arena.datatypes[&dt_name].ctors[ci].fields.clone();
                        for (arg, (sel, fsort)) in args.into_iter().zip(fields) {
                            let sel_b = arena.intern_term(
                                Term::App { func: sel, args: vec![b], sort: fsort },
                                fsort,
                            );
                            eqs.push((arg, sel_b));
                        }
                    }
                }
                (_, Term::App { func: f, args, .. }) => {
                    if let Some((dt_name, ci)) = arena.ctor_lookup.get(f.as_str()).cloned()
                        && arena.datatypes[&dt_name].ctors.len() == 1
                    {
                        let fields = arena.datatypes[&dt_name].ctors[ci].fields.clone();
                        for (arg, (sel, fsort)) in args.into_iter().zip(fields) {
                            let sel_a = arena.intern_term(
                                Term::App { func: sel, args: vec![a], sort: fsort },
                                fsort,
                            );
                            eqs.push((arg, sel_a));
                        }
                    }
                }
                _ => {}
            }
        }

        let mut eliminated: Option<(String, TermId)> = None;
        for (a, b) in eqs {
            if let Some(elim) = try_solve_eq_for_bound_var(arena, a, b, &var_set)
                .or_else(|| try_solve_eq_for_bound_var(arena, b, a, &var_set))
            {
                eliminated = Some(elim);
                break;
            }
        }

        let Some((vname, rhs)) = eliminated else {
            // Also check finite-set / finite-disjunction domain constraints on a bound var:
            // `exists x. (x in {e_1, ..., e_k} /\ P(x))` -> `OR_i P(e_i)`
            // `forall x. ((x in {e_1, ..., e_k} /\ A(x)) => B(x))` -> `AND_i (A(e_i) => B(e_i))`
            let mut domain_conjs = Vec::new();
            if is_forall {
                let mut cur = cur_body;
                loop {
                    match arena.term(cur).clone() {
                        Term::Implies(ant, cons) => {
                            collect_conjuncts(arena, ant, &mut domain_conjs);
                            cur = cons;
                        }
                        Term::Not(inner) => {
                            collect_conjuncts(arena, inner, &mut domain_conjs);
                            break;
                        }
                        _ => break,
                    }
                }
            } else {
                collect_conjuncts(arena, cur_body, &mut domain_conjs);
            }
            let mut finite_elim: Option<(String, Vec<TermId>)> = None;
            for c in domain_conjs {
                let c_eff = match arena.term(c).clone() {
                    Term::Exists { vars: evars, body: ebody, .. } => {
                        try_expand_finite_quantifier(arena, false, &evars, ebody).unwrap_or(c)
                    }
                    _ => c,
                };
                if let Some((vname, elems)) = extract_finite_member_domain(arena, c_eff, &var_set)
                    && elems.len() <= 32
                {
                    finite_elim = Some((vname, elems));
                    break;
                }
                for (vname, _) in &rem_vars {
                    if let Some(guarded) =
                        extract_guarded_finite_member_domain(arena, c_eff, vname)
                        && guarded.len() <= 32
                    {
                        // Guarded membership `OR_i (g_i /\ x = e_i)` implies `x in {e_1..e_k}`;
                        // instantiating `cur_body` at each `e_i` retains the exact guards `g_i`
                        // inside `cur_body` and is sound for both `exists` and `forall`.
                        let elems: Vec<TermId> = guarded.into_iter().map(|(_, e)| e).collect();
                        finite_elim = Some((vname.clone(), elems));
                        break;
                    }
                }
                if finite_elim.is_some() {
                    break;
                }
            }
            if let Some((vname, elems)) = finite_elim {
                let mut insts = Vec::with_capacity(elems.len());
                for e in elems {
                    let mut subst = FxHashMap::default();
                    subst.insert(vname.clone(), e);
                    insts.push(substitute(arena, cur_body, &subst));
                }
                cur_body = if is_forall { arena.mk_and(insts) } else { arena.mk_or(insts) };
                rem_vars.retain(|(n, _)| n != &vname);
                if rem_vars.is_empty() {
                    break;
                }
                continue;
            }
            break;
        };
        let mut subst = FxHashMap::default();
        subst.insert(vname.clone(), rhs);
        cur_body = substitute(arena, cur_body, &subst);
        rem_vars.retain(|(n, _)| n != &vname);
        if rem_vars.is_empty() {
            break;
        }
    }

    if is_forall
        && rem_vars.len() == 1
        && let Some(qf) =
            try_eliminate_finite_support_forall(arena, &rem_vars[0].0, cur_body, known_supports)
    {
        return (Vec::new(), qf);
    }

    (rem_vars, cur_body)
}

/// Eliminates single-variable universal quantifiers constraining an array's support to a
/// finite ground set `{e_1, ..., e_k}` (`k <= 16`):
/// 1. `forall x. (select(A, x) => x in {e_1..e_k})` <=>
///    `A = store(...store(const(false), e_1, select(A, e_1))..., e_k, select(A, e_k))`
/// 2. `forall x. (is_OptSome(select(M, x)) <=> x in {e_1..e_k} /\ (is_OptSome(select(M, x)) => P(x)))` <=>
///    `M = store(...store(const(OptNone), e_1, select(M, e_1))..., e_k, select(M, e_k)) /\ AND_i (is_OptSome(select(M, e_i)) /\ P(e_i))`
fn try_eliminate_finite_support_forall(
    arena: &mut TermArena,
    vname: &str,
    body: TermId,
    known_supports: &FxHashMap<TermId, Vec<TermId>>,
) -> Option<TermId> {
    let mut vset = FxHashSet::default();
    vset.insert(vname);

    // Case 1: `(=> (select A x) rhs)` where `rhs` is either `x in {e_1..e_k}` or `(select B x)`
    // with `B` having a provable finite support `{e_1..e_k}` (e.g. `((_ map or) const(false) ((_ map and) {1..4} _))`).
    if let Term::Implies(ant, cons) = arena.term(body).clone()
        && let Term::Select(arr, idx) = arena.term(ant).clone()
        && let Term::Var { name, .. } = arena.term(idx)
        && name == vname
        && arena.term_sort(ant) == arena.bool_sort
        && !crate::native::model::term_contains_var(arena, arr, vname)
    {
        if let Some((_, elems)) = extract_finite_member_domain(arena, cons, &vset)
            && elems.len() <= 16
        {
            let arr_sort = arena.term_sort(arr);
            let f_term = arena.false_term;
            let mut acc =
                arena.intern_term(Term::ConstArray { sort: arr_sort, value: f_term }, arr_sort);
            for e in elems {
                let sel_e = arena.mk_select(arr, e);
                acc = arena.mk_store(acc, e, sel_e);
            }
            return Some(arena.mk_eq(arr, acc));
        }
        if let Term::Select(rhs_arr, rhs_idx) = arena.term(cons).clone()
            && rhs_idx == idx
            && !crate::native::model::term_contains_var(arena, rhs_arr, vname)
            && let Some(elems) = extract_array_finite_support(arena, rhs_arr, known_supports, 0)
            && elems.len() <= 16
        {
            let arr_sort = arena.term_sort(arr);
            let f_term = arena.false_term;
            let mut acc =
                arena.intern_term(Term::ConstArray { sort: arr_sort, value: f_term }, arr_sort);
            let mut conjs = Vec::with_capacity(1 + elems.len());
            for e in elems {
                let sel_a = arena.mk_select(arr, e);
                let sel_b = arena.mk_select(rhs_arr, e);
                acc = arena.mk_store(acc, e, sel_a);
                conjs.push(arena.mk_implies(sel_a, sel_b));
            }
            conjs.push(arena.mk_eq(arr, acc));
            return Some(arena.mk_and(conjs));
        }
    }

    // Case 2: `(and (= ((_ is OptSome) (select M x)) rhs_dom) (=> ((_ is OptSome) (select M x)) prop))`
    // (`mk_and` sorts conjuncts by `TermId`, so check both orders!)
    if let Term::And(args) = arena.term(body).clone()
        && args.len() == 2
        && let Some((eq_l, eq_r, imp_a, imp_b)) = match (arena.term(args[0]), arena.term(args[1])) {
            (Term::Eq(l, r), Term::Implies(a, b)) => Some((*l, *r, *a, *b)),
            (Term::Implies(a, b), Term::Eq(l, r)) => Some((*l, *r, *a, *b)),
            _ => None,
        }
    {
        let (tester_term, dom_term) = if eq_l == imp_a {
            (eq_l, eq_r)
        } else if eq_r == imp_a {
            (eq_r, eq_l)
        } else {
            return None;
        };
        if let Term::Tester { ctor, arg } = arena.term(tester_term).clone()
            && let Term::Select(arr, idx) = arena.term(arg).clone()
            && let Term::Var { name, .. } = arena.term(idx)
            && name == vname
            && !crate::native::model::term_contains_var(arena, arr, vname)
            && let Some((_, elems)) = extract_finite_member_domain(arena, dom_term, &vset)
            && elems.len() <= 16
            && let Some((dt_name, some_idx)) = arena.ctor_lookup.get(ctor.as_str()).cloned()
        {
            let dt_def = arena.datatypes.get(&dt_name)?.clone();
            if dt_def.ctors.len() != 2 {
                return None;
            }
            let none_ctor = &dt_def.ctors[1 - some_idx];
            if !none_ctor.fields.is_empty() {
                return None;
            }
            let opt_sort = arena.term_sort(arg);
            let arr_sort = arena.term_sort(arr);
            let none_term = arena.intern_term(
                Term::App { func: none_ctor.name.clone(), args: Vec::new(), sort: opt_sort },
                opt_sort,
            );
            let mut acc =
                arena.intern_term(Term::ConstArray { sort: arr_sort, value: none_term }, arr_sort);
            let mut conjs = Vec::with_capacity(1 + 2 * elems.len());
            for e in elems {
                let sel_e = arena.mk_select(arr, e);
                acc = arena.mk_store(acc, e, sel_e);
                let is_some_e =
                    arena.intern_term(Term::Tester { ctor: ctor.clone(), arg: sel_e }, arena.bool_sort);
                conjs.push(is_some_e);
                let mut subst = FxHashMap::default();
                subst.insert(vname.to_owned(), e);
                conjs.push(substitute(arena, imp_b, &subst));
            }
            conjs.push(arena.mk_eq(arr, acc));
            return Some(arena.mk_and(conjs));
        }
    }

    None
}

/// Syntactically computes a finite superset `S` (`|S| <= 16`) of keys where a boolean array `arr`
/// can evaluate to `true` (`forall x. select(arr, x) => x in S`).
pub(crate) fn extract_array_finite_support(
    arena: &TermArena,
    arr: TermId,
    known_supports: &FxHashMap<TermId, Vec<TermId>>,
    depth: usize,
) -> Option<Vec<TermId>> {
    if depth > 24 {
        return None;
    }
    if let Some(s) = known_supports.get(&arr) {
        return Some(s.clone());
    }
    match arena.term(arr).clone() {
        Term::ConstArray { value, .. } if value == arena.false_term => Some(Vec::new()),
        Term::Store(base, k, _) => {
            let mut s = extract_array_finite_support(arena, base, known_supports, depth + 1)?;
            if !s.contains(&k) {
                s.push(k);
            }
            if s.len() <= 16 { Some(s) } else { None }
        }
        Term::MapArray { op, args, .. } if op == "and" => {
            for a in args {
                if let Some(s) = extract_array_finite_support(arena, a, known_supports, depth + 1) {
                    return Some(s);
                }
            }
            None
        }
        Term::MapArray { op, args, .. } if op == "or" => {
            let mut out: Vec<TermId> = Vec::new();
            for a in args {
                let s = extract_array_finite_support(arena, a, known_supports, depth + 1)?;
                for k in s {
                    if !out.contains(&k) {
                        out.push(k);
                        if out.len() > 16 {
                            return None;
                        }
                    }
                }
            }
            Some(out)
        }
        Term::Ite(_, t, f) => {
            let mut out = extract_array_finite_support(arena, t, known_supports, depth + 1)?;
            let sf = extract_array_finite_support(arena, f, known_supports, depth + 1)?;
            for k in sf {
                if !out.contains(&k) {
                    out.push(k);
                    if out.len() > 16 {
                        return None;
                    }
                }
            }
            Some(out)
        }
        _ => None,
    }
}

fn collect_conj_eqs(arena: &TermArena, term: TermId, out: &mut Vec<(TermId, TermId)>) {
    let mut conjs = Vec::new();
    collect_conjuncts(arena, term, &mut conjs);
    for c in conjs {
        if let Term::Eq(a, b) = *arena.term(c) {
            out.push((a, b));
        }
    }
}

/// Recognizes a finite membership constraint on a bound variable `v in var_set`:
/// - `(select (store (... (store ((as const _) false) e_1 true) ...) e_k true) v)`
/// - `(or (= v e_1) ... (= v e_k))`
/// - `(ite (= v e_1) true (ite (= v e_2) true ... false))`
///
/// Returns `Some((v_name, [e_1, ..., e_k]))` when none of the `e_i` mention `v_name`.
/// Recognizes a guarded finite set comprehension over bound variable `vname`:
/// `(or (and c_1 (= vname e_1)) ... (and c_k (= vname e_k)))` (with optional unguarded `(= vname e_i)`).
/// Returns `Some(vec![(guard_i, elem_i)])` when `k <= 32` and none of `guard_i`/`elem_i` mention `vname`.
pub(crate) fn extract_guarded_finite_member_domain(
    arena: &mut TermArena,
    term: TermId,
    vname: &str,
) -> Option<Vec<(TermId, TermId)>> {
    let mut out: Vec<(TermId, TermId)> = Vec::new();
    let mut stack = vec![term];
    while let Some(cur) = stack.pop() {
        match arena.term(cur).clone() {
            Term::BoolConst(false) => {}
            Term::Or(args) => stack.extend(args),
            Term::Eq(a, b) => {
                let elem = match (arena.term(a), arena.term(b)) {
                    (Term::Var { name, .. }, _)
                        if name == vname
                            && !crate::native::model::term_contains_var(arena, b, vname) =>
                    {
                        b
                    }
                    (_, Term::Var { name, .. })
                        if name == vname
                            && !crate::native::model::term_contains_var(arena, a, vname) =>
                    {
                        a
                    }
                    _ => return None,
                };
                out.push((arena.true_term, elem));
            }
            Term::And(args) => {
                let mut elem: Option<TermId> = None;
                let mut guards: Vec<TermId> = Vec::new();
                for a in args {
                    if elem.is_none()
                        && let Term::Eq(l, r) = *arena.term(a)
                    {
                        match (arena.term(l), arena.term(r)) {
                            (Term::Var { name, .. }, _)
                                if name == vname
                                    && !crate::native::model::term_contains_var(arena, r, vname) =>
                            {
                                elem = Some(r);
                                continue;
                            }
                            (_, Term::Var { name, .. })
                                if name == vname
                                    && !crate::native::model::term_contains_var(arena, l, vname) =>
                            {
                                elem = Some(l);
                                continue;
                            }
                            _ => {}
                        }
                    }
                    if crate::native::model::term_contains_var(arena, a, vname) {
                        return None;
                    }
                    guards.push(a);
                }
                let e = elem?;
                let g = if guards.is_empty() { arena.true_term } else { arena.mk_and(guards) };
                out.push((g, e));
            }
            _ => return None,
        }
        if out.len() > 32 {
            return None;
        }
    }
    Some(out)
}

pub(crate) fn extract_finite_member_domain(
    arena: &TermArena,
    term: TermId,
    var_set: &FxHashSet<&str>,
) -> Option<(String, Vec<TermId>)> {
    if let Term::Select(arr, idx) = *arena.term(term)
        && let Term::Var { name, .. } = arena.term(idx)
        && var_set.contains(name.as_str())
    {
        let mut elems = Vec::new();
        let mut cur = arr;
        loop {
            match *arena.term(cur) {
                Term::ConstArray { value, .. } if value == arena.false_term => {
                    return Some((name.clone(), elems));
                }
                Term::Store(base, k, v)
                    if v == arena.true_term
                        && !crate::native::model::term_contains_var(arena, k, name) =>
                {
                    elems.push(k);
                    if elems.len() > 32 {
                        return None;
                    }
                    cur = base;
                }
                _ => return None,
            }
        }
    }

    // Disjunction / ITE-true chain of equalities `(= v e_i)`.
    let mut target_var: Option<String> = None;
    let mut elems = Vec::new();
    let mut stack = vec![term];
    while let Some(cur) = stack.pop() {
        match arena.term(cur) {
            Term::BoolConst(false) => {}
            Term::Or(args) => stack.extend(args.iter().copied()),
            Term::Ite(c, t, f) if *t == arena.true_term => {
                stack.push(*c);
                stack.push(*f);
            }
            Term::Eq(a, b) => {
                let pair = match (arena.term(*a), arena.term(*b)) {
                    (Term::Var { name, .. }, _)
                        if var_set.contains(name.as_str())
                            && !crate::native::model::term_contains_var(arena, *b, name) =>
                    {
                        Some((name.as_str(), *b))
                    }
                    (_, Term::Var { name, .. })
                        if var_set.contains(name.as_str())
                            && !crate::native::model::term_contains_var(arena, *a, name) =>
                    {
                        Some((name.as_str(), *a))
                    }
                    _ => None,
                }?;
                if let Some(ref tv) = target_var {
                    if tv != pair.0 {
                        return None;
                    }
                } else {
                    target_var = Some(pair.0.to_owned());
                }
                elems.push(pair.1);
                if elems.len() > 32 {
                    return None;
                }
            }
            _ => return None,
        }
    }
    let vname = target_var?;
    if elems.is_empty() {
        return None;
    }
    Some((vname, elems))
}

/// Solves `lhs == rhs` for a single bound variable `v in var_set` appearing linearly on `lhs`
/// (and not on `rhs`), returning `(v, solution_term)`:
/// - `v == rhs` -> `rhs`
/// - `-v == rhs` -> `-rhs`
/// - `v + r == rhs` (or `r + v == rhs`) -> `rhs - r`
/// - `v - r == rhs` -> `rhs + r`; `r - v == rhs` -> `r - rhs`
/// - `c * v == rhs` (or `v * c == rhs`, nonzero integer const `c`) -> `(div rhs c)`
///   (substituting `v := (div rhs c)` preserves `c * (div rhs c) == rhs`, i.e. `c | rhs`!).
fn try_solve_eq_for_bound_var(
    arena: &mut TermArena,
    lhs: TermId,
    rhs: TermId,
    var_set: &FxHashSet<&str>,
) -> Option<(String, TermId)> {
    let sort = arena.term_sort(lhs);
    match arena.term(lhs).clone() {
        Term::Var { name, .. }
            if var_set.contains(name.as_str())
                && !crate::native::model::term_contains_var(arena, rhs, &name) =>
        {
            Some((name, rhs))
        }
        Term::Neg(a) => {
            let neg_rhs = arena.intern_term(Term::Neg(rhs), sort);
            try_solve_eq_for_bound_var(arena, a, neg_rhs, var_set)
        }
        Term::Add(args) if args.len() == 2 => {
            let (x, y) = (args[0], args[1]);
            // Try solving for a bound var in `x` (when `y` is independent), or vice versa.
            let sub_y = arena.intern_term(Term::Sub(vec![rhs, y]), sort);
            if let Some(res) = try_solve_eq_for_bound_var(arena, x, sub_y, var_set) {
                return Some(res);
            }
            let sub_x = arena.intern_term(Term::Sub(vec![rhs, x]), sort);
            try_solve_eq_for_bound_var(arena, y, sub_x, var_set)
        }
        Term::Sub(args) if args.len() == 2 => {
            let (x, y) = (args[0], args[1]);
            let add_y = arena.intern_term(Term::Add(vec![rhs, y]), sort);
            if let Some(res) = try_solve_eq_for_bound_var(arena, x, add_y, var_set) {
                return Some(res);
            }
            let x_sub_rhs = arena.intern_term(Term::Sub(vec![x, rhs]), sort);
            try_solve_eq_for_bound_var(arena, y, x_sub_rhs, var_set)
        }
        Term::Mul(args) if args.len() == 2 && sort == arena.int_sort => {
            let (x, y) = (args[0], args[1]);
            if let Term::IntConst(c) = arena.term(x).clone()
                && !c.is_zero()
            {
                let div_t = arena.intern_term(Term::IntDiv(rhs, x), arena.int_sort);
                return try_solve_eq_for_bound_var(arena, y, div_t, var_set);
            }
            if let Term::IntConst(c) = arena.term(y).clone()
                && !c.is_zero()
            {
                let div_t = arena.intern_term(Term::IntDiv(rhs, y), arena.int_sort);
                return try_solve_eq_for_bound_var(arena, x, div_t, var_set);
            }
            None
        }
        _ => None,
    }
}

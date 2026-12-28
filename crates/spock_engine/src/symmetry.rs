//! Symmetry (RFD0007): renaming the atoms of the model's symmetric types, and the least
//! renaming of a state in spock's order, which is the state's key in the seen set.
//!
//! The group is every combination of a permutation of each type in `symmetry`. A renaming
//! maps each atom of a permuted type through its permutation, re-sorts the sets and maps it
//! changes, and moves the slots of a map field with a slot per key from each key to its
//! renaming. The least renaming is found as TLC finds it: try each permutation, slot by slot,
//! and give up on one as soon as a slot is greater than the least found so far. The order is
//! spock's order on values ([`crate::order`]), never the store's ids, so the key doesn't
//! depend on which worker interned what. The single-worker compact
//! queue can also compare dictionary codes for permutations of slots
//! alone. That key is private to the queue and its fixed dictionary.

use std::cmp::Ordering;

use rustc_hash::FxHashMap;

use std::collections::HashSet;

use spock_ir::{BinOp, Builtin, Expr, ExprKind, Pattern, Program, Ty, Type, TypeDefKind, TypeId};

use crate::{
    hoist::Hoist,
    layout::Layout,
    order,
    rt::{Error, Heap},
    store::Kind,
    word::{Tag, Word},
};

/// The most renamings the engine tries for each state: 9!.
const MAX_RENAMINGS: usize = 362_880;
/// Cap on auto-inferred symmetry group size: 8! = 40,320.
const MAX_AUTO_RENAMINGS: usize = 40_320;

/// Type-driven inference of candidate symmetries. The quotient theorem in
/// `TypedTLA.symmetry_quotient_safety_iff` assumes equivariance. Here the order of
/// evaluation matters too: renaming a binder must not hide a demanded error.
/// Explicit symmetry declarations remain the model author's responsibility.
///
/// Only activates on pure safety models (no liveness/branching/past properties, no fairness,
/// no view, and not a probability model).
pub fn infer_symmetric_atom_types(program: &Program) -> Vec<TypeId> {
    let model = &program.model;
    if !model.properties.is_empty()
        || !model.fairness.is_empty()
        || model.view.is_some()
        || program.probability_model().unwrap_or(true)
    {
        return Vec::new();
    }
    let mut cands: Vec<(TypeId, usize)> = program
        .types
        .iter()
        .enumerate()
        .filter_map(|(i, def)| match &def.kind {
            TypeDefKind::Atoms(atoms) if atoms.len() >= 2 => {
                let id = TypeId(i as u32);
                (!model.symmetry.contains(&id)).then_some((id, atoms.len()))
            }
            _ => None,
        })
        .collect();
    if cands.is_empty() {
        return Vec::new();
    }

    let mut broken: HashSet<TypeId> = HashSet::new();
    let cand_set: HashSet<TypeId> = cands.iter().map(|(id, _)| *id).collect();

    // Helper: collect all candidate atom types transitively mentioned by `ty`.
    let mark_ty = |ty: Ty, broken: &mut HashSet<TypeId>| {
        let mut seen_ty: HashSet<Ty> = HashSet::new();
        let mut seen_def: HashSet<TypeId> = HashSet::new();
        let mut todo = vec![ty];
        while let Some(t) = todo.pop() {
            if !seen_ty.insert(t) {
                continue;
            }
            match program.ty(t) {
                Type::Bool
                | Type::Int
                | Type::Nat
                | Type::Range { .. }
                | Type::BitVec(_)
                | Type::Float(_)
                | Type::Rational
                | Type::Char
                | Type::String => {}
                Type::Set(e) | Type::Seq(e) => todo.push(*e),
                Type::Map(k, v) => {
                    todo.push(*k);
                    todo.push(*v);
                }
                Type::Tuple(ts) => todo.extend(ts.iter().copied()),
                Type::Def(id) => {
                    if cand_set.contains(id) {
                        broken.insert(*id);
                        continue;
                    }
                    if !seen_def.insert(*id) {
                        continue;
                    }
                    match &program.def(*id).kind {
                        TypeDefKind::Struct(fs) => todo.extend(fs.iter().map(|f| f.ty)),
                        TypeDefKind::Variant(cs) => {
                            for c in cs {
                                todo.extend(c.fields.iter().map(|f| f.ty));
                            }
                        }
                        TypeDefKind::Atoms(_) | TypeDefKind::Abstract => {}
                    }
                }
            }
        }
    };

    // 1. Any constant whose declared type mentions candidate `T` may pick a distinguished atom.
    for c in &program.consts {
        mark_ty(c.ty, &mut broken);
    }

    // 2. Walk every function and action body for symmetry-breaking operations:
    //    - Concrete atom literals / patterns (`Atom(T, _)`)
    //    - `Choose` over any domain whose element type mentions `T`
    //    - Ordering ops (`<`, `<=`, `>`, `>=`, `min`, `max`) on types mentioning `T`
    fn scan_pat(pat: &Pattern, cand_set: &HashSet<TypeId>, broken: &mut HashSet<TypeId>) {
        match pat {
            Pattern::Atom(ty, _) => {
                if cand_set.contains(ty) {
                    broken.insert(*ty);
                }
            }
            Pattern::Ctor(_, _, ps)
            | Pattern::Struct(_, ps)
            | Pattern::Tuple(ps)
            | Pattern::Or(ps) => {
                for p in ps {
                    scan_pat(p, cand_set, broken);
                }
            }
            Pattern::Wild
            | Pattern::Bind(_)
            | Pattern::Bool(_)
            | Pattern::Int(_)
            | Pattern::BitVec(_)
            | Pattern::Float(_)
            | Pattern::Rational(_)
            | Pattern::Char(_)
            | Pattern::Str(_) => {}
        }
    }

    let mut effects = Hoist::new(program);
    let mut enabled = HashSet::new();
    let mut scan_node = |node: &Expr, locals: &[spock_ir::Local], broken: &mut HashSet<TypeId>| {
        match &node.kind {
            ExprKind::Atom(ty, _) => {
                if cand_set.contains(ty) {
                    broken.insert(*ty);
                }
            }
            ExprKind::Match { arms, .. } => {
                for (pat, _) in arms {
                    scan_pat(pat, &cand_set, broken);
                }
            }
            // Short-circuiting can demand a different prefix after renaming.
            // Include later binder domains, which can depend on earlier binders.
            ExprKind::Quant { binders, .. } if effects.can_fail(node) => {
                for (id, _) in binders {
                    mark_ty(locals[id.index()].ty, broken);
                }
            }
            ExprKind::Enabled(action, _) => {
                enabled.insert(*action);
            }
            ExprKind::Choose { local, .. } => {
                if let Some(l) = locals.get(local.index()) {
                    mark_ty(l.ty, broken);
                }
            }
            ExprKind::Binary(BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge, a, b) => {
                mark_ty(a.ty, broken);
                mark_ty(b.ty, broken);
            }
            ExprKind::Builtin(Builtin::Min | Builtin::Max, args) => {
                for arg in args {
                    mark_ty(arg.ty, broken);
                }
            }
            _ => {}
        }
    };

    for f in &program.fns {
        f.body.visit(&mut |e| scan_node(e, &f.locals, &mut broken));
    }
    for a in &program.actions {
        a.body.visit(&mut |e| scan_node(e, &a.locals, &mut broken), &mut |_| {});
    }

    // `enabled` stops at the first yield. A choice in a bound action can
    // determine which successor reaches a partial guard in its caller.
    let mut pending: Vec<_> = enabled
        .into_iter()
        .filter(|id| effects.step_can_fail(&program.actions[id.index()].body))
        .collect();
    let mut seen = HashSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let action = &program.actions[id.index()];
        for step in action.body.nodes() {
            match step {
                spock_ir::Step::OneOf { local, .. } => {
                    mark_ty(action.locals[local.index()].ty, &mut broken);
                }
                spock_ir::Step::Bind { action, .. } => pending.push(*action),
                _ => {}
            }
        }
    }

    // Keep surviving candidates in ascending cardinality order within `MAX_AUTO_RENAMINGS`.
    cands.retain(|(id, _)| !broken.contains(id));
    cands.sort_by_key(|&(id, n)| (n, id.0));

    // Account for any explicit `model.symmetry` group size first.
    let mut group_size: usize = 1;
    for &id in &model.symmetry {
        if let TypeDefKind::Atoms(atoms) = &program.def(id).kind {
            for k in 2..=atoms.len() {
                group_size = group_size.saturating_mul(k);
            }
        }
    }
    let mut out = Vec::new();
    for (id, n) in cands {
        let next = (2..=n)
            .try_fold(group_size, |acc, k| acc.checked_mul(k).filter(|&v| v <= MAX_AUTO_RENAMINGS));
        if let Some(next_size) = next {
            group_size = next_size;
            out.push(id);
        }
    }
    out.sort_by_key(|id| id.0);
    out
}

/// A renaming: for each type, by id, the new index of each of its atoms, if it is permuted.
struct Perm {
    atoms: Vec<Option<Vec<u32>>>,
}

impl Perm {
    fn atom(&self, w: Word) -> Word {
        match &self.atoms[w.type_id() as usize] {
            Some(to) => Word::atom(w.type_id(), to[w.index() as usize]),
            None => w,
        }
    }
}

/// A model's symmetry: its renamings, and where they act on the state.
pub(crate) struct Symmetry {
    /// Every renaming but the identity.
    perms: Vec<Perm>,
    /// For each slot, whether its values can hold a permuted atom.
    renamed: Vec<bool>,
    /// For each renaming, the slot each slot's value comes from: itself, except in a map
    /// field with a slot per key whose keys are renamed.
    sources: Vec<Vec<u32>>,
    /// Slots that never change under any renaming (`!renamed[s]` and `sources[k][s] == s`).
    invariant_slots: Vec<u32>,
    /// Remaining slots ordered cheapest-first (scalar map slots -> atoms -> non-renamed -> compound).
    varying_slots: Vec<u32>,
    /// Number of leading `varying_slots` that need no renamed Set/Map sorting (cost <= 3),
    /// compared in Pass 1 via zero-intern `cmp_renamed` without touching `Store::intern`.
    prefix_len: usize,
    /// `varying_renamed[i] == renamed[varying_slots[i]]`.
    varying_renamed: Vec<bool>,
    /// For each renaming `k`, `varying_sources[k][i] == sources[k][varying_slots[i]]`.
    varying_sources: Vec<Vec<u32>>,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
/// A permutation action on slots alone. With no renamed values the
/// dictionary codes have the same equality classes as the original words.
#[derive(Clone, Copy)]
pub(crate) struct SlotOrder<'a> {
    identity: &'a [u32],
    sources: &'a [Vec<u32>],
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl Symmetry {
    pub(crate) fn slot_order(&self) -> Option<SlotOrder<'_>> {
        (!self.renamed.iter().any(|v| *v))
            .then_some(SlotOrder { identity: &self.varying_slots, sources: &self.varying_sources })
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
impl SlotOrder<'_> {
    /// Any fixed total order selects one key per orbit. Compare only
    /// changing slots, then copy the winning permutation. The concrete
    /// state stays in discovery order regardless of which key wins.
    #[inline]
    pub(crate) fn canonical(self, state: &[u16], dst: &mut [u16]) {
        let mut best = self.identity;
        for p in self.sources {
            for (&a, &b) in p.iter().zip(best) {
                let x = state[a as usize];
                let y = state[b as usize];
                if x != y {
                    if x < y {
                        best = p;
                    }
                    break;
                }
            }
        }
        dst.copy_from_slice(state);
        for (&at, &from) in self.identity.iter().zip(best) {
            dst[at as usize] = state[from as usize];
        }
    }
}
impl Symmetry {
    /// The symmetry of `program`'s model, whose state is laid out by `layout`, if it has
    /// one. `consts` are the constants' values: each must be the same under every renaming.
    /// When `auto_symmetry` is `true`, statically inferred equivariant atom types
    /// (`infer_symmetric_atom_types`) are included automatically.
    pub(crate) fn new(
        program: &Program,
        layout: &Layout,
        heap: &mut Heap,
        consts: &[Word],
        auto_symmetry: bool,
    ) -> Result<Option<Symmetry>, Error> {
        let model = &program.model;
        let auto_types =
            if auto_symmetry { infer_symmetric_atom_types(program) } else { Vec::new() };
        if model.symmetry.is_empty() && auto_types.is_empty() {
            return Ok(None);
        }
        let mut sizes = vec![None; program.types.len()];
        for id in model.symmetry.iter().chain(&auto_types) {
            let TypeDefKind::Atoms(atoms) = &program.def(*id).kind else {
                unreachable!("spock_ir validates that symmetry lists atom types");
            };
            // An atom type with fewer than two atoms has only the identity permutation:
            // keep it out of `sizes` so fields mentioning only it stay invariant.
            if atoms.len() >= 2 {
                sizes[id.index()] = Some(atoms.len());
            }
        }
        if sizes.iter().all(Option::is_none) {
            return Ok(None);
        }
        let count = sizes.iter().flatten().try_fold(1usize, |n, size| {
            (1..=*size).try_fold(n, |n, k| n.checked_mul(k).filter(|n| *n <= MAX_RENAMINGS))
        });
        let Some(count) = count else {
            let message = format!(
                "the symmetry has more than {MAX_RENAMINGS} renamings, more than the engine tries"
            );
            return Err(Error::new(message).at(model.span));
        };
        let mentions = Mentions::new(program, &sizes);
        let generators = generators(&sizes);
        let mut renamer = Renamer::default();
        for (c, value) in program.consts.iter().zip(consts) {
            if !mentions.ty(program, c.ty) {
                continue;
            }
            let changed = generators.iter().any(|g| renamer.value(heap, g, None, *value) != *value);
            if changed {
                let names: Vec<&str> =
                    model.symmetry.iter().map(|id| &*program.def(*id).name).collect();
                let message = format!(
                    "symmetry over {}, but the constant {} isn't the same when its atoms are \
                     renamed",
                    names.join(" and "),
                    c.name
                );
                return Err(Error::new(message).at(c.span));
            }
        }
        // A model without state variables has one state, which no renaming changes.
        if layout.slots == 0 {
            return Ok(None);
        }
        let perms: Vec<Perm> = group(&sizes).filter(|p| !is_identity(p)).collect();
        debug_assert_eq!(perms.len() + 1, count);
        let fields = program.state_fields();
        let mut renamed = vec![false; layout.slots];
        let mut sources: Vec<Vec<u32>> =
            perms.iter().map(|_| (0..layout.slots as u32).collect()).collect();
        let mut slot_cost = vec![3u8; layout.slots];
        for (i, field) in fields.iter().enumerate() {
            let f = layout.fields[i];
            let slots = f.slot as usize..f.slot as usize + layout.width(i);
            let (keys, values, val_ty) = match (program.ty(field.ty), f.keys) {
                (Type::Map(k, v), Some(_)) => {
                    (mentions.ty(program, *k), mentions.ty(program, *v), *v)
                }
                _ => (false, mentions.ty(program, field.ty), field.ty),
            };
            renamed[slots.clone()].fill(values);
            let cost = match (values, program.ty(val_ty)) {
                (
                    false,
                    Type::Bool
                    | Type::Int
                    | Type::Nat
                    | Type::Range { .. }
                    | Type::BitVec(_)
                    | Type::Float(_)
                    | Type::Rational
                    | Type::Char
                    | Type::String,
                ) => 0,
                (true, Type::Def(id)) if matches!(program.def(*id).kind, TypeDefKind::Atoms(_)) => {
                    1
                }
                (false, _) => 2,
                (true, _) => {
                    let mut seen_defs = vec![false; program.types.len()];
                    if has_renamed_set_or_map(program, &mentions, val_ty, &mut seen_defs) {
                        4
                    } else {
                        3
                    }
                }
            };
            slot_cost[slots.clone()].fill(cost);
            let Some(domain) = f.keys.filter(|_| keys) else { continue };
            let domain = &layout.domains[domain as usize];
            for (perm, sources) in perms.iter().zip(&mut sources) {
                for (k, key) in domain.keys.iter().enumerate() {
                    let to = renamer.value(heap, perm, None, *key);
                    let to = domain.index(heap.store, to).expect("a renamed key is a key");
                    sources[slots.start + to] = (slots.start + k) as u32;
                }
            }
        }
        let mut invariant_slots = Vec::new();
        let mut varying_slots = Vec::new();
        for s in 0..layout.slots {
            let invariant = !renamed[s] && sources.iter().all(|src| src[s] == s as u32);
            if invariant {
                invariant_slots.push(s as u32);
            } else {
                varying_slots.push(s as u32);
            }
        }
        varying_slots.sort_by_key(|&s| (slot_cost[s as usize], s));
        let prefix_len = varying_slots.iter().take_while(|&&s| slot_cost[s as usize] <= 3).count();
        let varying_renamed: Vec<bool> =
            varying_slots.iter().map(|&s| renamed[s as usize]).collect();
        let varying_sources: Vec<Vec<u32>> = sources
            .iter()
            .map(|src| varying_slots.iter().map(|&s| src[s as usize]).collect())
            .collect();
        Ok(Some(Symmetry {
            perms,
            renamed,
            sources,
            invariant_slots,
            varying_slots,
            prefix_len,
            varying_renamed,
            varying_sources,
        }))
    }
}

/// Which types can hold an atom of a permuted type.
pub(crate) struct Mentions {
    /// By type id.
    defs: Vec<bool>,
}

impl Mentions {
    /// Which types can hold an atom of a type the model's symmetry permutes; `None` without
    /// a symmetry.
    pub(crate) fn of_model(program: &Program) -> Option<Mentions> {
        let model = &program.model;
        if model.symmetry.is_empty() {
            return None;
        }
        let mut sizes = vec![None; program.types.len()];
        for id in &model.symmetry {
            if let TypeDefKind::Atoms(atoms) = &program.def(*id).kind {
                sizes[id.index()] = Some(atoms.len());
            }
        }
        Some(Mentions::new(program, &sizes))
    }

    fn new(program: &Program, sizes: &[Option<usize>]) -> Mentions {
        let mut m = Mentions { defs: sizes.iter().map(Option::is_some).collect() };
        // Types refer to each other and to themselves, so this grows until nothing changes.
        loop {
            let mut changed = false;
            for (i, def) in program.types.iter().enumerate() {
                let tys: Vec<Ty> = match &def.kind {
                    TypeDefKind::Atoms(_) | TypeDefKind::Abstract => continue,
                    TypeDefKind::Struct(fields) => fields.iter().map(|f| f.ty).collect(),
                    TypeDefKind::Variant(ctors) => {
                        ctors.iter().flat_map(|c| c.fields.iter().map(|f| f.ty)).collect()
                    }
                };
                if !m.defs[i] && tys.iter().any(|ty| m.ty(program, *ty)) {
                    m.defs[i] = true;
                    changed = true;
                }
            }
            if !changed {
                return m;
            }
        }
    }

    pub(crate) fn ty(&self, program: &Program, ty: Ty) -> bool {
        match program.ty(ty) {
            Type::Bool
            | Type::Int
            | Type::Nat
            | Type::Range { .. }
            | Type::BitVec(_)
            | Type::Float(_)
            | Type::Rational
            | Type::Char
            | Type::String => false,
            Type::Def(id) => self.defs[id.index()],
            Type::Set(t) | Type::Seq(t) => self.ty(program, *t),
            Type::Map(k, v) => self.ty(program, *k) || self.ty(program, *v),
            Type::Tuple(items) => items.iter().any(|t| self.ty(program, *t)),
        }
    }
}

/// Whether values of `ty` can contain a `Set` or `Map` whose elements/keys/values hold a
/// permuted atom (which would require re-sorting under renaming).
fn has_renamed_set_or_map(
    program: &Program,
    mentions: &Mentions,
    ty: Ty,
    seen_defs: &mut [bool],
) -> bool {
    let _ = mentions;
    match program.ty(ty) {
        Type::Bool
        | Type::Int
        | Type::Nat
        | Type::Range { .. }
        | Type::BitVec(_)
        | Type::Float(_)
        | Type::Rational
        | Type::Char
        | Type::String => false,
        Type::Set(_) | Type::Map(_, _) => true,
        Type::Seq(t) => has_renamed_set_or_map(program, mentions, *t, seen_defs),
        Type::Tuple(items) => {
            items.iter().any(|t| has_renamed_set_or_map(program, mentions, *t, seen_defs))
        }
        Type::Def(id) => {
            let idx = id.index();
            if seen_defs[idx] {
                return false;
            }
            seen_defs[idx] = true;
            let res = match &program.def(*id).kind {
                TypeDefKind::Atoms(_) | TypeDefKind::Abstract => false,
                TypeDefKind::Struct(fields) => fields
                    .iter()
                    .any(|f| has_renamed_set_or_map(program, mentions, f.ty, seen_defs)),
                TypeDefKind::Variant(ctors) => ctors.iter().any(|c| {
                    c.fields
                        .iter()
                        .any(|f| has_renamed_set_or_map(program, mentions, f.ty, seen_defs))
                }),
            };
            seen_defs[idx] = false;
            res
        }
    }
}

/// Zero-intern comparison of `rename(pa, a)` vs `rename(pb, b)` in Spock's canonical order.
/// Returns `None` only when two same-length `Set` or `Map` values require re-sorting under
/// renaming; handles all scalars, atoms, structs/variants (`Data`), `Tuple`, and `Seq`
/// without allocating or interning into `Store`.
fn cmp_renamed(
    store: &crate::store::Store,
    pa: Option<&Perm>,
    a: Word,
    pb: Option<&Perm>,
    b: Word,
) -> Option<Ordering> {
    let rename_imm = |perm: Option<&Perm>, w: Word| -> Word {
        let Some(p) = perm else {
            return w;
        };
        match w.tag() {
            Tag::Atom => p.atom(w),
            Tag::SmallAtomSet => {
                let ty = w.type_id();
                let Some(Some(pm)) = p.atoms.get(ty as usize) else {
                    return w;
                };
                let mut mask = w.raw() as u32;
                let mut out = 0u32;
                while mask != 0 {
                    let idx = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    out |= 1u32 << pm[idx];
                }
                Word::small_atom_set(ty, out)
            }
            Tag::SmallCtor1 => {
                let pay = w.small_ctor1_payload();
                if pay.tag() == Tag::Atom {
                    let ren = p.atom(pay);
                    if ren != pay {
                        return Word::try_small_ctor1(w.small_ctor1_ctor(), ren)
                            .expect("renamed atom fits SmallCtor1");
                    }
                }
                w
            }
            _ => w,
        }
    };
    let a = rename_imm(pa, a);
    let b = rename_imm(pb, b);
    if a == b && (!a.is_compound() || (pa.is_none() && pb.is_none())) {
        return Some(Ordering::Equal);
    }
    if !a.is_compound() && !b.is_compound() {
        return Some(order::cmp(store, a, b));
    }
    match (a.tag(), b.tag()) {
        (Tag::Ctor | Tag::SmallCtor1 | Tag::Data, Tag::Ctor | Tag::SmallCtor1 | Tag::Data) => {
            let ((ca, fa_buf), (cb, fb_buf)) = (order::data_of(store, a), order::data_of(store, b));
            let (fa, fb) = (fa_buf.as_slice(), fb_buf.as_slice());
            let o = ca.raw().cmp(&cb.raw());
            if o.is_ne() {
                return Some(o);
            }
            for (&xa, &xb) in fa.iter().zip(fb) {
                let o = cmp_renamed(store, pa, xa, pb, xb)?;
                if o.is_ne() {
                    return Some(o);
                }
            }
            Some(fa.len().cmp(&fb.len()))
        }
        (Tag::Tuple, Tag::Tuple) => {
            let (xa, xb) = (store.words(a), store.words(b));
            for (&va, &vb) in xa.iter().zip(xb) {
                let o = cmp_renamed(store, pa, va, pb, vb)?;
                if o.is_ne() {
                    return Some(o);
                }
            }
            Some(xa.len().cmp(&xb.len()))
        }
        (Tag::Seq, Tag::Seq) => {
            let (xa, xb) = (store.words(a), store.words(b));
            let o = xa.len().cmp(&xb.len());
            if o.is_ne() {
                return Some(o);
            }
            for (&va, &vb) in xa.iter().zip(xb) {
                let o = cmp_renamed(store, pa, va, pb, vb)?;
                if o.is_ne() {
                    return Some(o);
                }
            }
            Some(Ordering::Equal)
        }
        (
            Tag::Set | Tag::SmallIntSet | Tag::SmallAtomSet | Tag::SmallCtorSet,
            Tag::Set | Tag::SmallIntSet | Tag::SmallAtomSet | Tag::SmallCtorSet,
        ) => {
            let len_of = |w: Word| {
                w.small_set_parts()
                    .map_or_else(|| store.words(w).len(), |(m, _, _)| m.count_ones() as usize)
            };
            let (la, lb) = (len_of(a), len_of(b));
            let o = la.cmp(&lb);
            if o.is_ne() {
                return Some(o);
            }
            if la == 0 {
                return Some(Ordering::Equal);
            }
            if (pa.is_none() && pb.is_none())
                || (matches!(a.tag(), Tag::SmallIntSet | Tag::SmallCtorSet)
                    && matches!(b.tag(), Tag::SmallIntSet | Tag::SmallCtorSet))
            {
                return Some(order::cmp(store, a, b));
            }
            None
        }
        (Tag::Map, Tag::Map) => {
            let (xa, xb) = (store.words(a), store.words(b));
            let o = xa.len().cmp(&xb.len());
            if o.is_ne() {
                return Some(o);
            }
            if xa.is_empty() {
                return Some(Ordering::Equal);
            }
            if pa.is_none() && pb.is_none() {
                return Some(order::cmp(store, a, b));
            }
            None
        }
        // Big, BitVec, Float, Rational, String, or mismatched tags: renaming never changes them.
        _ => Some(order::cmp(store, a, b)),
    }
}

/// Every element of the group: each combination of a permutation of each permuted type, the
/// identity first.
fn group(sizes: &[Option<usize>]) -> impl Iterator<Item = Perm> + '_ {
    let types: Vec<(usize, usize)> =
        sizes.iter().enumerate().filter_map(|(t, n)| n.map(|n| (t, n))).collect();
    let each: Vec<Vec<Vec<u32>>> = types.iter().map(|(_, n)| permutations(*n)).collect();
    let total: usize = each.iter().map(Vec::len).product();
    (0..total).map(move |mut k| {
        let mut atoms = vec![None; sizes.len()];
        for ((t, _), perms) in types.iter().zip(&each) {
            atoms[*t] = Some(perms[k % perms.len()].clone());
            k /= perms.len();
        }
        Perm { atoms }
    })
}

/// Every permutation of `0..n`, the identity first, in lexicographic order.
fn permutations(n: usize) -> Vec<Vec<u32>> {
    let mut p: Vec<u32> = (0..n as u32).collect();
    let mut all = vec![p.clone()];
    // The next permutation in lexicographic order, until the last.
    loop {
        let Some(i) = (1..n).rev().find(|&i| p[i - 1] < p[i]) else { return all };
        let j = (i..n).rev().find(|&j| p[j] > p[i - 1]).expect("a larger element");
        p.swap(i - 1, j);
        p[i..].reverse();
        all.push(p.clone());
    }
}

fn is_identity(p: &Perm) -> bool {
    p.atoms.iter().flatten().all(|to| to.iter().enumerate().all(|(i, j)| i as u32 == *j))
}

/// Renamings that generate the group: for each permuted type of two atoms or more, a swap of
/// its first two and a rotation of all of them.
fn generators(sizes: &[Option<usize>]) -> Vec<Perm> {
    let identity: Vec<Option<Vec<u32>>> = sizes.iter().map(|_| None).collect();
    let mut gens = Vec::new();
    for (t, n) in sizes.iter().enumerate() {
        let Some(n) = *n else { continue };
        if n < 2 {
            continue;
        }
        let mut swap: Vec<u32> = (0..n as u32).collect();
        swap.swap(0, 1);
        let rotate: Vec<u32> = (0..n as u32).map(|i| (i + 1) % n as u32).collect();
        for to in [swap, rotate] {
            let mut atoms = identity.clone();
            atoms[t] = Some(to);
            gens.push(Perm { atoms });
        }
    }
    gens
}

/// A worker's renaming of states: its cache of renamed values, and room for two states.
#[derive(Default)]
pub(crate) struct Renamer {
    /// Renamed compound values, indexed by permutation index `k`.
    cache: Vec<FxHashMap<Word, Word>>,
    cache_entries: usize,
    best: Vec<Word>,
    candidate: Vec<Word>,
    /// Permutations tied for the minimum after the scalar/atom prefix pass (`usize::MAX` = identity).
    min_perms: Vec<usize>,
    /// Reusable stack scratch buffers for zero-allocation recursive renaming.
    scratch: Vec<Word>,
    pairs: Vec<(Word, Word)>,
}

/// Cached renamings a worker keeps before it starts over.
const CACHE_MAX: usize = 1 << 20;

impl Renamer {
    /// The least renaming of `state` in spock's order: the state's key.
    ///
    /// When `keep_slot_order` is `false` (no `view`), slots are ordered cheapest-first and
    /// permutation-invariant slots are skipped in the comparison loop; the returned tuple is
    /// still a canonical orbit key of `state.len()` words.
    pub(crate) fn key(
        &mut self,
        sym: &Symmetry,
        heap: &mut Heap,
        state: &[Word],
        keep_slot_order: bool,
    ) -> &[Word] {
        if self.cache_entries > CACHE_MAX {
            for m in &mut self.cache {
                m.clear();
            }
            self.cache_entries = 0;
        }
        if self.cache.len() < sym.perms.len() {
            self.cache.resize_with(sym.perms.len(), FxHashMap::default);
        }
        if keep_slot_order {
            return self.key_slot_order(sym, heap, state);
        }
        self.best.clear();
        for &s in &sym.invariant_slots {
            self.best.push(state[s as usize]);
        }
        let inv_len = self.best.len();
        let prefix = sym.prefix_len;
        let varying_len = sym.varying_slots.len();
        if prefix == 0 {
            for &s in &sym.varying_slots {
                self.best.push(state[s as usize]);
            }
            for (k, perm) in sym.perms.iter().enumerate() {
                let sources = &sym.varying_sources[k];
                let mut order = Ordering::Equal;
                self.candidate.clear();
                for (j, (&src, &renamed)) in sources.iter().zip(&sym.varying_renamed).enumerate() {
                    let w = state[src as usize];
                    let w = if renamed { self.value(heap, perm, Some(k), w) } else { w };
                    let b = self.best[inv_len + j];
                    if order == Ordering::Equal && w != b {
                        order = order::cmp(heap.store, w, b);
                        if order == Ordering::Greater {
                            break;
                        }
                    }
                    self.candidate.push(w);
                }
                if order == Ordering::Less {
                    self.best[inv_len..].copy_from_slice(&self.candidate);
                }
            }
            return &self.best;
        }
        // Pass 1: filter permutations across all scalar + structural slots via zero-intern
        // `cmp_renamed` (zero `Store::intern`, zero `Renamer::value`, zero `candidate` pushes).
        let mut best_perm = usize::MAX; // identity
        let has_suffix = prefix < varying_len;
        if has_suffix {
            self.min_perms.clear();
            self.min_perms.push(usize::MAX);
        }
        for (k, perm_k) in sym.perms.iter().enumerate() {
            let src_k = &sym.varying_sources[k];
            let (perm_b, src_b): (Option<&Perm>, &[u32]) = if best_perm == usize::MAX {
                (None, &sym.varying_slots)
            } else {
                (Some(&sym.perms[best_perm]), &sym.varying_sources[best_perm])
            };
            let mut order = Ordering::Equal;
            for j in 0..prefix {
                let wk = state[src_k[j] as usize];
                let wb = state[src_b[j] as usize];
                if !sym.varying_renamed[j] {
                    if wk != wb {
                        order = order::cmp(heap.store, wk, wb);
                        break;
                    }
                } else {
                    let o = cmp_renamed(heap.store, Some(perm_k), wk, perm_b, wb)
                        .expect("prefix slot has no renamed set/map");
                    if o.is_ne() {
                        order = o;
                        break;
                    }
                }
            }
            match order {
                Ordering::Greater => {}
                Ordering::Equal => {
                    if has_suffix {
                        self.min_perms.push(k);
                    }
                }
                Ordering::Less => {
                    best_perm = k;
                    if has_suffix {
                        self.min_perms.clear();
                        self.min_perms.push(k);
                    }
                }
            }
        }
        // Materialize the winning prefix ONCE (0 `Renamer::value` calls if identity won!).
        if best_perm == usize::MAX {
            for &s in &sym.varying_slots[..prefix] {
                self.best.push(state[s as usize]);
            }
        } else {
            let perm = &sym.perms[best_perm];
            let sources = &sym.varying_sources[best_perm];
            for j in 0..prefix {
                let w = state[sources[j] as usize];
                let w = if sym.varying_renamed[j] {
                    self.value(heap, perm, Some(best_perm), w)
                } else {
                    w
                };
                self.best.push(w);
            }
        }
        if !has_suffix {
            return &self.best;
        }
        // Pass 2: evaluate renamed Set/Map suffix ONLY for the surviving `min_perms` (usually 1!).
        let first = self.min_perms[0];
        if first == usize::MAX {
            for &s in &sym.varying_slots[prefix..] {
                self.best.push(state[s as usize]);
            }
        } else {
            let perm = &sym.perms[first];
            let sources = &sym.varying_sources[first];
            for j in prefix..varying_len {
                let w = state[sources[j] as usize];
                let w =
                    if sym.varying_renamed[j] { self.value(heap, perm, Some(first), w) } else { w };
                self.best.push(w);
            }
        }
        for idx in 1..self.min_perms.len() {
            let k = self.min_perms[idx];
            let perm = &sym.perms[k];
            let sources = &sym.varying_sources[k];
            let mut order = Ordering::Equal;
            self.candidate.clear();
            for j in prefix..varying_len {
                let w = state[sources[j] as usize];
                let w = if sym.varying_renamed[j] { self.value(heap, perm, Some(k), w) } else { w };
                let b = self.best[inv_len + j];
                if order == Ordering::Equal && w != b {
                    order = order::cmp(heap.store, w, b);
                    if order == Ordering::Greater {
                        break;
                    }
                }
                self.candidate.push(w);
            }
            if order == Ordering::Less {
                self.best[inv_len + prefix..].copy_from_slice(&self.candidate);
            }
        }
        &self.best
    }

    fn key_slot_order(&mut self, sym: &Symmetry, heap: &mut Heap, state: &[Word]) -> &[Word] {
        self.best.clear();
        self.best.extend_from_slice(state);
        for (k, perm) in sym.perms.iter().enumerate() {
            let sources = &sym.sources[k];
            let mut order = Ordering::Equal;
            self.candidate.clear();
            for (j, renamed) in sym.renamed.iter().enumerate() {
                let w = state[sources[j] as usize];
                let w = if *renamed { self.value(heap, perm, Some(k), w) } else { w };
                if order == Ordering::Equal && w != self.best[j] {
                    order = order::cmp(heap.store, w, self.best[j]);
                    if order == Ordering::Greater {
                        break;
                    }
                }
                self.candidate.push(w);
            }
            if order == Ordering::Less {
                std::mem::swap(&mut self.best, &mut self.candidate);
            }
        }
        &self.best
    }

    /// `w` with its atoms renamed by `perm`, cached under `k` if it has one. A value's atoms
    /// carry their type, so the value says what to rename.
    fn value(&mut self, heap: &mut Heap, perm: &Perm, k: Option<usize>, w: Word) -> Word {
        match w.tag() {
            Tag::Bool
            | Tag::Int
            | Tag::Big
            | Tag::Ctor
            | Tag::BitVec
            | Tag::Float
            | Tag::Rational
            | Tag::SmallRat
            | Tag::SmallIntSet
            | Tag::SmallCtorSet
            | Tag::Char
            | Tag::String => return w,
            Tag::Atom => return perm.atom(w),
            Tag::SmallCtor1 => {
                let pay = w.small_ctor1_payload();
                if pay.tag() == Tag::Atom {
                    let ren = perm.atom(pay);
                    if ren != pay {
                        return Word::try_small_ctor1(w.small_ctor1_ctor(), ren)
                            .expect("renamed atom fits SmallCtor1");
                    }
                }
                return w;
            }
            Tag::SmallAtomSet => {
                let ty = w.type_id();
                let Some(Some(p)) = perm.atoms.get(ty as usize) else {
                    return w;
                };
                let mut mask = w.raw() as u32;
                let mut out = 0u32;
                while mask != 0 {
                    let idx = mask.trailing_zeros() as usize;
                    mask &= mask - 1;
                    out |= 1u32 << p[idx];
                }
                return Word::small_atom_set(ty, out);
            }
            _ => {}
        }
        if let Some(k) = k
            && let Some(&renamed) = self.cache[k].get(&w)
        {
            return renamed;
        }
        let base = self.scratch.len();
        let orig_words = heap.store.words(w);
        let len = orig_words.len();
        self.scratch.extend_from_slice(orig_words);
        // A constructor's first word is its `Ctor` word, which renaming leaves alone.
        let start = usize::from(w.tag() == Tag::Data);
        let mut changed = false;
        let mut keys_changed = false;
        for i in start..len {
            let orig = self.scratch[base + i];
            let ren = self.value(heap, perm, k, orig);
            if ren != orig {
                self.scratch[base + i] = ren;
                changed = true;
                if (i - start) & 1 == 0 {
                    keys_changed = true;
                }
            }
        }
        let renamed = if !changed {
            w
        } else {
            match w.tag() {
                Tag::Data => heap.intern_raw(Kind::Data, &self.scratch[base..base + len]),
                Tag::Tuple => heap.intern_raw(Kind::Tuple, &self.scratch[base..base + len]),
                Tag::Seq => heap.intern_raw(Kind::Seq, &self.scratch[base..base + len]),
                Tag::Set => {
                    let store = heap.store;
                    self.scratch[base..base + len]
                        .sort_unstable_by(|a, b| order::cmp(store, *a, *b));
                    Word::try_small_set(&self.scratch[base..base + len]).unwrap_or_else(|| {
                        heap.intern_raw(Kind::Set, &self.scratch[base..base + len])
                    })
                }
                Tag::Map => {
                    if !keys_changed {
                        heap.intern_raw(Kind::Map, &self.scratch[base..base + len])
                    } else {
                        let pbase = self.pairs.len();
                        for &[mk, mv] in self.scratch[base..base + len].as_chunks::<2>().0 {
                            self.pairs.push((mk, mv));
                        }
                        let store = heap.store;
                        self.pairs[pbase..].sort_unstable_by(|a, b| order::cmp(store, a.0, b.0));
                        let mut idx = base;
                        for &(mk, mv) in &self.pairs[pbase..] {
                            self.scratch[idx] = mk;
                            self.scratch[idx + 1] = mv;
                            idx += 2;
                        }
                        self.pairs.truncate(pbase);
                        heap.intern_raw(Kind::Map, &self.scratch[base..base + len])
                    }
                }
                Tag::Bool
                | Tag::Int
                | Tag::Big
                | Tag::Ctor
                | Tag::Atom
                | Tag::BitVec
                | Tag::Float
                | Tag::Rational
                | Tag::SmallRat
                | Tag::SmallCtor1
                | Tag::SmallIntSet
                | Tag::SmallAtomSet
                | Tag::SmallCtorSet
                | Tag::Char
                | Tag::String => unreachable!(),
            }
        };
        self.scratch.truncate(base);
        if let Some(k) = k {
            self.cache[k].insert(w, renamed);
            self.cache_entries += 1;
        }
        renamed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permutations_are_all_there_once_identity_first() {
        let all = permutations(4);
        assert_eq!(all.len(), 24);
        assert_eq!(all[0], [0, 1, 2, 3]);
        let mut sorted = all.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 24);
        assert_eq!(permutations(1), [vec![0]]);
        assert_eq!(permutations(0), [Vec::<u32>::new()]);
    }

    #[test]
    fn the_group_is_the_product_of_each_types_permutations() {
        let sizes = [Some(3), None, Some(2)];
        let all: Vec<Perm> = group(&sizes).collect();
        assert_eq!(all.len(), 12);
        assert!(is_identity(&all[0]));
        assert_eq!(all.iter().filter(|p| is_identity(p)).count(), 1);
        assert!(all.iter().all(|p| p.atoms[1].is_none()));
        let mut seen: Vec<_> =
            all.iter().map(|p| (p.atoms[0].clone(), p.atoms[2].clone())).collect();
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 12);
    }

    #[test]
    fn generators_swap_and_rotate_each_type() {
        let gens = generators(&[Some(3), Some(1), Some(2)]);
        let to: Vec<_> = gens.iter().map(|g| g.atoms.clone()).collect();
        assert_eq!(
            to,
            [
                vec![Some(vec![1, 0, 2]), None, None],
                vec![Some(vec![1, 2, 0]), None, None],
                vec![None, None, Some(vec![1, 0])],
                vec![None, None, Some(vec![1, 0])],
            ]
        );
    }

    fn build_symmetry(source: &str, model: &str) -> Option<Symmetry> {
        let program = spock_types::load("test.spock", source, Some(model))
            .unwrap_or_else(|d| panic!("{}", d.render("test.spock", source)));
        let store = crate::store::Store::new(10, 1);
        let mut heap = Heap::new(store.writer(0));
        let compiled =
            crate::compile::compile(&program, &[], &[], &mut heap, crate::Backend::Vm, false, None)
                .unwrap_or_else(|e| panic!("compile failed: {}", e.message));
        Symmetry::new(&program, &compiled.code.layout, &mut heap, &compiled.consts, false)
            .unwrap_or_else(|e| panic!("symmetry failed: {}", e.message))
    }

    #[test]
    fn singleton_symmetry_types_match_omitting_them_on_multi_paxos_small() {
        let spec_path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../specs/multi_paxos.spock");
        let replica_only = std::fs::read_to_string(&spec_path).expect("read multi_paxos.spock");
        let with_singletons =
            replica_only.replacen("symmetry = [Replica];", "symmetry = [Replica, Write, Read];", 1);
        assert_ne!(with_singletons, replica_only, "multi_paxos small symmetry line changed");

        let sym_all = build_symmetry(&with_singletons, "small").expect("small has symmetry");
        let sym_rep = build_symmetry(&replica_only, "small").expect("replica-only has symmetry");

        let atoms_of = |s: &Symmetry| -> Vec<Vec<Option<Vec<u32>>>> {
            s.perms.iter().map(|p| p.atoms.clone()).collect()
        };
        assert_eq!(atoms_of(&sym_all), atoms_of(&sym_rep));
        assert_eq!(sym_all.renamed, sym_rep.renamed);
        assert_eq!(sym_all.sources, sym_rep.sources);
        assert_eq!(sym_all.invariant_slots, sym_rep.invariant_slots);
        assert_eq!(sym_all.varying_slots, sym_rep.varying_slots);
        assert_eq!(sym_all.prefix_len, sym_rep.prefix_len);
        assert_eq!(sym_all.varying_renamed, sym_rep.varying_renamed);
        assert_eq!(sym_all.varying_sources, sym_rep.varying_sources);
    }

    #[test]
    fn symmetry_with_only_singletons_is_none() {
        let source = "
            type Write;
            struct State { pending: Seq<Write> }
            impl State {
                action init() -> State { State { pending: [] } }
                action next(self) -> State { self }
            }
            model m {
                type Write = {w1};
                init = State::init;
                next = State::next;
                symmetry = [Write];
            }
        ";
        assert!(build_symmetry(source, "m").is_none());
    }
}

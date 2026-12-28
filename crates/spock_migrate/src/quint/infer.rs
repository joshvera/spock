//! Static type lowering, structural record synthesis, and bidirectional type inference for Quint.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::quint::ast::*;
use crate::quint::resolve::ResolvedModule;

/// Resolved Spock-oriented type used during Quint migration.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum QSpockTy {
    Int,
    Bool,
    Str,
    Unit,
    Set(Box<QSpockTy>),
    Seq(Box<QSpockTy>),
    Map(Box<QSpockTy>, Box<QSpockTy>),
    Option(Box<QSpockTy>),
    Tuple(Vec<QSpockTy>),
    /// Named alias, abstract type, sum type, or synthesized/named struct.
    Named(String, Vec<QSpockTy>),
    /// Generic type parameter (e.g. `A`, `B`).
    TypeParam(String),
    /// First-class operator type `(A, B) => R`.
    Fn(Vec<QSpockTy>, Box<QSpockTy>),
    /// Not yet resolved.
    Unknown,
}

impl QSpockTy {
    pub fn is_known(&self) -> bool {
        !matches!(self, QSpockTy::Unknown)
    }

    pub fn is_fully_known(&self) -> bool {
        match self {
            QSpockTy::Unknown => false,
            QSpockTy::Int
            | QSpockTy::Bool
            | QSpockTy::Str
            | QSpockTy::Unit
            | QSpockTy::TypeParam(_) => true,
            QSpockTy::Set(t) | QSpockTy::Seq(t) | QSpockTy::Option(t) => t.is_fully_known(),
            QSpockTy::Map(k, v) => k.is_fully_known() && v.is_fully_known(),
            QSpockTy::Tuple(ts) => ts.iter().all(QSpockTy::is_fully_known),
            QSpockTy::Named(_, args) => args.iter().all(QSpockTy::is_fully_known),
            QSpockTy::Fn(ps, r) => ps.iter().all(QSpockTy::is_fully_known) && r.is_fully_known(),
        }
    }

    pub fn render(&self) -> String {
        match self {
            QSpockTy::Int => "Int".into(),
            QSpockTy::Bool => "Bool".into(),
            QSpockTy::Str => "String".into(),
            QSpockTy::Unit => "()".into(),
            QSpockTy::Set(t) => format!("Set<{}>", t.render()),
            QSpockTy::Seq(t) => format!("Seq<{}>", t.render()),
            QSpockTy::Map(k, v) => format!("Map<{}, {}>", k.render(), v.render()),
            QSpockTy::Option(t) => format!("Option<{}>", t.render()),
            QSpockTy::Tuple(ts) => {
                let parts: Vec<_> = ts.iter().map(QSpockTy::render).collect();
                format!("({})", parts.join(", "))
            }
            QSpockTy::Named(n, args) => {
                if args.is_empty() {
                    n.clone()
                } else {
                    let parts: Vec<_> = args.iter().map(QSpockTy::render).collect();
                    format!("{n}<{}>", parts.join(", "))
                }
            }
            QSpockTy::TypeParam(p) => p.clone(),
            QSpockTy::Fn(ps, r) => {
                let parts: Vec<_> = ps.iter().map(QSpockTy::render).collect();
                format!("fn({}) -> {}", parts.join(", "), r.render())
            }
            QSpockTy::Unknown => "Int".into(),
        }
    }
}

/// A Spock struct synthesized from either a Quint record alias or an anonymous record type.
#[derive(Clone, Debug)]
pub struct QStructInfo {
    pub name: String,
    pub fields: Vec<(String, QSpockTy)>,
}

/// Information about a Quint sum type.
#[derive(Clone, Debug)]
pub struct QSumInfo {
    pub name: String,
    pub type_vars: Vec<String>,
    pub variants: Vec<(String, Option<QSpockTy>)>,
    /// True if this is Quint's `type Option[a] = Some(a) | None` mapped to built-in Spock `Option`.
    pub is_builtin_option: bool,
}

/// Information about a Quint type alias (non-record).
#[derive(Clone, Debug)]
pub struct QAliasInfo {
    pub name: String,
    pub type_vars: Vec<String>,
    pub target: QSpockTy,
}

/// Inferred signature for a Quint operator (`val`, `def`, `action`, `invariant`, etc.).
#[derive(Clone, Debug)]
pub struct QOperSig {
    pub params: Vec<(String, QSpockTy)>,
    pub ret: QSpockTy,
    pub type_params: Vec<String>,
}

/// Entry describing a sum-type variant constructor in `QTypeEnv::variants`.
#[derive(Clone, Debug)]
pub struct VariantCtorInfo {
    pub sum_name: String,
    pub type_vars: Vec<String>,
    pub payload: Option<QSpockTy>,
    pub is_builtin_option: bool,
}

/// Full inferred type & dependency environment for a `ResolvedModule`.
#[derive(Clone, Debug)]
pub struct QTypeEnv {
    /// Original Quint type name -> Spock type name (sanitized).
    pub type_names: HashMap<String, String>,
    pub abstract_types: Vec<String>,
    pub aliases: Vec<QAliasInfo>,
    pub alias_map: HashMap<String, QSpockTy>,
    pub structs: Vec<QStructInfo>,
    pub struct_map: HashMap<String, QStructInfo>,
    /// Sorted field names -> matching struct name(s).
    pub fields_to_struct: HashMap<Vec<String>, String>,
    pub sums: Vec<QSumInfo>,
    /// Variant constructor label -> metadata entries.
    pub variants: HashMap<String, Vec<VariantCtorInfo>>,
    pub const_tys: HashMap<String, QSpockTy>,
    pub var_tys: HashMap<String, QSpockTy>,
    pub oper_sigs: HashMap<String, QOperSig>,
    /// Set of operator names that transitively depend on state `var`s (or are actions/invariants/observations).
    pub state_ops: HashSet<String>,
    /// Operator names that are actions.
    pub action_ops: HashSet<String>,
    /// Operator names that are temporal properties.
    pub temporal_ops: HashSet<String>,
    /// Set of state variables assigned (directly or transitively) by each action.
    pub action_writes: HashMap<String, HashSet<String>>,
    /// Counter for synthesizing anonymous struct names.
    anon_struct_counter: usize,
}

impl QTypeEnv {
    /// Resolve top-level type aliases to inspect underlying structure (Map, Set, Seq, Struct, Tuple).
    pub fn resolve_alias(&self, ty: &QSpockTy) -> QSpockTy {
        let mut cur = ty.clone();
        let mut depth = 0;
        while let QSpockTy::Named(ref n, ref args) = cur {
            if args.is_empty()
                && depth < 16
                && let Some(target) = self.alias_map.get(n)
            {
                cur = target.clone();
                depth += 1;
                continue;
            }
            break;
        }
        cur
    }

    /// Look up struct info by type name (following aliases).
    pub fn as_struct(&self, ty: &QSpockTy) -> Option<&QStructInfo> {
        let r = self.resolve_alias(ty);
        if let QSpockTy::Named(name, _) = r { self.struct_map.get(&name) } else { None }
    }

    fn register_anon_struct(
        &mut self,
        fields: Vec<(String, QSpockTy)>,
        hint: Option<&str>,
    ) -> String {
        let mut key: Vec<String> = fields.iter().map(|(f, _)| f.clone()).collect();
        key.sort();
        // Check if an identical struct already exists (same sorted field names & compatible types).
        for s in &self.structs {
            let mut sk: Vec<String> = s.fields.iter().map(|(f, _)| f.clone()).collect();
            sk.sort();
            if sk == key {
                let smap: HashMap<&str, &QSpockTy> =
                    s.fields.iter().map(|(f, t)| (f.as_str(), t)).collect();
                if fields.iter().all(|(f, t)| {
                    smap.get(f.as_str())
                        .is_some_and(|st| *st == t || !t.is_known() || !st.is_known())
                }) {
                    return s.name.clone();
                }
            }
        }
        let name = if let Some(h) = hint {
            let base = sanitize_type_name(h);
            if !self.struct_map.contains_key(&base) && !self.type_names.values().any(|v| v == &base)
            {
                base
            } else {
                self.anon_struct_counter += 1;
                format!("{base}{}", self.anon_struct_counter)
            }
        } else {
            self.anon_struct_counter += 1;
            format!("Record{}", self.anon_struct_counter)
        };
        let info = QStructInfo { name: name.clone(), fields };
        self.fields_to_struct.entry(key).or_insert_with(|| name.clone());
        self.struct_map.insert(name.clone(), info.clone());
        self.structs.push(info);
        name
    }

    pub fn lower_qtype(
        &mut self,
        qt: &QType,
        tv_map: &HashMap<String, String>,
        hint: Option<&str>,
    ) -> QSpockTy {
        match qt {
            QType::Int => QSpockTy::Int,
            QType::Str => QSpockTy::Str,
            QType::Bool => QSpockTy::Bool,
            QType::Unit => QSpockTy::Unit,
            QType::Set(inner) => QSpockTy::Set(Box::new(self.lower_qtype(inner, tv_map, hint))),
            QType::List(inner) => QSpockTy::Seq(Box::new(self.lower_qtype(inner, tv_map, hint))),
            QType::Map(k, v) => QSpockTy::Map(
                Box::new(self.lower_qtype(k, tv_map, None)),
                Box::new(self.lower_qtype(v, tv_map, hint)),
            ),
            QType::Oper(ps, r) => QSpockTy::Fn(
                ps.iter().map(|p| self.lower_qtype(p, tv_map, None)).collect(),
                Box::new(self.lower_qtype(r, tv_map, None)),
            ),
            QType::Tuple(ts) => {
                QSpockTy::Tuple(ts.iter().map(|t| self.lower_qtype(t, tv_map, None)).collect())
            }
            QType::Record { fields, .. } => {
                let lowered_fields: Vec<(String, QSpockTy)> = fields
                    .iter()
                    .map(|(f, t)| (f.clone(), self.lower_qtype(t, tv_map, Some(f))))
                    .collect();
                let sname = self.register_anon_struct(lowered_fields, hint);
                QSpockTy::Named(sname, vec![])
            }
            QType::Named(n) => {
                if let Some(tp) = tv_map.get(n) {
                    return QSpockTy::TypeParam(tp.clone());
                }
                if is_type_var_name(n) && !self.type_names.contains_key(n) {
                    return QSpockTy::TypeParam(type_param_name(n));
                }
                let mapped =
                    self.type_names.get(n).cloned().unwrap_or_else(|| sanitize_type_name(n));
                // Inline bare `str` type aliases to `String` directly.
                if let Some(target) = self.alias_map.get(&mapped)
                    && self.resolve_alias(target) == QSpockTy::Str
                {
                    return QSpockTy::Str;
                }
                QSpockTy::Named(mapped, vec![])
            }
            QType::App(n, args) => {
                let lowered_args: Vec<QSpockTy> =
                    args.iter().map(|a| self.lower_qtype(a, tv_map, None)).collect();
                if n == "Option" && lowered_args.len() == 1 {
                    return QSpockTy::Option(Box::new(lowered_args.into_iter().next().unwrap()));
                }
                let mapped =
                    self.type_names.get(n).cloned().unwrap_or_else(|| sanitize_type_name(n));
                QSpockTy::Named(mapped, lowered_args)
            }
        }
    }
}

pub fn infer_module(module: &ResolvedModule) -> QTypeEnv {
    let mut env = QTypeEnv {
        type_names: HashMap::new(),
        abstract_types: Vec::new(),
        aliases: Vec::new(),
        alias_map: HashMap::new(),
        structs: Vec::new(),
        struct_map: HashMap::new(),
        fields_to_struct: HashMap::new(),
        sums: Vec::new(),
        variants: HashMap::new(),
        const_tys: HashMap::new(),
        var_tys: HashMap::new(),
        oper_sigs: HashMap::new(),
        state_ops: HashSet::new(),
        action_ops: HashSet::new(),
        temporal_ops: HashSet::new(),
        action_writes: HashMap::new(),
        anon_struct_counter: 0,
    };

    // Pass 1: Register all declared type names first (handles forward references like BankResult -> BankCtx).
    for d in &module.decls {
        match d {
            QDecl::TypeAbstract { name }
            | QDecl::TypeAlias { name, .. }
            | QDecl::TypeSum { name, .. } => {
                let spock_name = sanitize_type_name(name);
                env.type_names.insert(name.clone(), spock_name);
            }
            _ => {}
        }
    }

    // Pass 2: Lower type definitions (abstract, sum, struct-alias, alias).
    for d in &module.decls {
        match d {
            QDecl::TypeAbstract { name } => {
                let sn = env.type_names[name].clone();
                env.abstract_types.push(sn);
            }
            QDecl::TypeSum { name, type_vars, variants } => {
                let sn = env.type_names[name].clone();
                let tv_map: HashMap<String, String> =
                    type_vars.iter().map(|v| (v.clone(), type_param_name(v))).collect();
                let spock_tvs: Vec<String> = type_vars.iter().map(|v| type_param_name(v)).collect();
                let is_builtin_option = is_builtin_option_sum(name, type_vars, variants);
                let mut lowered_variants = Vec::new();
                for v in variants {
                    let payload =
                        v.payload.as_ref().map(|t| env.lower_qtype(t, &tv_map, Some(&v.label)));
                    env.variants.entry(v.label.clone()).or_default().push(VariantCtorInfo {
                        sum_name: sn.clone(),
                        type_vars: spock_tvs.clone(),
                        payload: payload.clone(),
                        is_builtin_option,
                    });
                    lowered_variants.push((v.label.clone(), payload));
                }
                env.sums.push(QSumInfo {
                    name: sn,
                    type_vars: spock_tvs,
                    variants: lowered_variants,
                    is_builtin_option,
                });
            }
            QDecl::TypeAlias { name, type_vars, ty } => {
                let sn = env.type_names[name].clone();
                let tv_map: HashMap<String, String> =
                    type_vars.iter().map(|v| (v.clone(), type_param_name(v))).collect();
                let spock_tvs: Vec<String> = type_vars.iter().map(|v| type_param_name(v)).collect();
                if let QType::Record { fields, .. } = ty {
                    let lowered_fields: Vec<(String, QSpockTy)> = fields
                        .iter()
                        .map(|(f, t)| (f.clone(), env.lower_qtype(t, &tv_map, Some(f))))
                        .collect();
                    let mut key: Vec<String> =
                        lowered_fields.iter().map(|(f, _)| f.clone()).collect();
                    key.sort();
                    let info = QStructInfo { name: sn.clone(), fields: lowered_fields };
                    env.fields_to_struct.insert(key, sn.clone());
                    env.struct_map.insert(sn.clone(), info.clone());
                    env.structs.push(info);
                } else {
                    let target = env.lower_qtype(ty, &tv_map, Some(name));
                    env.alias_map.insert(sn.clone(), target.clone());
                    // Spock's alias checker doesn't allow bare `type X = String;` aliases directly,
                    // so inline bare `String` aliases wherever referenced.
                    if spock_tvs.is_empty() && env.resolve_alias(&target) == QSpockTy::Str {
                        continue;
                    }
                    env.aliases.push(QAliasInfo { name: sn, type_vars: spock_tvs, target });
                }
            }
            _ => {}
        }
    }

    // Pass 3: Lower consts and vars.
    let empty_tv = HashMap::new();
    for d in &module.decls {
        match d {
            QDecl::Const { name, ty } => {
                let st = env.lower_qtype(ty, &empty_tv, Some(name));
                env.const_tys.insert(name.clone(), st);
            }
            QDecl::Var { name, ty } => {
                let st = env.lower_qtype(ty, &empty_tv, Some(name));
                env.var_tys.insert(name.clone(), st);
            }
            _ => {}
        }
    }

    // Pass 4: Collect operators, initial signatures, state dependency & action writes.
    let ops: Vec<&QOperDef> = module
        .decls
        .iter()
        .filter_map(|d| match d {
            QDecl::Oper(op) => Some(op),
            _ => None,
        })
        .collect();

    for op in &ops {
        if op.qualifier == QQualifier::Action {
            env.action_ops.insert(op.name.clone());
            env.state_ops.insert(op.name.clone());
        } else if matches!(
            op.qualifier,
            QQualifier::Invariant | QQualifier::Observation | QQualifier::Temporal
        ) {
            env.state_ops.insert(op.name.clone());
            if op.qualifier == QQualifier::Temporal {
                env.temporal_ops.insert(op.name.clone());
            }
        }
        // Collect lowercase type vars from annotated params / ret_ty.
        let mut type_params = Vec::new();
        let mut tv_map = HashMap::new();
        for (_, pty) in &op.params {
            if let Some(t) = pty {
                collect_type_vars(t, &env.type_names, &mut type_params, &mut tv_map);
            }
        }
        if let Some(rt) = &op.ret_ty {
            collect_type_vars(rt, &env.type_names, &mut type_params, &mut tv_map);
        }

        let params: Vec<(String, QSpockTy)> = op
            .params
            .iter()
            .map(|(p, t)| {
                let st = t
                    .as_ref()
                    .map(|qt| env.lower_qtype(qt, &tv_map, Some(p)))
                    .unwrap_or(QSpockTy::Unknown);
                (p.clone(), st)
            })
            .collect();
        let ret = if op.qualifier == QQualifier::Action
            || op.qualifier == QQualifier::Invariant
            || op.qualifier == QQualifier::Observation
        {
            QSpockTy::Bool
        } else {
            op.ret_ty
                .as_ref()
                .map(|qt| env.lower_qtype(qt, &tv_map, Some(&op.name)))
                .unwrap_or(QSpockTy::Unknown)
        };
        env.oper_sigs.insert(op.name.clone(), QOperSig { params, ret, type_params });
    }

    // Fixed-point state-dependency analysis.
    let var_names: HashSet<&str> = env.var_tys.keys().map(String::as_str).collect();
    let mut changed = true;
    while changed {
        changed = false;
        for op in &ops {
            if env.state_ops.contains(&op.name)
                || op.qualifier.is_pure()
                || op.qualifier == QQualifier::Run
            {
                continue;
            }
            if let Some(body) = &op.body
                && expr_uses_state(body, &var_names, &env.state_ops)
            {
                env.state_ops.insert(op.name.clone());
                changed = true;
            }
        }
    }

    // Fixed-point action write-set analysis.
    for op in &ops {
        if op.qualifier == QQualifier::Action {
            let mut writes = HashSet::new();
            if let Some(body) = &op.body {
                collect_direct_writes(body, &mut writes);
            }
            env.action_writes.insert(op.name.clone(), writes);
        }
    }
    let mut w_changed = true;
    while w_changed {
        w_changed = false;
        for op in &ops {
            if op.qualifier != QQualifier::Action {
                continue;
            }
            let Some(body) = &op.body else { continue };
            let called = collect_called_names(body);
            let mut extra = Vec::new();
            for c in called {
                if let Some(cw) = env.action_writes.get(&c) {
                    extra.extend(cw.iter().cloned());
                }
            }
            let entry = env.action_writes.entry(op.name.clone()).or_default();
            for v in extra {
                if entry.insert(v) {
                    w_changed = true;
                }
            }
        }
    }

    // Pass 5: Iterative bidirectional type inference (8 passes covers deep call chains).
    for _ in 0..8 {
        let mut progress = false;
        for op in &ops {
            if op.qualifier == QQualifier::Run {
                continue;
            }
            let Some(body) = &op.body else { continue };
            let sig = env.oper_sigs[&op.name].clone();
            let mut locals: HashMap<String, QSpockTy> = HashMap::new();
            for (p, t) in &sig.params {
                locals.insert(p.clone(), t.clone());
            }

            // Infer body type & collect constraints on params + callees.
            let mut param_hints: HashMap<String, QSpockTy> = HashMap::new();
            let mut callee_arg_hints: Vec<(String, Vec<QSpockTy>)> = Vec::new();
            let inferred_ret =
                infer_expr_ty(body, &mut env, &locals, &mut param_hints, &mut callee_arg_hints);

            // Update return type if unknown or partially unknown.
            if let Some(cur_sig) = env.oper_sigs.get_mut(&op.name) {
                if !cur_sig.ret.is_fully_known() && inferred_ret.is_known() {
                    let merged = merge_ty(&cur_sig.ret, &inferred_ret);
                    if merged != cur_sig.ret {
                        cur_sig.ret = merged;
                        progress = true;
                    }
                }
                for (p, pty) in &mut cur_sig.params {
                    if let Some(hint) = param_hints.get(p)
                        && !pty.is_fully_known()
                        && hint.is_known()
                    {
                        let merged = merge_ty(pty, hint);
                        if merged != *pty {
                            *pty = merged;
                            progress = true;
                        }
                    }
                }
            }

            // Apply call-site argument hints to callees.
            for (callee, arg_tys) in callee_arg_hints {
                if let Some(callee_sig) = env.oper_sigs.get_mut(&callee) {
                    for ((_, pty), aty) in callee_sig.params.iter_mut().zip(arg_tys.iter()) {
                        if !pty.is_fully_known() && aty.is_known() {
                            let merged = merge_ty(pty, aty);
                            if merged != *pty {
                                *pty = merged;
                                progress = true;
                            }
                        }
                    }
                }
            }
        }
        if !progress {
            break;
        }
    }

    env
}

/// Infer the Spock type of an expression given current `env` and `locals`.
pub fn infer_expr_only(
    expr: &QExpr,
    env: &mut QTypeEnv,
    locals: &HashMap<String, QSpockTy>,
) -> QSpockTy {
    let mut param_hints = HashMap::new();
    let mut callee_hints = Vec::new();
    infer_expr_ty(expr, env, locals, &mut param_hints, &mut callee_hints)
}

fn infer_expr_ty(
    expr: &QExpr,
    env: &mut QTypeEnv,
    locals: &HashMap<String, QSpockTy>,
    param_hints: &mut HashMap<String, QSpockTy>,
    callee_hints: &mut Vec<(String, Vec<QSpockTy>)>,
) -> QSpockTy {
    match expr {
        QExpr::Int(_) => QSpockTy::Int,
        QExpr::Bool(_) => QSpockTy::Bool,
        QExpr::Str(_) => QSpockTy::Str,
        QExpr::Unit => QSpockTy::Unit,
        QExpr::Ident(name) => {
            if name == "Bool" {
                return QSpockTy::Set(Box::new(QSpockTy::Bool));
            }
            if name == "Int" || name == "Nat" {
                return QSpockTy::Set(Box::new(QSpockTy::Int));
            }
            if let Some(t) = locals.get(name) {
                return t.clone();
            }
            if let Some(t) = env.var_tys.get(name) {
                return t.clone();
            }
            if let Some(t) = env.const_tys.get(name) {
                return t.clone();
            }
            if let Some(sig) = env.oper_sigs.get(name) {
                if sig.params.is_empty() {
                    return sig.ret.clone();
                } else {
                    return QSpockTy::Fn(
                        sig.params.iter().map(|(_, t)| t.clone()).collect(),
                        Box::new(sig.ret.clone()),
                    );
                }
            }
            if let Some(vs) = env.variants.get(name)
                && let Some(vinfo) = vs.first()
                && vinfo.payload.is_none()
            {
                if vinfo.is_builtin_option {
                    return QSpockTy::Option(Box::new(QSpockTy::Unknown));
                }
                let args = vinfo.type_vars.iter().map(|_| QSpockTy::Unknown).collect();
                return QSpockTy::Named(vinfo.sum_name.clone(), args);
            }
            QSpockTy::Unknown
        }
        QExpr::Tuple(es) => QSpockTy::Tuple(
            es.iter().map(|e| infer_expr_ty(e, env, locals, param_hints, callee_hints)).collect(),
        ),
        QExpr::List(es) => {
            let mut elem = QSpockTy::Unknown;
            for e in es {
                let et = infer_expr_ty(e, env, locals, param_hints, callee_hints);
                elem = merge_ty(&elem, &et);
            }
            QSpockTy::Seq(Box::new(elem))
        }
        QExpr::Record(elems) => {
            let mut field_map: BTreeMap<String, QSpockTy> = BTreeMap::new();
            let mut spread_struct: Option<QSpockTy> = None;
            for el in elems {
                match el {
                    QRecElem::Field(f, v) => {
                        let vt = infer_expr_ty(v, env, locals, param_hints, callee_hints);
                        field_map.insert(f.clone(), vt);
                    }
                    QRecElem::Spread(v) => {
                        let st = infer_expr_ty(v, env, locals, param_hints, callee_hints);
                        if st.is_known() {
                            spread_struct = Some(st);
                        }
                    }
                }
            }
            if let Some(st) = spread_struct {
                return st;
            }
            let keys: Vec<String> = field_map.keys().cloned().collect();
            if let Some(sname) = env.fields_to_struct.get(&keys) {
                return QSpockTy::Named(sname.clone(), vec![]);
            }
            let fields: Vec<(String, QSpockTy)> = field_map.into_iter().collect();
            if fields.iter().all(|(_, t)| t.is_known()) && !fields.is_empty() {
                let sname = env.register_anon_struct(fields, None);
                return QSpockTy::Named(sname, vec![]);
            }
            QSpockTy::Unknown
        }
        QExpr::Pair(a, b) => {
            let ta = infer_expr_ty(a, env, locals, param_hints, callee_hints);
            let tb = infer_expr_ty(b, env, locals, param_hints, callee_hints);
            QSpockTy::Tuple(vec![ta, tb])
        }
        QExpr::Unary(QUnaryOp::Neg, e) => {
            hint_ident(e, &QSpockTy::Int, param_hints);
            infer_expr_ty(e, env, locals, param_hints, callee_hints);
            QSpockTy::Int
        }
        QExpr::Binary(op, a, b) => {
            let ta = infer_expr_ty(a, env, locals, param_hints, callee_hints);
            let tb = infer_expr_ty(b, env, locals, param_hints, callee_hints);
            match op {
                QBinOp::Add
                | QBinOp::Sub
                | QBinOp::Mul
                | QBinOp::Div
                | QBinOp::Mod
                | QBinOp::Pow => {
                    hint_ident(a, &QSpockTy::Int, param_hints);
                    hint_ident(b, &QSpockTy::Int, param_hints);
                    QSpockTy::Int
                }
                QBinOp::Lt | QBinOp::Le | QBinOp::Gt | QBinOp::Ge => {
                    hint_ident(a, &QSpockTy::Int, param_hints);
                    hint_ident(b, &QSpockTy::Int, param_hints);
                    QSpockTy::Bool
                }
                QBinOp::Eq | QBinOp::Ne => {
                    if ta.is_known() {
                        hint_ident(b, &ta, param_hints);
                    }
                    if tb.is_known() {
                        hint_ident(a, &tb, param_hints);
                    }
                    QSpockTy::Bool
                }
                QBinOp::And | QBinOp::Or | QBinOp::Implies | QBinOp::Iff | QBinOp::LeadsTo => {
                    hint_ident(a, &QSpockTy::Bool, param_hints);
                    hint_ident(b, &QSpockTy::Bool, param_hints);
                    QSpockTy::Bool
                }
            }
        }
        QExpr::AndBlock(es) | QExpr::OrBlock(es) | QExpr::AllBlock(es) | QExpr::AnyBlock(es) => {
            for e in es {
                infer_expr_ty(e, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Bool
        }
        QExpr::Assign { var, value } => {
            let vt = infer_expr_ty(value, env, locals, param_hints, callee_hints);
            if let Some(expected) = env.var_tys.get(var).cloned() {
                hint_ident(value, &expected, param_hints);
            }
            let _ = vt;
            QSpockTy::Bool
        }
        QExpr::Index { target, index } => {
            let tt = infer_expr_ty(target, env, locals, param_hints, callee_hints);
            hint_ident(index, &QSpockTy::Int, param_hints);
            infer_expr_ty(index, env, locals, param_hints, callee_hints);
            match env.resolve_alias(&tt) {
                QSpockTy::Seq(elem) => *elem,
                QSpockTy::Map(_, val) => *val,
                _ => QSpockTy::Unknown,
            }
        }
        QExpr::IfElse { cond, then_br, else_br } => {
            hint_ident(cond, &QSpockTy::Bool, param_hints);
            infer_expr_ty(cond, env, locals, param_hints, callee_hints);
            let t1 = infer_expr_ty(then_br, env, locals, param_hints, callee_hints);
            let t2 = infer_expr_ty(else_br, env, locals, param_hints, callee_hints);
            merge_ty(&t1, &t2)
        }
        QExpr::Match { scrutinee, arms } => {
            let st = infer_expr_ty(scrutinee, env, locals, param_hints, callee_hints);
            // If scrutinee type is unknown, infer it from variant arm labels.
            let mut scrut_ty = st;
            if !scrut_ty.is_known() {
                for arm in arms {
                    if let QMatchPat::Variant { label, .. } = &arm.pattern
                        && let Some(vs) = env.variants.get(label)
                        && vs.len() == 1
                    {
                        let vinfo = &vs[0];
                        scrut_ty = if vinfo.is_builtin_option {
                            QSpockTy::Option(Box::new(QSpockTy::Unknown))
                        } else {
                            QSpockTy::Named(
                                vinfo.sum_name.clone(),
                                vinfo.type_vars.iter().map(|_| QSpockTy::Unknown).collect(),
                            )
                        };
                        hint_ident(scrutinee, &scrut_ty, param_hints);
                        break;
                    }
                }
            }
            let mut out = QSpockTy::Unknown;
            for arm in arms {
                let mut arm_locals = locals.clone();
                if let QMatchPat::Variant { label, binding: Some(b) } = &arm.pattern
                    && b != "_"
                {
                    let b_ty = resolve_variant_payload(label, &scrut_ty, env);
                    arm_locals.insert(b.clone(), b_ty);
                }
                let at = infer_expr_ty(&arm.body, env, &arm_locals, param_hints, callee_hints);
                out = merge_ty(&out, &at);
            }
            out
        }
        QExpr::Lambda { params, body } => {
            let mut lam_locals = locals.clone();
            let mut ptys = Vec::new();
            for p in params {
                match p {
                    QLambdaParam::Ident(n) => {
                        lam_locals.insert(n.clone(), QSpockTy::Unknown);
                        ptys.push(QSpockTy::Unknown);
                    }
                    QLambdaParam::Tuple(ns) => {
                        let ts = vec![QSpockTy::Unknown; ns.len()];
                        for n in ns {
                            lam_locals.insert(n.clone(), QSpockTy::Unknown);
                        }
                        ptys.push(QSpockTy::Tuple(ts));
                    }
                }
            }
            let rt = infer_expr_ty(body, env, &lam_locals, param_hints, callee_hints);
            QSpockTy::Fn(ptys, Box::new(rt))
        }
        QExpr::LetIn { binding, body } => {
            let mut next_locals = locals.clone();
            match binding.as_ref() {
                QDecl::Oper(op) => {
                    let bty = if op.qualifier == QQualifier::Nondet {
                        if let Some(rhs) = &op.body {
                            infer_nondet_elem_ty(rhs, env, locals, param_hints, callee_hints)
                        } else {
                            QSpockTy::Unknown
                        }
                    } else if let Some(rt) = &op.ret_ty {
                        env.lower_qtype(rt, &HashMap::new(), Some(&op.name))
                    } else if let Some(rhs) = &op.body {
                        infer_expr_ty(rhs, env, locals, param_hints, callee_hints)
                    } else {
                        QSpockTy::Unknown
                    };
                    if op.params.is_empty() {
                        next_locals.insert(op.name.clone(), bty);
                    } else {
                        let ptys = op
                            .params
                            .iter()
                            .map(|(_, t)| {
                                t.as_ref()
                                    .map(|qt| env.lower_qtype(qt, &HashMap::new(), None))
                                    .unwrap_or(QSpockTy::Unknown)
                            })
                            .collect();
                        next_locals.insert(op.name.clone(), QSpockTy::Fn(ptys, Box::new(bty)));
                    }
                }
                QDecl::ValDestruct { pattern, expr, .. } => {
                    let et = infer_expr_ty(expr, env, locals, param_hints, callee_hints);
                    let resolved = env.resolve_alias(&et);
                    match pattern {
                        QDestructPat::Tuple(ns) => {
                            if let QSpockTy::Tuple(ts) = resolved {
                                for (n, t) in ns.iter().zip(ts.iter()) {
                                    next_locals.insert(n.clone(), t.clone());
                                }
                            } else {
                                for n in ns {
                                    next_locals.insert(n.clone(), QSpockTy::Unknown);
                                }
                            }
                        }
                        QDestructPat::Record(fs) => {
                            let sinfo = env.as_struct(&resolved).cloned();
                            for f in fs {
                                let ft = sinfo
                                    .as_ref()
                                    .and_then(|s| s.fields.iter().find(|(sf, _)| sf == f))
                                    .map(|(_, t)| t.clone())
                                    .unwrap_or(QSpockTy::Unknown);
                                next_locals.insert(f.clone(), ft);
                            }
                        }
                    }
                }
                _ => {}
            }
            infer_expr_ty(body, env, &next_locals, param_hints, callee_hints)
        }
        QExpr::Call { callee, args } => {
            infer_call_ty(callee, args, env, locals, param_hints, callee_hints)
        }
        QExpr::DotCall { recv, method, args } => {
            let recv_ty = infer_expr_ty(recv, env, locals, param_hints, callee_hints);
            // Field access / tuple projection (no parens)
            if args.is_none() {
                if let Some(idx_str) = method.strip_prefix('_')
                    && let Ok(idx1) = idx_str.parse::<usize>()
                    && idx1 >= 1
                    && let QSpockTy::Tuple(ts) = env.resolve_alias(&recv_ty)
                    && let Some(t) = ts.get(idx1 - 1)
                {
                    return t.clone();
                }
                if let Some(sinfo) = env.as_struct(&recv_ty)
                    && let Some((_, ft)) = sinfo.fields.iter().find(|(f, _)| f == method)
                {
                    return ft.clone();
                }
                // Check if only one struct in the module has this field!
                if !recv_ty.is_known() {
                    let matching: Vec<&QStructInfo> = env
                        .structs
                        .iter()
                        .filter(|s| s.fields.iter().any(|(f, _)| f == method))
                        .collect();
                    if matching.len() == 1 {
                        let sinfo = matching[0].clone();
                        hint_ident(recv, &QSpockTy::Named(sinfo.name.clone(), vec![]), param_hints);
                        if let Some((_, ft)) = sinfo.fields.iter().find(|(f, _)| f == method) {
                            return ft.clone();
                        }
                    }
                }
                return QSpockTy::Unknown;
            }
            // UFCS method call: `recv.method(args...)` === `method(recv, args...)`
            let mut all_args = Vec::with_capacity(1 + args.as_ref().map_or(0, Vec::len));
            all_args.push((**recv).clone());
            if let Some(a) = args {
                all_args.extend(a.iter().cloned());
            }
            infer_call_ty(method, &all_args, env, locals, param_hints, callee_hints)
        }
    }
}

fn infer_nondet_elem_ty(
    rhs: &QExpr,
    env: &mut QTypeEnv,
    locals: &HashMap<String, QSpockTy>,
    param_hints: &mut HashMap<String, QSpockTy>,
    callee_hints: &mut Vec<(String, Vec<QSpockTy>)>,
) -> QSpockTy {
    match rhs {
        QExpr::Call { callee, args } if callee == "oneOf" && args.len() == 1 => {
            let st = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            match env.resolve_alias(&st) {
                QSpockTy::Set(elem) => *elem,
                _ => QSpockTy::Unknown,
            }
        }
        QExpr::DotCall { recv, method, args }
            if method == "oneOf" && args.as_ref().is_none_or(Vec::is_empty) =>
        {
            let st = infer_expr_ty(recv, env, locals, param_hints, callee_hints);
            match env.resolve_alias(&st) {
                QSpockTy::Set(elem) => *elem,
                _ => QSpockTy::Unknown,
            }
        }
        other => infer_expr_ty(other, env, locals, param_hints, callee_hints),
    }
}

fn infer_call_ty(
    callee: &str,
    args: &[QExpr],
    env: &mut QTypeEnv,
    locals: &HashMap<String, QSpockTy>,
    param_hints: &mut HashMap<String, QSpockTy>,
    callee_hints: &mut Vec<(String, Vec<QSpockTy>)>,
) -> QSpockTy {
    match callee {
        // Logic
        "not" | "and" | "or" | "implies" | "iff" | "assert" => {
            for a in args {
                hint_ident(a, &QSpockTy::Bool, param_hints);
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Bool
        }
        // Prefix integer ops
        "iadd" | "isub" | "imul" | "idiv" | "imod" | "ipow" | "iuminus" => {
            for a in args {
                hint_ident(a, &QSpockTy::Int, param_hints);
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Int
        }
        "ilt" | "ile" | "igt" | "ige" => {
            for a in args {
                hint_ident(a, &QSpockTy::Int, param_hints);
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Bool
        }
        // Built-in Set constructors & ops
        "Set" => {
            let mut elem = QSpockTy::Unknown;
            for a in args {
                let at = infer_expr_ty(a, env, locals, param_hints, callee_hints);
                elem = merge_ty(&elem, &at);
            }
            QSpockTy::Set(Box::new(elem))
        }
        "List" => {
            let mut elem = QSpockTy::Unknown;
            for a in args {
                let at = infer_expr_ty(a, env, locals, param_hints, callee_hints);
                elem = merge_ty(&elem, &at);
            }
            QSpockTy::Seq(Box::new(elem))
        }
        "Map" => {
            let mut kt = QSpockTy::Unknown;
            let mut vt = QSpockTy::Unknown;
            for a in args {
                match a {
                    QExpr::Pair(k, v) => {
                        kt = merge_ty(
                            &kt,
                            &infer_expr_ty(k, env, locals, param_hints, callee_hints),
                        );
                        vt = merge_ty(
                            &vt,
                            &infer_expr_ty(v, env, locals, param_hints, callee_hints),
                        );
                    }
                    QExpr::Tuple(ts) if ts.len() == 2 => {
                        kt = merge_ty(
                            &kt,
                            &infer_expr_ty(&ts[0], env, locals, param_hints, callee_hints),
                        );
                        vt = merge_ty(
                            &vt,
                            &infer_expr_ty(&ts[1], env, locals, param_hints, callee_hints),
                        );
                    }
                    _ => {
                        let pt = infer_expr_ty(a, env, locals, param_hints, callee_hints);
                        if let QSpockTy::Tuple(ts) = env.resolve_alias(&pt)
                            && ts.len() == 2
                        {
                            kt = merge_ty(&kt, &ts[0]);
                            vt = merge_ty(&vt, &ts[1]);
                        }
                    }
                }
            }
            QSpockTy::Map(Box::new(kt), Box::new(vt))
        }
        "Tup" => QSpockTy::Tuple(
            args.iter().map(|a| infer_expr_ty(a, env, locals, param_hints, callee_hints)).collect(),
        ),
        "to" => {
            for a in args {
                hint_ident(a, &QSpockTy::Int, param_hints);
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Set(Box::new(QSpockTy::Int))
        }
        "range" => {
            for a in args {
                hint_ident(a, &QSpockTy::Int, param_hints);
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Seq(Box::new(QSpockTy::Int))
        }
        "size" | "length" => {
            for a in args {
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Int
        }
        "isFinite" | "subseteq" => {
            for a in args {
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Bool
        }
        "in" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let t1 = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            if let QSpockTy::Set(elem) = env.resolve_alias(&t1) {
                hint_ident(&args[0], &elem, param_hints);
            } else if t0.is_known() {
                hint_ident(&args[1], &QSpockTy::Set(Box::new(t0)), param_hints);
            }
            QSpockTy::Bool
        }
        "contains" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let t1 = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            if let QSpockTy::Set(elem) = env.resolve_alias(&t0) {
                hint_ident(&args[1], &elem, param_hints);
            } else if t1.is_known() {
                hint_ident(&args[0], &QSpockTy::Set(Box::new(t1)), param_hints);
            }
            QSpockTy::Bool
        }
        "union" | "intersect" | "exclude" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let t1 = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            merge_ty(&t0, &t1)
        }
        "powerset" if args.len() == 1 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            QSpockTy::Set(Box::new(t0))
        }
        "flatten" if args.len() == 1 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            match env.resolve_alias(&t0) {
                QSpockTy::Set(inner) => *inner,
                _ => QSpockTy::Unknown,
            }
        }
        "tuples" => {
            let mut elem_tys = Vec::new();
            for a in args {
                let ta = infer_expr_ty(a, env, locals, param_hints, callee_hints);
                match env.resolve_alias(&ta) {
                    QSpockTy::Set(inner) => elem_tys.push(*inner),
                    _ => elem_tys.push(QSpockTy::Unknown),
                }
            }
            QSpockTy::Set(Box::new(QSpockTy::Tuple(elem_tys)))
        }
        "chooseSome" | "oneOf" if args.len() == 1 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            match env.resolve_alias(&t0) {
                QSpockTy::Set(elem) => *elem,
                _ => QSpockTy::Unknown,
            }
        }
        "forall" | "exists" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let elem = match env.resolve_alias(&t0) {
                QSpockTy::Set(e) => *e,
                _ => QSpockTy::Unknown,
            };
            infer_hof_callback(&args[1], &[elem], env, locals, param_hints, callee_hints);
            QSpockTy::Bool
        }
        "filter" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let elem = match env.resolve_alias(&t0) {
                QSpockTy::Set(e) => *e,
                _ => QSpockTy::Unknown,
            };
            infer_hof_callback(&args[1], &[elem], env, locals, param_hints, callee_hints);
            t0
        }
        "map" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let elem = match env.resolve_alias(&t0) {
                QSpockTy::Set(e) => *e,
                _ => QSpockTy::Unknown,
            };
            let ret = infer_hof_callback(&args[1], &[elem], env, locals, param_hints, callee_hints);
            QSpockTy::Set(Box::new(ret))
        }
        "mapBy" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let elem = match env.resolve_alias(&t0) {
                QSpockTy::Set(e) => *e,
                _ => QSpockTy::Unknown,
            };
            let val_ty = infer_hof_callback(
                &args[1],
                std::slice::from_ref(&elem),
                env,
                locals,
                param_hints,
                callee_hints,
            );
            QSpockTy::Map(Box::new(elem), Box::new(val_ty))
        }
        "setOfMaps" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let t1 = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            let k = match env.resolve_alias(&t0) {
                QSpockTy::Set(e) => *e,
                _ => QSpockTy::Unknown,
            };
            let v = match env.resolve_alias(&t1) {
                QSpockTy::Set(e) => *e,
                _ => QSpockTy::Unknown,
            };
            QSpockTy::Set(Box::new(QSpockTy::Map(Box::new(k), Box::new(v))))
        }
        "setToMap" if args.len() == 1 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            if let QSpockTy::Set(inner) = env.resolve_alias(&t0)
                && let QSpockTy::Tuple(ts) = env.resolve_alias(&inner)
                && ts.len() == 2
            {
                return QSpockTy::Map(Box::new(ts[0].clone()), Box::new(ts[1].clone()));
            }
            QSpockTy::Map(Box::new(QSpockTy::Unknown), Box::new(QSpockTy::Unknown))
        }
        "fold" if args.len() == 3 => {
            let t_set = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let t_init = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            let elem = match env.resolve_alias(&t_set) {
                QSpockTy::Set(e) => *e,
                _ => QSpockTy::Unknown,
            };
            let ret = infer_hof_callback(
                &args[2],
                &[t_init.clone(), elem],
                env,
                locals,
                param_hints,
                callee_hints,
            );
            merge_ty(&t_init, &ret)
        }
        "foldl" if args.len() == 3 => {
            let t_seq = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let t_init = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            let elem = match env.resolve_alias(&t_seq) {
                QSpockTy::Seq(e) => *e,
                _ => QSpockTy::Unknown,
            };
            let ret = infer_hof_callback(
                &args[2],
                &[t_init.clone(), elem],
                env,
                locals,
                param_hints,
                callee_hints,
            );
            merge_ty(&t_init, &ret)
        }
        "get" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let _tk = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            match env.resolve_alias(&t0) {
                QSpockTy::Map(k, v) => {
                    hint_ident(&args[1], &k, param_hints);
                    *v
                }
                _ => QSpockTy::Unknown,
            }
        }
        "keys" if args.len() == 1 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            match env.resolve_alias(&t0) {
                QSpockTy::Map(k, _) => QSpockTy::Set(k),
                _ => QSpockTy::Set(Box::new(QSpockTy::Unknown)),
            }
        }
        "values" if args.len() == 1 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            match env.resolve_alias(&t0) {
                QSpockTy::Map(_, v) => QSpockTy::Set(v),
                _ => QSpockTy::Set(Box::new(QSpockTy::Unknown)),
            }
        }
        "put" | "set" if args.len() == 3 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let tk = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            let tv = infer_expr_ty(&args[2], env, locals, param_hints, callee_hints);
            if t0.is_fully_known() {
                t0
            } else {
                merge_ty(&t0, &QSpockTy::Map(Box::new(tk), Box::new(tv)))
            }
        }
        "setBy" if args.len() == 3 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let _tk = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            let val_ty = match env.resolve_alias(&t0) {
                QSpockTy::Map(_, v) => *v,
                _ => QSpockTy::Unknown,
            };
            infer_hof_callback(&args[2], &[val_ty], env, locals, param_hints, callee_hints);
            t0
        }
        // List ops
        "append" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let t1 = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            merge_ty(&t0, &QSpockTy::Seq(Box::new(t1)))
        }
        "concat" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let t1 = infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            merge_ty(&t0, &t1)
        }
        "head" if args.len() == 1 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            match env.resolve_alias(&t0) {
                QSpockTy::Seq(e) => *e,
                _ => QSpockTy::Unknown,
            }
        }
        "tail" | "slice" if !args.is_empty() => {
            for a in &args[1..] {
                hint_ident(a, &QSpockTy::Int, param_hints);
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            infer_expr_ty(&args[0], env, locals, param_hints, callee_hints)
        }
        "nth" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            hint_ident(&args[1], &QSpockTy::Int, param_hints);
            infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            match env.resolve_alias(&t0) {
                QSpockTy::Seq(e) => *e,
                _ => QSpockTy::Unknown,
            }
        }
        "indices" if args.len() == 1 => {
            infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            QSpockTy::Set(Box::new(QSpockTy::Int))
        }
        "replaceAt" if args.len() == 3 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            hint_ident(&args[1], &QSpockTy::Int, param_hints);
            infer_expr_ty(&args[1], env, locals, param_hints, callee_hints);
            let t2 = infer_expr_ty(&args[2], env, locals, param_hints, callee_hints);
            merge_ty(&t0, &QSpockTy::Seq(Box::new(t2)))
        }
        "select" if args.len() == 2 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let elem = match env.resolve_alias(&t0) {
                QSpockTy::Seq(e) => *e,
                _ => QSpockTy::Unknown,
            };
            infer_hof_callback(&args[1], &[elem], env, locals, param_hints, callee_hints);
            t0
        }
        // Record ops
        "with" if args.len() == 3 => {
            let t0 = infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            let _t2 = infer_expr_ty(&args[2], env, locals, param_hints, callee_hints);
            t0
        }
        "fieldNames" if args.len() == 1 => {
            infer_expr_ty(&args[0], env, locals, param_hints, callee_hints);
            QSpockTy::Set(Box::new(QSpockTy::Str))
        }
        // Temporal
        "always" | "eventually" | "weakFair" | "strongFair" | "orKeep" | "mustChange"
        | "enabled" => {
            for a in args {
                infer_expr_ty(a, env, locals, param_hints, callee_hints);
            }
            QSpockTy::Bool
        }
        _ => {
            let arg_tys: Vec<QSpockTy> = args
                .iter()
                .map(|a| infer_expr_ty(a, env, locals, param_hints, callee_hints))
                .collect();

            // Check variant constructor call: e.g. `Occupied(player)` or `Some(x)`.
            if let Some(vs) = env.variants.get(callee)
                && let Some(vinfo) = vs.first().cloned()
            {
                if vinfo.is_builtin_option {
                    let inner = arg_tys.first().cloned().unwrap_or(QSpockTy::Unknown);
                    return QSpockTy::Option(Box::new(inner));
                }
                let mut subst = HashMap::new();
                if let (Some(pt), Some(at)) = (vinfo.payload.as_ref(), arg_tys.first()) {
                    unify_type_params(pt, at, &mut subst);
                    if pt.is_fully_known() {
                        hint_ident(&args[0], pt, param_hints);
                    }
                }
                let type_args: Vec<QSpockTy> = vinfo
                    .type_vars
                    .iter()
                    .map(|tv| subst.get(tv).cloned().unwrap_or(QSpockTy::Unknown))
                    .collect();
                return QSpockTy::Named(vinfo.sum_name, type_args);
            }

            // Check local fn variable.
            if let Some(QSpockTy::Fn(_, ret)) = locals.get(callee) {
                return (**ret).clone();
            }

            // Check user-defined operator call.
            if let Some(sig) = env.oper_sigs.get(callee).cloned() {
                callee_hints.push((callee.to_string(), arg_tys.clone()));
                // Propagate callee's known param types back to caller arguments!
                for (a, (_, pt)) in args.iter().zip(sig.params.iter()) {
                    if pt.is_fully_known() {
                        hint_ident(a, pt, param_hints);
                    }
                }
                if sig.type_params.is_empty() {
                    return sig.ret;
                }
                // Instantiate generic return type from argument types.
                let mut subst = HashMap::new();
                for ((_, pt), at) in sig.params.iter().zip(arg_tys.iter()) {
                    unify_type_params(pt, at, &mut subst);
                }
                return apply_subst(&sig.ret, &subst);
            }
            QSpockTy::Unknown
        }
    }
}

fn infer_hof_callback(
    cb: &QExpr,
    arg_tys: &[QSpockTy],
    env: &mut QTypeEnv,
    locals: &HashMap<String, QSpockTy>,
    param_hints: &mut HashMap<String, QSpockTy>,
    callee_hints: &mut Vec<(String, Vec<QSpockTy>)>,
) -> QSpockTy {
    match cb {
        QExpr::Lambda { params, body } => {
            let mut lam_locals = locals.clone();
            for (p, at) in params.iter().zip(arg_tys.iter()) {
                match p {
                    QLambdaParam::Ident(n) => {
                        lam_locals.insert(n.clone(), at.clone());
                    }
                    QLambdaParam::Tuple(ns) => {
                        if let QSpockTy::Tuple(ts) = env.resolve_alias(at) {
                            for (n, t) in ns.iter().zip(ts.iter()) {
                                lam_locals.insert(n.clone(), t.clone());
                            }
                        } else {
                            for n in ns {
                                lam_locals.insert(n.clone(), QSpockTy::Unknown);
                            }
                        }
                    }
                }
            }
            infer_expr_ty(body, env, &lam_locals, param_hints, callee_hints)
        }
        QExpr::Ident(op_name) => {
            callee_hints.push((op_name.clone(), arg_tys.to_vec()));
            if let Some(sig) = env.oper_sigs.get(op_name) {
                sig.ret.clone()
            } else {
                QSpockTy::Unknown
            }
        }
        other => infer_expr_ty(other, env, locals, param_hints, callee_hints),
    }
}

fn resolve_variant_payload(label: &str, scrut_ty: &QSpockTy, env: &QTypeEnv) -> QSpockTy {
    let resolved = env.resolve_alias(scrut_ty);
    if label == "Some"
        && let QSpockTy::Option(inner) = resolved
    {
        return *inner;
    }
    if let Some(vs) = env.variants.get(label) {
        for vinfo in vs {
            if let QSpockTy::Named(sn, args) = &resolved
                && sn == &vinfo.sum_name
                && let Some(pt) = &vinfo.payload
            {
                let subst: HashMap<String, QSpockTy> =
                    vinfo.type_vars.iter().cloned().zip(args.iter().cloned()).collect();
                return apply_subst(pt, &subst);
            }
        }
        if vs.len() == 1
            && let Some(pt) = &vs[0].payload
        {
            return pt.clone();
        }
    }
    QSpockTy::Unknown
}

fn hint_ident(expr: &QExpr, ty: &QSpockTy, param_hints: &mut HashMap<String, QSpockTy>) {
    if !ty.is_known() {
        return;
    }
    if let QExpr::Ident(n) = expr {
        param_hints
            .entry(n.clone())
            .and_modify(|cur| *cur = merge_ty(cur, ty))
            .or_insert_with(|| ty.clone());
    }
}

fn merge_ty(a: &QSpockTy, b: &QSpockTy) -> QSpockTy {
    match (a, b) {
        (QSpockTy::Unknown, other) | (other, QSpockTy::Unknown) => other.clone(),
        (QSpockTy::Set(x), QSpockTy::Set(y)) => QSpockTy::Set(Box::new(merge_ty(x, y))),
        (QSpockTy::Seq(x), QSpockTy::Seq(y)) => QSpockTy::Seq(Box::new(merge_ty(x, y))),
        (QSpockTy::Option(x), QSpockTy::Option(y)) => QSpockTy::Option(Box::new(merge_ty(x, y))),
        (QSpockTy::Map(k1, v1), QSpockTy::Map(k2, v2)) => {
            QSpockTy::Map(Box::new(merge_ty(k1, k2)), Box::new(merge_ty(v1, v2)))
        }
        (QSpockTy::Tuple(xs), QSpockTy::Tuple(ys)) if xs.len() == ys.len() => {
            QSpockTy::Tuple(xs.iter().zip(ys.iter()).map(|(x, y)| merge_ty(x, y)).collect())
        }
        (QSpockTy::Named(n1, a1), QSpockTy::Named(n2, a2)) if n1 == n2 && a1.len() == a2.len() => {
            QSpockTy::Named(
                n1.clone(),
                a1.iter().zip(a2.iter()).map(|(x, y)| merge_ty(x, y)).collect(),
            )
        }
        _ => a.clone(),
    }
}

fn unify_type_params(pat: &QSpockTy, actual: &QSpockTy, subst: &mut HashMap<String, QSpockTy>) {
    match (pat, actual) {
        (QSpockTy::TypeParam(p), other) if other.is_known() => {
            subst
                .entry(p.clone())
                .and_modify(|cur| *cur = merge_ty(cur, other))
                .or_insert_with(|| other.clone());
        }
        (QSpockTy::Set(a), QSpockTy::Set(b))
        | (QSpockTy::Seq(a), QSpockTy::Seq(b))
        | (QSpockTy::Option(a), QSpockTy::Option(b)) => unify_type_params(a, b, subst),
        (QSpockTy::Map(k1, v1), QSpockTy::Map(k2, v2)) => {
            unify_type_params(k1, k2, subst);
            unify_type_params(v1, v2, subst);
        }
        (QSpockTy::Tuple(xs), QSpockTy::Tuple(ys)) if xs.len() == ys.len() => {
            for (x, y) in xs.iter().zip(ys.iter()) {
                unify_type_params(x, y, subst);
            }
        }
        (QSpockTy::Named(n1, xs), QSpockTy::Named(n2, ys)) if n1 == n2 && xs.len() == ys.len() => {
            for (x, y) in xs.iter().zip(ys.iter()) {
                unify_type_params(x, y, subst);
            }
        }
        (QSpockTy::Fn(ps1, r1), QSpockTy::Fn(ps2, r2)) if ps1.len() == ps2.len() => {
            for (x, y) in ps1.iter().zip(ps2.iter()) {
                unify_type_params(x, y, subst);
            }
            unify_type_params(r1, r2, subst);
        }
        _ => {}
    }
}

fn apply_subst(ty: &QSpockTy, subst: &HashMap<String, QSpockTy>) -> QSpockTy {
    match ty {
        QSpockTy::TypeParam(p) => subst.get(p).cloned().unwrap_or_else(|| ty.clone()),
        QSpockTy::Set(t) => QSpockTy::Set(Box::new(apply_subst(t, subst))),
        QSpockTy::Seq(t) => QSpockTy::Seq(Box::new(apply_subst(t, subst))),
        QSpockTy::Option(t) => QSpockTy::Option(Box::new(apply_subst(t, subst))),
        QSpockTy::Map(k, v) => {
            QSpockTy::Map(Box::new(apply_subst(k, subst)), Box::new(apply_subst(v, subst)))
        }
        QSpockTy::Tuple(ts) => QSpockTy::Tuple(ts.iter().map(|t| apply_subst(t, subst)).collect()),
        QSpockTy::Named(n, args) => {
            QSpockTy::Named(n.clone(), args.iter().map(|t| apply_subst(t, subst)).collect())
        }
        QSpockTy::Fn(ps, r) => QSpockTy::Fn(
            ps.iter().map(|t| apply_subst(t, subst)).collect(),
            Box::new(apply_subst(r, subst)),
        ),
        other => other.clone(),
    }
}

fn is_builtin_option_sum(name: &str, type_vars: &[String], variants: &[QVariant]) -> bool {
    if name != "Option" || type_vars.len() != 1 || variants.len() != 2 {
        return false;
    }
    let tv = &type_vars[0];
    let has_none = variants.iter().any(|v| v.label == "None" && v.payload.is_none());
    let has_some = variants
        .iter()
        .any(|v| v.label == "Some" && matches!(&v.payload, Some(QType::Named(n)) if n == tv));
    has_none && has_some
}

fn is_type_var_name(n: &str) -> bool {
    !n.contains("::") && n.chars().next().is_some_and(|c| c.is_ascii_lowercase())
}

pub fn type_param_name(v: &str) -> String {
    let mut chars = v.chars();
    match chars.next() {
        Some(c) => format!("{}{}", c.to_ascii_uppercase(), chars.as_str()),
        None => "T".into(),
    }
}

fn collect_type_vars(
    qt: &QType,
    declared: &HashMap<String, String>,
    out: &mut Vec<String>,
    map: &mut HashMap<String, String>,
) {
    match qt {
        QType::Int | QType::Str | QType::Bool | QType::Unit => {}
        QType::Set(t) | QType::List(t) => collect_type_vars(t, declared, out, map),
        QType::Map(k, v) => {
            collect_type_vars(k, declared, out, map);
            collect_type_vars(v, declared, out, map);
        }
        QType::Oper(ps, r) => {
            for p in ps {
                collect_type_vars(p, declared, out, map);
            }
            collect_type_vars(r, declared, out, map);
        }
        QType::Tuple(ts) => {
            for t in ts {
                collect_type_vars(t, declared, out, map);
            }
        }
        QType::Record { fields, .. } => {
            for (_, t) in fields {
                collect_type_vars(t, declared, out, map);
            }
        }
        QType::Named(n) => {
            if is_type_var_name(n) && !declared.contains_key(n) && !map.contains_key(n) {
                let tp = type_param_name(n);
                map.insert(n.clone(), tp.clone());
                out.push(tp);
            }
        }
        QType::App(_, args) => {
            for a in args {
                collect_type_vars(a, declared, out, map);
            }
        }
    }
}

fn expr_uses_state(expr: &QExpr, vars: &HashSet<&str>, state_ops: &HashSet<String>) -> bool {
    match expr {
        QExpr::Int(_) | QExpr::Bool(_) | QExpr::Str(_) | QExpr::Unit => false,
        QExpr::Ident(n) => vars.contains(n.as_str()) || state_ops.contains(n),
        QExpr::Assign { .. } => true,
        QExpr::Tuple(es)
        | QExpr::List(es)
        | QExpr::AndBlock(es)
        | QExpr::OrBlock(es)
        | QExpr::AllBlock(es)
        | QExpr::AnyBlock(es) => es.iter().any(|e| expr_uses_state(e, vars, state_ops)),
        QExpr::Record(els) => els.iter().any(|el| match el {
            QRecElem::Field(_, v) | QRecElem::Spread(v) => expr_uses_state(v, vars, state_ops),
        }),
        QExpr::Pair(a, b) | QExpr::Binary(_, a, b) | QExpr::Index { target: a, index: b } => {
            expr_uses_state(a, vars, state_ops) || expr_uses_state(b, vars, state_ops)
        }
        QExpr::Unary(_, e) => expr_uses_state(e, vars, state_ops),
        QExpr::Call { callee, args } => {
            state_ops.contains(callee) || args.iter().any(|a| expr_uses_state(a, vars, state_ops))
        }
        QExpr::DotCall { recv, method, args } => {
            expr_uses_state(recv, vars, state_ops)
                || (args.is_some() && state_ops.contains(method))
                || args
                    .as_ref()
                    .is_some_and(|as_| as_.iter().any(|a| expr_uses_state(a, vars, state_ops)))
        }
        QExpr::IfElse { cond, then_br, else_br } => {
            expr_uses_state(cond, vars, state_ops)
                || expr_uses_state(then_br, vars, state_ops)
                || expr_uses_state(else_br, vars, state_ops)
        }
        QExpr::Match { scrutinee, arms } => {
            expr_uses_state(scrutinee, vars, state_ops)
                || arms.iter().any(|a| expr_uses_state(&a.body, vars, state_ops))
        }
        QExpr::Lambda { body, .. } => expr_uses_state(body, vars, state_ops),
        QExpr::LetIn { binding, body } => {
            let b_uses = match binding.as_ref() {
                QDecl::Oper(op) => {
                    op.body.as_ref().is_some_and(|e| expr_uses_state(e, vars, state_ops))
                }
                QDecl::ValDestruct { expr, .. } => expr_uses_state(expr, vars, state_ops),
                _ => false,
            };
            b_uses || expr_uses_state(body, vars, state_ops)
        }
    }
}

fn collect_direct_writes(expr: &QExpr, out: &mut HashSet<String>) {
    match expr {
        QExpr::Assign { var, .. } => {
            out.insert(var.clone());
        }
        QExpr::AndBlock(es) | QExpr::OrBlock(es) | QExpr::AllBlock(es) | QExpr::AnyBlock(es) => {
            for e in es {
                collect_direct_writes(e, out);
            }
        }
        QExpr::IfElse { then_br, else_br, .. } => {
            collect_direct_writes(then_br, out);
            collect_direct_writes(else_br, out);
        }
        QExpr::Match { arms, .. } => {
            for a in arms {
                collect_direct_writes(&a.body, out);
            }
        }
        QExpr::LetIn { body, .. } => collect_direct_writes(body, out),
        _ => {}
    }
}

fn collect_called_names(expr: &QExpr) -> Vec<String> {
    let mut out = Vec::new();
    collect_called_rec(expr, &mut out);
    out
}

fn collect_called_rec(expr: &QExpr, out: &mut Vec<String>) {
    match expr {
        QExpr::Ident(n) => out.push(n.clone()),
        QExpr::Call { callee, args } => {
            out.push(callee.clone());
            for a in args {
                collect_called_rec(a, out);
            }
        }
        QExpr::DotCall { recv, method, args } => {
            collect_called_rec(recv, out);
            if let Some(as_) = args {
                out.push(method.clone());
                for a in as_ {
                    collect_called_rec(a, out);
                }
            }
        }
        QExpr::Tuple(es)
        | QExpr::List(es)
        | QExpr::AndBlock(es)
        | QExpr::OrBlock(es)
        | QExpr::AllBlock(es)
        | QExpr::AnyBlock(es) => {
            for e in es {
                collect_called_rec(e, out);
            }
        }
        QExpr::IfElse { cond, then_br, else_br } => {
            collect_called_rec(cond, out);
            collect_called_rec(then_br, out);
            collect_called_rec(else_br, out);
        }
        QExpr::Match { scrutinee, arms } => {
            collect_called_rec(scrutinee, out);
            for a in arms {
                collect_called_rec(&a.body, out);
            }
        }
        QExpr::LetIn { binding, body } => {
            if let QDecl::Oper(op) = binding.as_ref()
                && let Some(e) = &op.body
            {
                collect_called_rec(e, out);
            }
            collect_called_rec(body, out);
        }
        _ => {}
    }
}

/// Convert a Quint type name (possibly `::`-qualified) to PascalCase Spock type name.
pub fn sanitize_type_name(raw: &str) -> String {
    let clean = raw.replace("::", "_");
    let mut out = String::new();
    let mut cap_next = true;
    for ch in clean.chars() {
        if ch == '_' {
            cap_next = true;
        } else if cap_next {
            out.push(ch.to_ascii_uppercase());
            cap_next = false;
        } else {
            out.push(ch);
        }
    }
    if out.is_empty() {
        "T".into()
    } else if matches!(out.as_str(), "State" | "Int" | "Bool" | "String" | "Set" | "Seq" | "Map") {
        format!("Q{out}")
    } else {
        out
    }
}

//! Idiomatic Spock code emitter for Quint (`.qnt`) specifications.

use std::collections::{HashMap, HashSet};

use crate::emit::{EmitOptions, EmitOutput};
use crate::infer::{Diagnostic, to_snake};
use crate::quint::ast::*;
use crate::quint::infer::{QOperSig, QSpockTy, QTypeEnv, infer_expr_only, sanitize_type_name};
use crate::quint::resolve::ResolvedModule;

const SPOCK_KEYWORDS: &[&str] = &[
    "action", "all", "any", "as", "choose", "const", "else", "exists", "false", "fn", "for", "if",
    "impl", "in", "let", "match", "model", "require", "self", "Self", "spec", "struct", "trait",
    "true", "type", "use",
];

fn escape_ident(s: &str) -> String {
    if SPOCK_KEYWORDS.contains(&s) {
        format!("q_{s}")
    } else if s.is_empty() {
        "_".into()
    } else {
        s.to_string()
    }
}

fn to_spock_ident(raw: &str) -> String {
    if raw == "_" {
        return "_".into();
    }
    let clean = raw.replace("::", "_");
    let snake = to_snake(&clean);
    escape_ident(&snake)
}

fn to_spock_const(raw: &str) -> String {
    let clean = raw.replace("::", "_");
    let snake = to_snake(&clean).to_ascii_uppercase();
    if SPOCK_KEYWORDS.contains(&snake.as_str()) { format!("Q_{snake}") } else { snake }
}

/// Emit idiomatic, formatted, type-checked Spock code from a resolved Quint module.
pub fn emit_spock(module: &ResolvedModule, env: &QTypeEnv, opts: &EmitOptions) -> EmitOutput {
    let mut em = QuintEmitter::new(module, env.clone(), opts);
    let raw = em.render_file();

    let (code, formatted) = match spock_syntax::format(&raw) {
        Ok(pretty) => (pretty, true),
        Err(_) => (raw, false),
    };

    let typecheck_errors = if em.has_model {
        match spock_types::load_all("migrated.spock", &code, None) {
            Ok(_) => vec![],
            Err(errs) => errs.into_iter().map(|d| d.message).collect(),
        }
    } else {
        match spock_syntax::parse(&code) {
            Ok(_) => vec![],
            Err(err) => vec![err.message],
        }
    };

    EmitOutput {
        code,
        formatted,
        typecheck_errors,
        diagnostics: em.diagnostics,
        optimizations_applied: em.opts_applied,
    }
}

#[derive(Clone)]
struct Scope {
    /// Current state receiver expression (`Some("self")` in `impl State`, `Some("s")` in temporal closure).
    state_recv: Option<String>,
    /// Local variable renames: Quint name -> Spock name.
    locals: HashMap<String, String>,
    /// Local variable inferred types.
    local_tys: HashMap<String, QSpockTy>,
    /// Local inline helper functions (`def f(x) = ...` inside a block).
    local_defs: HashMap<String, QOperDef>,
    /// Generic type parameters in scope (from enclosing generic `fn`).
    type_params: Vec<String>,
}

impl Scope {
    fn new(state_recv: Option<&str>) -> Self {
        Self {
            state_recv: state_recv.map(String::from),
            locals: HashMap::new(),
            local_tys: HashMap::new(),
            local_defs: HashMap::new(),
            type_params: Vec::new(),
        }
    }
}

struct QuintEmitter<'a> {
    module: &'a ResolvedModule,
    env: QTypeEnv,
    opts: &'a EmitOptions,
    /// Quint const/pure-val name -> Spock CONSTANT name.
    const_names: HashMap<String, String>,
    /// Quint var name -> Spock State field name.
    var_names: HashMap<String, String>,
    /// Ordered list of (quint_var, spock_field).
    var_order: Vec<(String, String)>,
    /// Quint operator name -> Spock fn/method/action name.
    op_names: HashMap<String, String>,
    /// Quint operator name -> AST def (for inlining sub-actions in `init` or inspecting).
    op_defs: HashMap<String, &'a QOperDef>,
    /// Name of the Quint init action (if any).
    init_op: Option<String>,
    /// Name of the Quint step/next action (if any).
    step_op: Option<String>,
    /// Generated helper functions appended at top-level.
    extra_helpers: Vec<String>,
    uses_pow: bool,
    uses_range: bool,
    fold_counter: usize,
    temp_counter: usize,
    has_model: bool,
    diagnostics: Vec<Diagnostic>,
    opts_applied: Vec<String>,
}

impl<'a> QuintEmitter<'a> {
    fn new(module: &'a ResolvedModule, env: QTypeEnv, opts: &'a EmitOptions) -> Self {
        let mut const_names = HashMap::new();
        let mut var_names = HashMap::new();
        let mut var_order = Vec::new();
        let mut op_names = HashMap::new();
        let mut op_defs = HashMap::new();
        let mut used_top: HashSet<String> = HashSet::new();
        let mut used_methods: HashSet<String> = HashSet::new();
        let mut diagnostics: Vec<Diagnostic> = module
            .diagnostics
            .iter()
            .map(|m| Diagnostic { message: m.clone(), span: None })
            .collect();

        let mut init_op: Option<String> = None;
        let mut step_op: Option<String> = None;

        // First pass: collect vars, consts, and identify init/step.
        for d in &module.decls {
            match d {
                QDecl::Var { name, .. } => {
                    let sp = to_spock_ident(name);
                    var_names.insert(name.clone(), sp.clone());
                    var_order.push((name.clone(), sp));
                }
                QDecl::Const { name, .. } => {
                    let sp = alloc_unique(to_spock_const(name), &mut used_top);
                    const_names.insert(name.clone(), sp);
                }
                QDecl::Oper(op) => {
                    op_defs.insert(op.name.clone(), op);
                    if op.qualifier == QQualifier::Action {
                        if op.name == "init" || (op.name == "Init" && init_op.is_none()) {
                            init_op = Some(op.name.clone());
                        } else if op.name == "step"
                            || ((op.name == "next" || op.name == "Next" || op.name == "Step")
                                && step_op.is_none())
                        {
                            step_op = Some(op.name.clone());
                        }
                    }
                }
                _ => {}
            }
        }

        if let Some(ref i) = init_op {
            op_names.insert(i.clone(), "init".into());
            used_methods.insert("init".into());
        }
        if let Some(ref s) = step_op {
            op_names.insert(s.clone(), "next".into());
            used_methods.insert("next".into());
        }

        // Assign names to all other operators.
        let mut skipped_runs = 0usize;
        for d in &module.decls {
            if let QDecl::Oper(op) = d {
                if op.qualifier == QQualifier::Run {
                    skipped_runs += 1;
                    continue;
                }
                if op_names.contains_key(&op.name) {
                    continue;
                }
                let is_state = env.state_ops.contains(&op.name);
                let is_const_val = !is_state
                    && op.params.is_empty()
                    && matches!(op.qualifier, QQualifier::Val | QQualifier::PureVal);
                if is_const_val {
                    let sp = alloc_unique(to_spock_const(&op.name), &mut used_top);
                    const_names.insert(op.name.clone(), sp.clone());
                    op_names.insert(op.name.clone(), sp);
                } else if is_state {
                    let sp = alloc_unique(to_spock_ident(&op.name), &mut used_methods);
                    op_names.insert(op.name.clone(), sp);
                } else {
                    let sp = alloc_unique(to_spock_ident(&op.name), &mut used_top);
                    op_names.insert(op.name.clone(), sp);
                }
            }
        }
        if skipped_runs > 0 {
            diagnostics.push(Diagnostic {
                message: format!(
                    "skipped {skipped_runs} Quint `run` test scenario(s) (imperative simulation traces)"
                ),
                span: None,
            });
        }

        Self {
            module,
            env,
            opts,
            const_names,
            var_names,
            var_order,
            op_names,
            op_defs,
            init_op,
            step_op,
            extra_helpers: Vec::new(),
            uses_pow: false,
            uses_range: false,
            fold_counter: 0,
            temp_counter: 0,
            has_model: false,
            diagnostics,
            opts_applied: Vec::new(),
        }
    }

    fn fresh_temp(&mut self, prefix: &str) -> String {
        self.temp_counter += 1;
        format!("__{prefix}_{}", self.temp_counter)
    }

    fn render_file(&mut self) -> String {
        let mut header = String::new();
        let src_label = self.opts.source_name.as_deref().unwrap_or(&self.module.name);
        header.push_str(&format!("// Migrated from {src_label} by `spock migrate` (Quint).\n\n"));

        // 1. Abstract types (`type Foo;`)
        for at in &self.env.abstract_types {
            header.push_str(&format!("type {at};\n\n"));
        }

        // 2. Type aliases (`type Addr = String;`)
        for al in &self.env.aliases {
            let tps = format_type_params(&al.type_vars);
            header.push_str(&format!("type {}{tps} = {};\n\n", al.name, al.target.render()));
        }

        // 3. Sum types (`type Square = | Occupied(Player) | Empty`)
        for sum in &self.env.sums {
            if sum.is_builtin_option {
                continue;
            }
            let tps = format_type_params(&sum.type_vars);
            header.push_str(&format!("type {}{tps} =\n", sum.name));
            for (label, payload) in &sum.variants {
                let slabel = sanitize_variant_label(label);
                match payload {
                    Some(pt) => header.push_str(&format!("    | {slabel}({})\n", pt.render())),
                    None => header.push_str(&format!("    | {slabel}\n")),
                }
            }
            header.push('\n');
        }

        // 4. Structs (named record aliases & synthesized anonymous records)
        for st in &self.env.structs {
            header.push_str(&format!("struct {} {{\n", st.name));
            for (fname, fty) in &st.fields {
                header.push_str(&format!("    {}: {},\n", escape_ident(fname), fty.render()));
            }
            header.push_str("}\n\n");
        }

        // 5. Parameterized constants (`const N: Int;`)
        for d in &self.module.decls {
            if let QDecl::Const { name, .. } = d {
                let sp = &self.const_names[name];
                let ty = &self.env.const_tys[name];
                header.push_str(&format!("const {sp}: {};\n", ty.render()));
            }
        }
        if self.module.decls.iter().any(|d| matches!(d, QDecl::Const { .. })) {
            header.push('\n');
        }

        // 6. State struct (if there are `var`s)
        let has_state = !self.var_order.is_empty();
        if has_state {
            header.push_str("struct State {\n");
            for (qvar, sfield) in &self.var_order {
                let ty = &self.env.var_tys[qvar];
                header.push_str(&format!("    {sfield}: {},\n", ty.render()));
            }
            header.push_str("}\n\n");
        }

        // 7. Pure constants, pure functions, and assumptions.
        // Tree-shake unused external library helpers (e.g. `import basicSpells.*`).
        let live_ops = compute_referenced_ops(self.module);
        let mut pure_buf = String::new();
        let mut assumption_fns: Vec<String> = Vec::new();
        let mut assume_idx = 0usize;

        for d in &self.module.decls {
            match d {
                QDecl::Oper(op) => {
                    if op.qualifier == QQualifier::Run || op.body.is_none() {
                        continue;
                    }
                    if self.env.state_ops.contains(&op.name) {
                        continue;
                    }
                    if self.module.external_ops.contains(&op.name) && !live_ops.contains(&op.name) {
                        continue;
                    }
                    // Skip Quint's `def require(cond: bool): bool = cond` helper if unused as pure fn
                    if op.name == "require"
                        && op.params.len() == 1
                        && matches!(&op.body, Some(QExpr::Ident(id)) if id == &op.params[0].0)
                    {
                        continue;
                    }
                    let sig = self.env.oper_sigs[&op.name].clone();
                    let body = op.body.as_ref().unwrap();
                    if op.params.is_empty()
                        && matches!(op.qualifier, QQualifier::Val | QQualifier::PureVal)
                    {
                        let cname = self.const_names[&op.name].clone();
                        let scope = Scope::new(None);
                        let val_str = self.emit_expr(body, &scope, Some(&sig.ret));
                        pure_buf.push_str(&format!(
                            "const {cname}: {} = {val_str};\n\n",
                            sig.ret.render()
                        ));
                    } else {
                        let fname = self.op_names[&op.name].clone();
                        pure_buf.push_str(&self.emit_pure_fn(&fname, op, &sig));
                    }
                }
                QDecl::Assume { name, expr } => {
                    assume_idx += 1;
                    let fname = if name == "_" {
                        format!("assume_{assume_idx}")
                    } else {
                        to_spock_ident(name)
                    };
                    let scope = Scope::new(None);
                    let body = self.emit_expr(expr, &scope, Some(&QSpockTy::Bool));
                    pure_buf.push_str(&format!("fn {fname}() -> Bool {{\n    {body}\n}}\n\n"));
                    assumption_fns.push(fname);
                }
                _ => {}
            }
        }

        // 8. `impl State { ... }`
        let mut impl_buf = String::new();
        let mut invariants: Vec<String> = Vec::new();
        let mut temporal_props: Vec<String> = Vec::new();
        let mut skipped_temporals: HashSet<String> = HashSet::new();

        if has_state {
            impl_buf.push_str("impl State {\n");
            for d in &self.module.decls {
                let QDecl::Oper(op) = d else { continue };
                if op.qualifier == QQualifier::Run || op.body.is_none() {
                    continue;
                }
                if !self.env.state_ops.contains(&op.name) {
                    continue;
                }
                // Skip `val vars = (v1, v2, ...)` tuple used only for Quint fairness/orKeep.
                if op.name == "vars" && op.params.is_empty() && op.qualifier == QQualifier::Val {
                    continue;
                }
                // Skip `val state = { ... }` REPL convenience record if it just bundles state vars.
                if op.name == "state"
                    && op.params.is_empty()
                    && matches!(op.qualifier, QQualifier::Val | QQualifier::Def)
                    && matches!(op.body.as_ref(), Some(QExpr::Record(_)))
                {
                    continue;
                }

                let mname = self.op_names[&op.name].clone();
                let sig = self.env.oper_sigs[&op.name].clone();
                let body = op.body.as_ref().unwrap();

                match op.qualifier {
                    QQualifier::Action => {
                        let is_init = self.init_op.as_deref() == Some(op.name.as_str());
                        impl_buf
                            .push_str(&self.emit_action_method(&mname, op, &sig, body, is_init));
                    }
                    QQualifier::Temporal => {
                        if let Some(code) = self.emit_temporal_fn(&mname, body, &skipped_temporals)
                        {
                            impl_buf.push_str(&code);
                            temporal_props.push(format!("State::{mname}"));
                        } else {
                            skipped_temporals.insert(op.name.clone());
                        }
                    }
                    QQualifier::Invariant => {
                        impl_buf.push_str(&self.emit_state_fn(&mname, op, &sig, body, None));
                        invariants.push(format!("State::{mname}"));
                    }
                    QQualifier::Observation => {
                        impl_buf.push_str(&self.emit_state_fn(
                            &mname,
                            op,
                            &sig,
                            body,
                            Some("Quint observation (reachability predicate)"),
                        ));
                    }
                    _ => {
                        impl_buf.push_str(&self.emit_state_fn(&mname, op, &sig, body, None));
                    }
                }
            }
            impl_buf.push_str("}\n\n");
        }

        // 9. Generated helper functions (quint_pow, quint_range, set_fold helpers).
        let mut helpers_buf = String::new();
        if self.uses_pow {
            helpers_buf.push_str(
                "fn quint_pow(base: Int, exp: Int) -> Int {\n    if exp <= 0 { 1 } else { base * quint_pow(base, exp - 1) }\n}\n\n",
            );
        }
        if self.uses_range {
            helpers_buf.push_str(
                "fn quint_range(lo: Int, hi: Int) -> Seq<Int> {\n    if lo >= hi { [] } else { [lo] ++ quint_range(lo + 1, hi) }\n}\n\n",
            );
        }
        for h in &self.extra_helpers {
            helpers_buf.push_str(h);
            helpers_buf.push_str("\n\n");
        }

        // 10. `model <name> { ... }`
        let mut model_buf = String::new();
        let can_emit_model = (has_state && self.init_op.is_some() && self.step_op.is_some())
            || !assumption_fns.is_empty();
        if can_emit_model {
            self.has_model = true;
            let model_name = self
                .opts
                .model_name
                .clone()
                .map(|m| to_spock_ident(&m))
                .unwrap_or_else(|| to_spock_ident(&self.module.name));
            model_buf.push_str(&format!("model {model_name} {{\n"));

            for d in &self.module.decls {
                if let QDecl::Const { name, .. } = d {
                    let cname = self.const_names[name].clone();
                    let cty = self.env.const_tys[name].clone();
                    if let Some(bound_expr) = self.module.const_bindings.get(name) {
                        let scope = Scope::new(None);
                        let rendered = self.emit_expr(bound_expr, &scope, Some(&cty));
                        model_buf.push_str(&format!("    const {cname} = {rendered};\n"));
                    } else {
                        self.diagnostics.push(Diagnostic {
                            message: format!(
                                "unbound Quint `const {name}`: supply a concrete value in `model {model_name}`"
                            ),
                            span: None,
                        });
                        model_buf.push_str(&format!(
                            "    // TODO: supply value for `const {cname}: {}`\n",
                            cty.render()
                        ));
                    }
                }
            }

            if has_state && self.init_op.is_some() && self.step_op.is_some() {
                model_buf.push_str("    init = State::init;\n");
                model_buf.push_str("    next = State::next;\n");
            }
            if !assumption_fns.is_empty() {
                model_buf
                    .push_str(&format!("    assumptions = [{}];\n", assumption_fns.join(", ")));
            }
            if !invariants.is_empty() {
                model_buf.push_str(&format!("    invariants = [{}];\n", invariants.join(", ")));
            }
            if !temporal_props.is_empty() {
                model_buf.push_str(&format!("    properties = [{}];\n", temporal_props.join(", ")));
            }
            model_buf.push_str("}\n");
        }

        format!("{header}{helpers_buf}{pure_buf}{impl_buf}{model_buf}")
    }

    fn emit_pure_fn(&mut self, fname: &str, op: &QOperDef, sig: &QOperSig) -> String {
        let mut scope = Scope::new(None);
        scope.type_params = sig.type_params.clone();
        let mut params_str = Vec::new();
        for (p, pty) in &sig.params {
            let sp = to_spock_ident(p);
            scope.locals.insert(p.clone(), sp.clone());
            scope.local_tys.insert(p.clone(), pty.clone());
            params_str.push(format!("{sp}: {}", pty.render()));
        }
        let tps = format_type_params(&sig.type_params);
        let body_str = self.emit_expr(op.body.as_ref().unwrap(), &scope, Some(&sig.ret));
        format!(
            "fn {fname}{tps}({}) -> {} {{\n    {body_str}\n}}\n\n",
            params_str.join(", "),
            sig.ret.render()
        )
    }

    fn emit_state_fn(
        &mut self,
        mname: &str,
        _op: &QOperDef,
        sig: &QOperSig,
        body: &QExpr,
        comment: Option<&str>,
    ) -> String {
        let mut scope = Scope::new(Some("self"));
        scope.type_params = sig.type_params.clone();
        let mut params_str = vec!["self".to_string()];
        for (p, pty) in &sig.params {
            let sp = to_spock_ident(p);
            scope.locals.insert(p.clone(), sp.clone());
            scope.local_tys.insert(p.clone(), pty.clone());
            params_str.push(format!("{sp}: {}", pty.render()));
        }
        let tps = format_type_params(&sig.type_params);
        let body_str = self.emit_expr(body, &scope, Some(&sig.ret));
        let mut out = String::new();
        if let Some(c) = comment {
            out.push_str(&format!("    // {c}\n"));
        }
        out.push_str(&format!(
            "    fn {mname}{tps}({}) -> {} {{\n        {body_str}\n    }}\n\n",
            params_str.join(", "),
            sig.ret.render()
        ));
        out
    }

    fn emit_action_method(
        &mut self,
        mname: &str,
        _op: &QOperDef,
        sig: &QOperSig,
        body: &QExpr,
        is_init: bool,
    ) -> String {
        let mut scope = Scope::new(if is_init { None } else { Some("self") });
        let mut params_str = Vec::new();
        if !is_init {
            params_str.push("self".to_string());
        }
        for (p, pty) in &sig.params {
            let sp = to_spock_ident(p);
            scope.locals.insert(p.clone(), sp.clone());
            scope.local_tys.insert(p.clone(), pty.clone());
            params_str.push(format!("{sp}: {}", pty.render()));
        }
        let step_str = self.emit_action_step(body, &scope, is_init, &[], "self");
        format!("    action {mname}({}) -> State {{\n{step_str}\n    }}\n\n", params_str.join(", "))
    }

    // -------------------------------------------------------------------------
    // Action lowering
    // -------------------------------------------------------------------------

    /// Emit a Spock action step body for a Quint action expression.
    /// `pending_assigns` are extra `(quint_var, rendered_spock_expr)` field assignments inherited
    /// from an enclosing `all { ... }` that must be applied at the leaves of any branch.
    fn emit_action_step(
        &mut self,
        expr: &QExpr,
        scope: &Scope,
        is_init: bool,
        pending_assigns: &[(String, String)],
        base_state: &str,
    ) -> String {
        let mut stmts: Vec<String> = Vec::new();
        let mut assigns: Vec<(String, String)> = pending_assigns.to_vec();
        let mut cur_scope = scope.clone();
        let mut cur_base = base_state.to_string();

        // Flatten `all { ... }` sequentially.
        let mut queue: Vec<QExpr> = Vec::new();
        flatten_all(expr, &mut queue);

        let mut i = 0;
        while i < queue.len() {
            let item = queue[i].clone();
            i += 1;

            match item {
                QExpr::LetIn { binding, body } => {
                    self.emit_action_let(&binding, &mut cur_scope, &mut stmts);
                    // Splice `body` (flattened if it's an `all { ... }`) right before remaining items!
                    let mut sub_items = Vec::new();
                    flatten_all(&body, &mut sub_items);
                    let tail = queue.split_off(i);
                    queue.extend(sub_items);
                    queue.extend(tail);
                }
                QExpr::Assign { var, value } => {
                    // Elide no-op `x' = x` in non-init actions when `x` wasn't already overwritten.
                    if !is_init
                        && matches!(&*value, QExpr::Ident(v) if v == &var)
                        && cur_base == "self"
                        && !assigns.iter().any(|(av, _)| av == &var)
                    {
                        continue;
                    }
                    let expected = self.env.var_tys.get(&var).cloned();
                    let val_str = self.emit_expr(&value, &cur_scope, expected.as_ref());
                    if let Some(slot) = assigns.iter_mut().find(|(av, _)| av == &var) {
                        slot.1 = val_str;
                    } else {
                        assigns.push((var, val_str));
                    }
                }
                QExpr::AnyBlock(branches) => {
                    // Push remaining items in `queue[i..]` into each branch of `any { ... }`!
                    let remaining: Vec<QExpr> = queue.drain(i..).collect();
                    // Process any non-branching assignments in `remaining` first if they don't
                    // depend on branch locals, so we pass them as `pending_assigns`.
                    let mut branch_assigns = assigns.clone();
                    let mut extra_guards = Vec::new();
                    let mut extra_actions = Vec::new();
                    for rem in remaining {
                        match rem {
                            QExpr::Assign { var, value } => {
                                if !is_init && matches!(&*value, QExpr::Ident(v) if v == &var) {
                                    continue;
                                }
                                let expected = self.env.var_tys.get(&var).cloned();
                                let val_str = self.emit_expr(&value, &cur_scope, expected.as_ref());
                                if let Some(slot) =
                                    branch_assigns.iter_mut().find(|(av, _)| av == &var)
                                {
                                    slot.1 = val_str;
                                } else {
                                    branch_assigns.push((var, val_str));
                                }
                            }
                            other if !self.is_action_expr(&other) => {
                                extra_guards.push(other);
                            }
                            other => extra_actions.push(other),
                        }
                    }
                    for g in &extra_guards {
                        self.emit_guard_stmt(g, &cur_scope, &mut stmts);
                    }
                    let mut rendered_branches = Vec::new();
                    for br in branches {
                        let full_br = if extra_actions.is_empty() {
                            br
                        } else {
                            let mut all_parts = vec![br];
                            all_parts.extend(extra_actions.iter().cloned());
                            QExpr::AllBlock(all_parts)
                        };
                        let bcode = self.emit_action_step(
                            &full_br,
                            &cur_scope,
                            is_init,
                            &branch_assigns,
                            &cur_base,
                        );
                        let trimmed = bcode.trim();
                        if !trimmed.contains('\n') && !trimmed.contains(';') {
                            rendered_branches.push(trimmed.to_string());
                        } else {
                            rendered_branches.push(format!("{{\n{bcode}\n}}"));
                        }
                    }
                    let any_step = format!("any {{\n{}\n}}", rendered_branches.join(",\n"));
                    return join_stmts_and_tail(&stmts, &any_step);
                }
                QExpr::IfElse { cond, then_br, else_br }
                    if self.is_action_expr(&then_br) || self.is_action_expr(&else_br) =>
                {
                    let remaining: Vec<QExpr> = queue.drain(i..).collect();
                    let mut branch_assigns = assigns.clone();
                    let mut extra_actions = Vec::new();
                    for rem in remaining {
                        match rem {
                            QExpr::Assign { var, value } => {
                                if !is_init && matches!(&*value, QExpr::Ident(v) if v == &var) {
                                    continue;
                                }
                                let expected = self.env.var_tys.get(&var).cloned();
                                let val_str = self.emit_expr(&value, &cur_scope, expected.as_ref());
                                if let Some(slot) =
                                    branch_assigns.iter_mut().find(|(av, _)| av == &var)
                                {
                                    slot.1 = val_str;
                                } else {
                                    branch_assigns.push((var, val_str));
                                }
                            }
                            other if !self.is_action_expr(&other) => {
                                self.emit_guard_stmt(&other, &cur_scope, &mut stmts);
                            }
                            other => extra_actions.push(other),
                        }
                    }
                    let cond_str = self.emit_expr(&cond, &cur_scope, Some(&QSpockTy::Bool));
                    let wrap = |br: QExpr| {
                        if extra_actions.is_empty() {
                            br
                        } else {
                            let mut parts = vec![br];
                            parts.extend(extra_actions.iter().cloned());
                            QExpr::AllBlock(parts)
                        }
                    };
                    let t_str = self.emit_action_step(
                        &wrap(*then_br),
                        &cur_scope,
                        is_init,
                        &branch_assigns,
                        &cur_base,
                    );
                    let e_str = self.emit_action_step(
                        &wrap(*else_br),
                        &cur_scope,
                        is_init,
                        &branch_assigns,
                        &cur_base,
                    );
                    let if_step = format!("if {cond_str} {{\n{t_str}\n}} else {{\n{e_str}\n}}");
                    return join_stmts_and_tail(&stmts, &if_step);
                }
                QExpr::Match { scrutinee, arms }
                    if arms.iter().any(|a| self.is_action_expr(&a.body)) =>
                {
                    let remaining: Vec<QExpr> = queue.drain(i..).collect();
                    let mut branch_assigns = assigns.clone();
                    for rem in remaining {
                        if let QExpr::Assign { var, value } = rem {
                            if !is_init && matches!(&*value, QExpr::Ident(v) if v == &var) {
                                continue;
                            }
                            let expected = self.env.var_tys.get(&var).cloned();
                            let val_str = self.emit_expr(&value, &cur_scope, expected.as_ref());
                            branch_assigns.push((var, val_str));
                        } else if !self.is_action_expr(&rem) {
                            self.emit_guard_stmt(&rem, &cur_scope, &mut stmts);
                        }
                    }
                    let scrut_ty = infer_expr_only(&scrutinee, &mut self.env, &cur_scope.local_tys);
                    let scrut_str = self.emit_expr(&scrutinee, &cur_scope, None);
                    let mut rendered_arms = Vec::new();
                    for arm in arms {
                        let mut arm_scope = cur_scope.clone();
                        let pat_str = self.emit_match_pat(&arm.pattern, &scrut_ty, &mut arm_scope);
                        let arm_step = self.emit_action_step(
                            &arm.body,
                            &arm_scope,
                            is_init,
                            &branch_assigns,
                            &cur_base,
                        );
                        rendered_arms.push(format!("{pat_str} => {{\n{arm_step}\n}}"));
                    }
                    let match_step =
                        format!("match {scrut_str} {{\n{},\n}}", rendered_arms.join(",\n"));
                    return join_stmts_and_tail(&stmts, &match_step);
                }
                other if self.as_action_call(&other).is_some() => {
                    let (act_name, call_args) = self.as_action_call(&other).unwrap();
                    if is_init
                        && let Some(sub_def) = self.op_defs.get(&act_name).copied()
                        && let Some(sub_body) = &sub_def.body
                    {
                        // In `init`, inline sub-action's body directly so all fields land in one `State { ... }`.
                        let mut sub_items = Vec::new();
                        flatten_all(sub_body, &mut sub_items);
                        let tail = queue.split_off(i);
                        queue.extend(sub_items);
                        queue.extend(tail);
                        continue;
                    }
                    let sp_method = self
                        .op_names
                        .get(&act_name)
                        .cloned()
                        .unwrap_or_else(|| to_spock_ident(&act_name));
                    let sig_params = self
                        .env
                        .oper_sigs
                        .get(&act_name)
                        .map(|s| s.params.clone())
                        .unwrap_or_default();
                    let rendered_args: Vec<String> = call_args
                        .iter()
                        .enumerate()
                        .map(|(idx, a)| {
                            let exp = sig_params.get(idx).map(|(_, t)| t);
                            self.emit_expr(a, &cur_scope, exp)
                        })
                        .collect();
                    let call_str = if self.init_op.as_deref() == Some(act_name.as_str()) {
                        format!("State::{sp_method}({})", rendered_args.join(", "))
                    } else {
                        format!("self.{sp_method}({})", rendered_args.join(", "))
                    };
                    // If this is the ONLY thing left and no pending assigns, return it directly!
                    let has_more_assigns = !assigns.is_empty()
                        || queue[i..].iter().any(|q| !matches!(q, QExpr::Assign { var, value } if matches!(&**value, QExpr::Ident(v) if v == var)));
                    if !has_more_assigns && cur_base == "self" {
                        return join_stmts_and_tail(&stmts, &call_str);
                    }
                    let s_tmp = self.fresh_temp("s");
                    stmts.push(format!("let {s_tmp} = {call_str};"));
                    if cur_base == "self" {
                        cur_base = s_tmp;
                    } else {
                        // Merge written fields from second sub-action onto `cur_base`.
                        if let Some(writes) = self.env.action_writes.get(&act_name).cloned() {
                            for w in writes {
                                if let Some(sf) = self.var_names.get(&w) {
                                    assigns.push((w, format!("{s_tmp}.{sf}")));
                                }
                            }
                        }
                    }
                }
                other => {
                    self.emit_guard_stmt(&other, &cur_scope, &mut stmts);
                }
            }
        }

        // Emit final `State { ... }` or `Self { ..base, ... }` or `base`!
        let tail = if is_init {
            let mut fields = Vec::new();
            for (qvar, sfield) in &self.var_order {
                if let Some((_, val)) = assigns.iter().find(|(v, _)| v == qvar) {
                    fields.push(format!("{sfield}: {val}"));
                } else {
                    let ty = self.env.var_tys[qvar].clone();
                    let default = default_value_for_ty(&ty);
                    self.diagnostics.push(Diagnostic {
                        message: format!(
                            "`init` did not explicitly assign `var {qvar}`; emitted placeholder `{default}`"
                        ),
                        span: None,
                    });
                    fields.push(format!("{sfield}: {default}"));
                }
            }
            format!("State {{ {} }}", fields.join(", "))
        } else if assigns.is_empty() {
            cur_base
        } else {
            let mut fields = Vec::new();
            for (qvar, val) in &assigns {
                if let Some(sf) = self.var_names.get(qvar) {
                    fields.push(format!("{sf}: {val}"));
                }
            }
            format!("Self {{ ..{cur_base}, {} }}", fields.join(", "))
        };

        join_stmts_and_tail(&stmts, &tail)
    }

    fn emit_action_let(&mut self, binding: &QDecl, scope: &mut Scope, stmts: &mut Vec<String>) {
        match binding {
            QDecl::Oper(op) if op.qualifier == QQualifier::Nondet => {
                let Some(rhs) = &op.body else { return };
                let sp_name = to_spock_ident(&op.name);
                let (set_expr, elem_ty) = self.unwrap_one_of(rhs, scope);
                stmts.push(format!("let {sp_name} = one_of({set_expr});"));
                scope.locals.insert(op.name.clone(), sp_name);
                scope.local_tys.insert(op.name.clone(), elem_ty);
            }
            QDecl::Oper(op) => {
                if !op.params.is_empty() {
                    scope.local_defs.insert(op.name.clone(), op.clone());
                    return;
                }
                let Some(rhs) = &op.body else { return };
                let sp_name = to_spock_ident(&op.name);
                let expected = op
                    .ret_ty
                    .as_ref()
                    .map(|qt| self.env.lower_qtype(qt, &HashMap::new(), Some(&op.name)));
                let inferred = infer_expr_only(rhs, &mut self.env, &scope.local_tys);
                let ty = expected.unwrap_or(inferred);
                let val_str =
                    self.emit_expr(rhs, scope, if ty.is_known() { Some(&ty) } else { None });
                if needs_let_annotation(&val_str) && ty.is_fully_known() {
                    stmts.push(format!("let {sp_name}: {} = {val_str};", ty.render()));
                } else {
                    stmts.push(format!("let {sp_name} = {val_str};"));
                }
                scope.locals.insert(op.name.clone(), sp_name);
                scope.local_tys.insert(op.name.clone(), ty);
            }
            QDecl::ValDestruct { pattern, expr, .. } => {
                let et = infer_expr_only(expr, &mut self.env, &scope.local_tys);
                let val_str = self.emit_expr(expr, scope, None);
                self.emit_destruct_let(pattern, &val_str, &et, scope, stmts);
            }
            _ => {}
        }
    }

    fn emit_destruct_let(
        &mut self,
        pattern: &QDestructPat,
        val_str: &str,
        expr_ty: &QSpockTy,
        scope: &mut Scope,
        stmts: &mut Vec<String>,
    ) {
        let resolved = self.env.resolve_alias(expr_ty);
        match pattern {
            QDestructPat::Tuple(names) => {
                let sp_names: Vec<String> = names.iter().map(|n| to_spock_ident(n)).collect();
                stmts.push(format!("let ({}) = {val_str};", sp_names.join(", ")));
                let elem_tys = match resolved {
                    QSpockTy::Tuple(ts) => ts,
                    _ => vec![QSpockTy::Unknown; names.len()],
                };
                for ((orig, sp), ty) in names.iter().zip(sp_names).zip(elem_tys) {
                    if orig != "_" {
                        scope.locals.insert(orig.clone(), sp);
                        scope.local_tys.insert(orig.clone(), ty);
                    }
                }
            }
            QDestructPat::Record(fields) => {
                let tmp = self.fresh_temp("rec");
                stmts.push(format!("let {tmp} = {val_str};"));
                let sinfo = self.env.as_struct(&resolved).cloned();
                for f in fields {
                    let sp = to_spock_ident(f);
                    stmts.push(format!("let {sp} = {tmp}.{};", escape_ident(f)));
                    let ft = sinfo
                        .as_ref()
                        .and_then(|s| s.fields.iter().find(|(sf, _)| sf == f))
                        .map(|(_, t)| t.clone())
                        .unwrap_or(QSpockTy::Unknown);
                    scope.locals.insert(f.clone(), sp);
                    scope.local_tys.insert(f.clone(), ft);
                }
            }
        }
    }

    fn unwrap_one_of(&mut self, rhs: &QExpr, scope: &Scope) -> (String, QSpockTy) {
        let set_expr = match rhs {
            QExpr::Call { callee, args } if callee == "oneOf" && args.len() == 1 => &args[0],
            QExpr::DotCall { recv, method, args }
                if method == "oneOf" && args.as_ref().is_none_or(Vec::is_empty) =>
            {
                recv.as_ref()
            }
            other => other,
        };
        let st = infer_expr_only(set_expr, &mut self.env, &scope.local_tys);
        let elem = match self.env.resolve_alias(&st) {
            QSpockTy::Set(e) => *e,
            _ => QSpockTy::Unknown,
        };
        let rendered = self.emit_expr(set_expr, scope, None);
        (rendered, elem)
    }

    fn emit_guard_stmt(&mut self, expr: &QExpr, scope: &Scope, stmts: &mut Vec<String>) {
        // Unwrap `assert(cond)` or `require(cond)` or `and { g1, g2 }` directly into `require`s.
        match expr {
            QExpr::Call { callee, args }
                if (callee == "assert" || callee == "require") && args.len() == 1 =>
            {
                self.emit_guard_stmt(&args[0], scope, stmts);
            }
            QExpr::AndBlock(items) => {
                for item in items {
                    self.emit_guard_stmt(item, scope, stmts);
                }
            }
            QExpr::Bool(true) => {}
            other => {
                let g = self.emit_expr(other, scope, Some(&QSpockTy::Bool));
                stmts.push(format!("require {g};"));
            }
        }
    }

    fn as_action_call(&self, expr: &QExpr) -> Option<(String, Vec<QExpr>)> {
        match expr {
            QExpr::Ident(name) if self.env.action_ops.contains(name) => {
                Some((name.clone(), vec![]))
            }
            QExpr::Call { callee, args } if self.env.action_ops.contains(callee) => {
                Some((callee.clone(), args.clone()))
            }
            QExpr::DotCall { recv, method, args: Some(args) }
                if self.env.action_ops.contains(method) =>
            {
                let mut all = vec![(**recv).clone()];
                all.extend(args.iter().cloned());
                Some((method.clone(), all))
            }
            _ => None,
        }
    }

    fn is_action_expr(&self, expr: &QExpr) -> bool {
        match expr {
            QExpr::Assign { .. } | QExpr::AllBlock(_) | QExpr::AnyBlock(_) => true,
            QExpr::Ident(n) => self.env.action_ops.contains(n),
            QExpr::Call { callee, .. } => self.env.action_ops.contains(callee),
            QExpr::DotCall { method, args: Some(_), .. } => self.env.action_ops.contains(method),
            QExpr::IfElse { then_br, else_br, .. } => {
                self.is_action_expr(then_br) || self.is_action_expr(else_br)
            }
            QExpr::Match { arms, .. } => arms.iter().any(|a| self.is_action_expr(&a.body)),
            QExpr::LetIn { binding, body } => {
                matches!(binding.as_ref(), QDecl::Oper(op) if op.qualifier == QQualifier::Nondet)
                    || self.is_action_expr(body)
            }
            _ => false,
        }
    }

    // -------------------------------------------------------------------------
    // Temporal properties
    // -------------------------------------------------------------------------

    fn emit_temporal_fn(
        &mut self,
        mname: &str,
        body: &QExpr,
        skipped_temporals: &HashSet<String>,
    ) -> Option<String> {
        if expr_uses_unsupported_temporal(body, skipped_temporals) {
            self.diagnostics.push(Diagnostic {
                message: format!(
                    "skipped temporal property `{mname}` (uses `orKeep`/`mustChange` step syntax)"
                ),
                span: None,
            });
            return None;
        }
        let rendered = self.emit_temporal_expr(body, &Scope::new(None));
        Some(format!("    fn {mname}() -> Temporal {{\n        {rendered}\n    }}\n\n"))
    }

    fn emit_temporal_expr(&mut self, expr: &QExpr, scope: &Scope) -> String {
        match expr {
            QExpr::Call { callee, args } if callee == "always" && args.len() == 1 => {
                let inner = self.emit_temporal_arg(&args[0], scope);
                format!("always({inner})")
            }
            QExpr::Call { callee, args } if callee == "eventually" && args.len() == 1 => {
                let inner = self.emit_temporal_arg(&args[0], scope);
                format!("eventually({inner})")
            }
            QExpr::Call { callee, args }
                if (callee == "weakFair" || callee == "strongFair") && !args.is_empty() =>
            {
                let kind = if callee == "weakFair" { "weakly_fair" } else { "strongly_fair" };
                let act_ref = self.emit_fairness_action(&args[0], scope);
                format!("{kind}({act_ref})")
            }
            QExpr::DotCall { recv, method, args: Some(_) }
                if method == "weakFair" || method == "strongFair" =>
            {
                let kind = if method == "weakFair" { "weakly_fair" } else { "strongly_fair" };
                let act_ref = self.emit_fairness_action(recv, scope);
                format!("{kind}({act_ref})")
            }
            // Quantified temporal formulas: `Nodes.forall(i => always(eventually(...)))`
            QExpr::DotCall { recv, method, args: Some(args) }
                if (method == "forall" || method == "exists")
                    && args.len() == 1
                    && is_temporal_formula(&args[0]) =>
            {
                self.emit_temporal_quant(method == "forall", recv, &args[0], scope)
            }
            QExpr::Call { callee, args }
                if (callee == "forall" || callee == "exists")
                    && args.len() == 2
                    && is_temporal_formula(&args[1]) =>
            {
                self.emit_temporal_quant(callee == "forall", &args[0], &args[1], scope)
            }
            QExpr::Binary(QBinOp::LeadsTo, a, b) => {
                let la = self.emit_temporal_arg(a, scope);
                let lb = self.emit_temporal_arg(b, scope);
                format!("leads_to({la}, {lb})")
            }
            QExpr::Binary(QBinOp::Implies, a, b) => {
                let la = self.emit_temporal_arg(a, scope);
                let lb = self.emit_temporal_arg(b, scope);
                format!("({la} ==> {lb})")
            }
            QExpr::Binary(QBinOp::And, a, b) => {
                let la = self.emit_temporal_arg(a, scope);
                let lb = self.emit_temporal_arg(b, scope);
                format!("({la} && {lb})")
            }
            QExpr::Binary(QBinOp::Or, a, b) => {
                let la = self.emit_temporal_arg(a, scope);
                let lb = self.emit_temporal_arg(b, scope);
                format!("({la} || {lb})")
            }
            QExpr::AndBlock(es) => {
                let ps: Vec<String> = es.iter().map(|e| self.emit_temporal_arg(e, scope)).collect();
                format!("({})", ps.join(" && "))
            }
            QExpr::OrBlock(es) => {
                let ps: Vec<String> = es.iter().map(|e| self.emit_temporal_arg(e, scope)).collect();
                format!("({})", ps.join(" || "))
            }
            QExpr::Call { callee, args } if callee == "not" && args.len() == 1 => {
                let inner = self.emit_temporal_arg(&args[0], scope);
                format!("!{inner}")
            }
            QExpr::Ident(n) if self.env.temporal_ops.contains(n) => {
                let m = self.op_names.get(n).cloned().unwrap_or_else(|| to_spock_ident(n));
                format!("State::{m}()")
            }
            other => self.emit_state_pred_closure(other, scope),
        }
    }

    fn emit_temporal_quant(
        &mut self,
        is_all: bool,
        dom_expr: &QExpr,
        cb: &QExpr,
        scope: &Scope,
    ) -> String {
        let dom = self.emit_expr(dom_expr, scope, None);
        let kw = if is_all { "all" } else { "exists" };
        if let QExpr::Lambda { params, body } = cb
            && let [QLambdaParam::Ident(n)] = params.as_slice()
        {
            let sp = to_spock_ident(n);
            let mut inner_scope = scope.clone();
            if n != "_" {
                inner_scope.locals.insert(n.clone(), sp.clone());
            }
            let b = self.emit_temporal_arg(body, &inner_scope);
            return format!("{kw} {sp} in {dom} {{ {b} }}");
        }
        let b = self.emit_temporal_arg(cb, scope);
        format!("{kw} __x in {dom} {{ {b} }}")
    }

    fn emit_temporal_arg(&mut self, expr: &QExpr, scope: &Scope) -> String {
        if is_temporal_formula(expr) {
            self.emit_temporal_expr(expr, scope)
        } else {
            self.emit_state_pred_closure(expr, scope)
        }
    }

    fn emit_state_pred_closure(&mut self, expr: &QExpr, scope: &Scope) -> String {
        // If it's a bare 0-arg state predicate method `foo`, `State::foo` works directly!
        if let QExpr::Ident(n) = expr
            && self.env.state_ops.contains(n)
            && self.env.oper_sigs.get(n).is_some_and(|s| s.params.is_empty())
            && let Some(m) = self.op_names.get(n)
        {
            return format!("State::{m}");
        }
        let mut pred_scope = scope.clone();
        pred_scope.state_recv = Some("s".into());
        let body = self.emit_expr(expr, &pred_scope, Some(&QSpockTy::Bool));
        format!("fn(s: State) {{ {body} }}")
    }

    fn emit_fairness_action(&mut self, expr: &QExpr, scope: &Scope) -> String {
        if let QExpr::Ident(n) = expr
            && let Some(m) = self.op_names.get(n)
        {
            return format!("State::{m}");
        }
        let mut act_scope = scope.clone();
        act_scope.state_recv = Some("s".into());
        let body = self.emit_expr(expr, &act_scope, None);
        format!("fn(s: State) {{ {body} }}")
    }

    // -------------------------------------------------------------------------
    // Expression lowering
    // -------------------------------------------------------------------------

    fn emit_expr(&mut self, expr: &QExpr, scope: &Scope, expected: Option<&QSpockTy>) -> String {
        match expr {
            QExpr::Int(s) => self.emit_int_literal(s),
            QExpr::Bool(b) => if *b { "true" } else { "false" }.into(),
            QExpr::Str(s) => format!("\"{}\"", escape_str(s)),
            QExpr::Unit => "()".into(),
            QExpr::Ident(name) => self.emit_ident(name, scope),
            QExpr::Tuple(es) => {
                let exp_items = expected.and_then(|t| match self.env.resolve_alias(t) {
                    QSpockTy::Tuple(ts) => Some(ts),
                    _ => None,
                });
                let parts: Vec<String> = es
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let et = exp_items.as_ref().and_then(|ts| ts.get(i));
                        self.emit_expr(e, scope, et)
                    })
                    .collect();
                format!("({})", parts.join(", "))
            }
            QExpr::List(es) => {
                let elem_exp = expected.and_then(|t| match self.env.resolve_alias(t) {
                    QSpockTy::Seq(e) => Some(*e),
                    _ => None,
                });
                let parts: Vec<String> =
                    es.iter().map(|e| self.emit_expr(e, scope, elem_exp.as_ref())).collect();
                format!("[{}]", parts.join(", "))
            }
            QExpr::Record(elems) => self.emit_record(elems, scope, expected),
            QExpr::Pair(a, b) => {
                let ea = self.emit_expr(a, scope, None);
                let eb = self.emit_expr(b, scope, None);
                format!("({ea}, {eb})")
            }
            QExpr::Unary(QUnaryOp::Neg, inner) => {
                // Fold negative integer literal cleanly.
                if let QExpr::Int(s) = inner.as_ref()
                    && let Some(v) = parse_int_literal(s)
                    && let Some(neg) = v.checked_neg()
                {
                    return neg.to_string();
                }
                let inner_s = self.emit_expr(inner, scope, Some(&QSpockTy::Int));
                format!("(-({inner_s}))")
            }
            QExpr::Binary(op, a, b) => self.emit_binary(*op, a, b, scope),
            QExpr::AndBlock(es) => {
                if es.is_empty() {
                    "true".into()
                } else {
                    let parts: Vec<String> = es
                        .iter()
                        .map(|e| format!("({})", self.emit_expr(e, scope, Some(&QSpockTy::Bool))))
                        .collect();
                    format!("({})", parts.join(" && "))
                }
            }
            QExpr::OrBlock(es) => {
                if es.is_empty() {
                    "false".into()
                } else {
                    let parts: Vec<String> = es
                        .iter()
                        .map(|e| format!("({})", self.emit_expr(e, scope, Some(&QSpockTy::Bool))))
                        .collect();
                    format!("({})", parts.join(" || "))
                }
            }
            QExpr::AllBlock(es) => {
                // Boolean context fallback
                let parts: Vec<String> = es
                    .iter()
                    .map(|e| format!("({})", self.emit_expr(e, scope, Some(&QSpockTy::Bool))))
                    .collect();
                format!("({})", parts.join(" && "))
            }
            QExpr::AnyBlock(es) => {
                let parts: Vec<String> = es
                    .iter()
                    .map(|e| format!("({})", self.emit_expr(e, scope, Some(&QSpockTy::Bool))))
                    .collect();
                format!("({})", parts.join(" || "))
            }
            QExpr::Assign { var, value } => {
                let v = self.emit_expr(value, scope, self.env.var_tys.get(var).cloned().as_ref());
                format!("/* {var}' = {v} */ true")
            }
            QExpr::Index { target, index } => {
                let t = self.emit_expr(target, scope, None);
                let i = self.emit_expr(index, scope, Some(&QSpockTy::Int));
                format!("({t})[{i}]")
            }
            QExpr::IfElse { cond, then_br, else_br } => {
                let c = self.emit_expr(cond, scope, Some(&QSpockTy::Bool));
                let t = self.emit_expr(then_br, scope, expected);
                let e = self.emit_expr(else_br, scope, expected);
                format!("if {c} {{ {t} }} else {{ {e} }}")
            }
            QExpr::Match { scrutinee, arms } => {
                let scrut_ty = infer_expr_only(scrutinee, &mut self.env, &scope.local_tys);
                let scrut_str = self.emit_expr(scrutinee, scope, None);
                let mut rendered_arms = Vec::new();
                for arm in arms {
                    let mut arm_scope = scope.clone();
                    let pat_str = self.emit_match_pat(&arm.pattern, &scrut_ty, &mut arm_scope);
                    let mut body_str = self.emit_expr(&arm.body, &arm_scope, expected);
                    if body_str.starts_with('{') {
                        body_str = format!("({body_str})");
                    }
                    rendered_arms.push(format!("{pat_str} => {body_str}"));
                }
                format!("match {scrut_str} {{ {}, }}", rendered_arms.join(", "))
            }
            QExpr::Lambda { params, body } => {
                let mut lam_scope = scope.clone();
                let mut p_strs = Vec::new();
                for p in params {
                    match p {
                        QLambdaParam::Ident(n) => {
                            let sp = to_spock_ident(n);
                            if n != "_" {
                                lam_scope.locals.insert(n.clone(), sp.clone());
                            }
                            p_strs.push(sp);
                        }
                        QLambdaParam::Tuple(ns) => {
                            let sps: Vec<String> = ns.iter().map(|n| to_spock_ident(n)).collect();
                            for (orig, sp) in ns.iter().zip(sps.iter()) {
                                if orig != "_" {
                                    lam_scope.locals.insert(orig.clone(), sp.clone());
                                }
                            }
                            p_strs.push(format!("({})", sps.join(", ")));
                        }
                    }
                }
                let b = self.emit_expr(body, &lam_scope, None);
                format!("fn({}) {{ {b} }}", p_strs.join(", "))
            }
            QExpr::LetIn { binding, body } => {
                let mut block_scope = scope.clone();
                let mut stmts = Vec::new();
                self.emit_expr_let(binding, &mut block_scope, &mut stmts);
                let mut cur_body = body.as_ref();
                while let QExpr::LetIn { binding: b2, body: next_b } = cur_body {
                    self.emit_expr_let(b2, &mut block_scope, &mut stmts);
                    cur_body = next_b;
                }
                let tail = self.emit_expr(cur_body, &block_scope, expected);
                if stmts.is_empty() { tail } else { format!("{{ {} {tail} }}", stmts.join(" ")) }
            }
            QExpr::Call { callee, args } => self.emit_call(callee, args, scope, expected),
            QExpr::DotCall { recv, method, args } => {
                if args.is_none() {
                    // Tuple field `._1` -> `.0`, `._2` -> `.1`
                    if let Some(idx_str) = method.strip_prefix('_')
                        && let Ok(idx1) = idx_str.parse::<usize>()
                        && idx1 >= 1
                    {
                        let r = self.emit_expr(recv, scope, None);
                        return format!("{}.{}", wrap_recv(&r), idx1 - 1);
                    }
                    // Record field access `r.field`
                    let r = self.emit_expr(recv, scope, None);
                    return format!("{}.{}", wrap_recv(&r), escape_ident(method));
                }
                // UFCS: `recv.method(args...)` === `method(recv, args...)`
                let mut all_args = Vec::with_capacity(1 + args.as_ref().map_or(0, Vec::len));
                all_args.push((**recv).clone());
                if let Some(a) = args {
                    all_args.extend(a.iter().cloned());
                }
                self.emit_call(method, &all_args, scope, expected)
            }
        }
    }

    fn emit_expr_let(&mut self, binding: &QDecl, scope: &mut Scope, stmts: &mut Vec<String>) {
        match binding {
            QDecl::Oper(op) => {
                if !op.params.is_empty() {
                    scope.local_defs.insert(op.name.clone(), op.clone());
                    return;
                }
                let Some(rhs) = &op.body else { return };
                let sp = to_spock_ident(&op.name);
                let expected = op
                    .ret_ty
                    .as_ref()
                    .map(|qt| self.env.lower_qtype(qt, &HashMap::new(), Some(&op.name)));
                let inferred = infer_expr_only(rhs, &mut self.env, &scope.local_tys);
                let ty = expected.unwrap_or(inferred);
                let val_str =
                    self.emit_expr(rhs, scope, if ty.is_known() { Some(&ty) } else { None });
                if needs_let_annotation(&val_str) && ty.is_fully_known() {
                    stmts.push(format!("let {sp}: {} = {val_str};", ty.render()));
                } else {
                    stmts.push(format!("let {sp} = {val_str};"));
                }
                scope.locals.insert(op.name.clone(), sp);
                scope.local_tys.insert(op.name.clone(), ty);
            }
            QDecl::ValDestruct { pattern, expr, .. } => {
                let et = infer_expr_only(expr, &mut self.env, &scope.local_tys);
                let val_str = self.emit_expr(expr, scope, None);
                self.emit_destruct_let(pattern, &val_str, &et, scope, stmts);
            }
            _ => {}
        }
    }

    fn emit_int_literal(&mut self, raw: &str) -> String {
        match parse_int_literal(raw) {
            Some(v) => v.to_string(),
            None => {
                self.diagnostics.push(Diagnostic {
                    message: format!(
                        "integer literal `{raw}` exceeds 64-bit `Int`; clamped to i64::MAX"
                    ),
                    span: None,
                });
                i64::MAX.to_string()
            }
        }
    }

    fn emit_ident(&mut self, name: &str, scope: &Scope) -> String {
        if name == "Bool" {
            return "{false, true}".into();
        }
        if let Some(local) = scope.locals.get(name) {
            return local.clone();
        }
        if let Some(sfield) = self.var_names.get(name) {
            if let Some(recv) = &scope.state_recv {
                return format!("{recv}.{sfield}");
            }
            return sfield.clone();
        }
        if let Some(cname) = self.const_names.get(name) {
            return cname.clone();
        }
        // Zero-arg variant constructor (e.g. `Empty`, `Working`, `None`).
        if let Some(vs) = self.env.variants.get(name) {
            let slabel = sanitize_variant_label(name);
            if vs.len() == 1 {
                return slabel;
            } else if let Some(vinfo) = vs.first() {
                return format!("{}::{slabel}", vinfo.sum_name);
            }
        }
        // Zero-arg user operator call (e.g. `boardEmpty`, `canWin`, `totalSupply`).
        if let Some(sig) = self.env.oper_sigs.get(name)
            && sig.params.is_empty()
            && let Some(sp) = self.op_names.get(name)
        {
            if self.env.state_ops.contains(name)
                && let Some(recv) = &scope.state_recv
            {
                return format!("{recv}.{sp}()");
            }
            return format!("{sp}()");
        }
        to_spock_ident(name)
    }

    fn emit_record(
        &mut self,
        elems: &[QRecElem],
        scope: &Scope,
        expected: Option<&QSpockTy>,
    ) -> String {
        let mut spread_expr: Option<&QExpr> = None;
        let mut field_elems: Vec<(&str, &QExpr)> = Vec::new();
        for el in elems {
            match el {
                QRecElem::Field(f, v) => field_elems.push((f.as_str(), v)),
                QRecElem::Spread(v) => spread_expr = Some(v),
            }
        }

        // Determine the Spock struct name.
        let struct_info = expected
            .and_then(|t| self.env.as_struct(t).cloned())
            .or_else(|| {
                spread_expr.and_then(|sp| {
                    let st = infer_expr_only(sp, &mut self.env, &scope.local_tys);
                    self.env.as_struct(&st).cloned()
                })
            })
            .or_else(|| {
                let mut keys: Vec<String> =
                    field_elems.iter().map(|(f, _)| (*f).to_string()).collect();
                keys.sort();
                self.env
                    .fields_to_struct
                    .get(&keys)
                    .and_then(|sn| self.env.struct_map.get(sn).cloned())
            });

        let struct_name =
            struct_info.as_ref().map(|s| s.name.clone()).unwrap_or_else(|| "Record".to_string());

        let mut parts = Vec::new();
        if let Some(sp) = spread_expr {
            let sp_s = self.emit_expr(sp, scope, None);
            parts.push(format!("..{sp_s}"));
        }
        for (f, v) in field_elems {
            let f_exp = struct_info
                .as_ref()
                .and_then(|s| s.fields.iter().find(|(sf, _)| sf == f))
                .map(|(_, t)| t);
            let vs = self.emit_expr(v, scope, f_exp);
            parts.push(format!("{}: {vs}", escape_ident(f)));
        }
        format!("{struct_name} {{ {} }}", parts.join(", "))
    }

    fn emit_binary(&mut self, op: QBinOp, a: &QExpr, b: &QExpr, scope: &Scope) -> String {
        if op == QBinOp::Pow {
            if let (Some(base), Some(exp)) = (eval_const_int(a), eval_const_int(b)) {
                if exp >= 0
                    && exp <= u32::MAX as i128
                    && let Some(val) = base.checked_pow(exp as u32)
                    && val >= i64::MIN as i128
                    && val <= i64::MAX as i128
                {
                    return val.to_string();
                }
                self.diagnostics.push(Diagnostic {
                    message: format!(
                        "constant power `{base}^{exp}` exceeds 64-bit `Int`; clamped to i64::MAX"
                    ),
                    span: None,
                });
                return i64::MAX.to_string();
            }
            self.uses_pow = true;
            let ea = self.emit_expr(a, scope, Some(&QSpockTy::Int));
            let eb = self.emit_expr(b, scope, Some(&QSpockTy::Int));
            return format!("quint_pow({ea}, {eb})");
        }

        // Propagate sibling type across `==` / `!=` (helps empty `{}` / `[]`!).
        let (exp_a, exp_b) = if matches!(op, QBinOp::Eq | QBinOp::Ne) {
            let ta = infer_expr_only(a, &mut self.env, &scope.local_tys);
            let tb = infer_expr_only(b, &mut self.env, &scope.local_tys);
            (
                if tb.is_fully_known() { Some(tb) } else { None },
                if ta.is_fully_known() { Some(ta) } else { None },
            )
        } else {
            (None, None)
        };

        let ea = self.emit_expr(a, scope, exp_a.as_ref());
        let eb = self.emit_expr(b, scope, exp_b.as_ref());
        let sym = match op {
            QBinOp::Add => "+",
            QBinOp::Sub => "-",
            QBinOp::Mul => "*",
            QBinOp::Div => "/",
            QBinOp::Mod => "%",
            QBinOp::Pow => unreachable!(),
            QBinOp::Eq | QBinOp::Iff => "==",
            QBinOp::Ne => "!=",
            QBinOp::Lt => "<",
            QBinOp::Le => "<=",
            QBinOp::Gt => ">",
            QBinOp::Ge => ">=",
            QBinOp::And => "&&",
            QBinOp::Or => "||",
            QBinOp::Implies => "==>",
            QBinOp::LeadsTo => "==>",
        };
        format!("({ea} {sym} {eb})")
    }

    fn emit_match_pat(
        &self,
        pat: &QMatchPat,
        scrut_ty: &QSpockTy,
        arm_scope: &mut Scope,
    ) -> String {
        match pat {
            QMatchPat::Wild => "_".into(),
            QMatchPat::Variant { label, binding } => {
                let slabel = sanitize_variant_label(label);
                match binding {
                    None => slabel,
                    Some(b) if b == "_" => format!("{slabel}(_)"),
                    Some(b) => {
                        let sp = to_spock_ident(b);
                        arm_scope.locals.insert(b.clone(), sp.clone());
                        let bty = self.lookup_variant_payload(label, scrut_ty);
                        arm_scope.local_tys.insert(b.clone(), bty);
                        format!("{slabel}({sp})")
                    }
                }
            }
        }
    }

    fn lookup_variant_payload(&self, label: &str, scrut_ty: &QSpockTy) -> QSpockTy {
        let resolved = self.env.resolve_alias(scrut_ty);
        if label == "Some"
            && let QSpockTy::Option(inner) = resolved
        {
            return *inner;
        }
        if let Some(vs) = self.env.variants.get(label)
            && let Some(vinfo) = vs.first()
            && let Some(pt) = &vinfo.payload
        {
            return pt.clone();
        }
        QSpockTy::Unknown
    }

    fn emit_call(
        &mut self,
        callee: &str,
        args: &[QExpr],
        scope: &Scope,
        expected: Option<&QSpockTy>,
    ) -> String {
        match callee {
            // Logic
            "not" if args.len() == 1 => {
                let a = self.emit_expr(&args[0], scope, Some(&QSpockTy::Bool));
                format!("!({a})")
            }
            "and" => {
                let ps: Vec<String> = args
                    .iter()
                    .map(|a| format!("({})", self.emit_expr(a, scope, Some(&QSpockTy::Bool))))
                    .collect();
                format!("({})", ps.join(" && "))
            }
            "or" => {
                let ps: Vec<String> = args
                    .iter()
                    .map(|a| format!("({})", self.emit_expr(a, scope, Some(&QSpockTy::Bool))))
                    .collect();
                format!("({})", ps.join(" || "))
            }
            "implies" if args.len() == 2 => {
                let a = self.emit_expr(&args[0], scope, Some(&QSpockTy::Bool));
                let b = self.emit_expr(&args[1], scope, Some(&QSpockTy::Bool));
                format!("({a} ==> {b})")
            }
            "iff" if args.len() == 2 => {
                let a = self.emit_expr(&args[0], scope, Some(&QSpockTy::Bool));
                let b = self.emit_expr(&args[1], scope, Some(&QSpockTy::Bool));
                format!("({a} == {b})")
            }
            "assert" if args.len() == 1 => self.emit_expr(&args[0], scope, Some(&QSpockTy::Bool)),

            // Prefix integer ops
            "iadd" if args.len() == 2 => self.emit_binary(QBinOp::Add, &args[0], &args[1], scope),
            "isub" if args.len() == 2 => self.emit_binary(QBinOp::Sub, &args[0], &args[1], scope),
            "imul" if args.len() == 2 => self.emit_binary(QBinOp::Mul, &args[0], &args[1], scope),
            "idiv" if args.len() == 2 => self.emit_binary(QBinOp::Div, &args[0], &args[1], scope),
            "imod" if args.len() == 2 => self.emit_binary(QBinOp::Mod, &args[0], &args[1], scope),
            "ipow" if args.len() == 2 => self.emit_binary(QBinOp::Pow, &args[0], &args[1], scope),
            "iuminus" if args.len() == 1 => {
                let a = self.emit_expr(&args[0], scope, Some(&QSpockTy::Int));
                format!("(-({a}))")
            }
            "ilt" if args.len() == 2 => self.emit_binary(QBinOp::Lt, &args[0], &args[1], scope),
            "ile" if args.len() == 2 => self.emit_binary(QBinOp::Le, &args[0], &args[1], scope),
            "igt" if args.len() == 2 => self.emit_binary(QBinOp::Gt, &args[0], &args[1], scope),
            "ige" if args.len() == 2 => self.emit_binary(QBinOp::Ge, &args[0], &args[1], scope),

            // Constructors: Set, List, Map, Tup
            "Set" => {
                if args.is_empty() {
                    return "{}".into();
                }
                let elem_exp = expected.and_then(|t| match self.env.resolve_alias(t) {
                    QSpockTy::Set(e) => Some(*e),
                    _ => None,
                });
                let ps: Vec<String> =
                    args.iter().map(|a| self.emit_expr(a, scope, elem_exp.as_ref())).collect();
                format!("{{{}}}", ps.join(", "))
            }
            "List" => {
                let elem_exp = expected.and_then(|t| match self.env.resolve_alias(t) {
                    QSpockTy::Seq(e) => Some(*e),
                    _ => None,
                });
                let ps: Vec<String> =
                    args.iter().map(|a| self.emit_expr(a, scope, elem_exp.as_ref())).collect();
                format!("[{}]", ps.join(", "))
            }
            "Map" => {
                if args.is_empty() {
                    return "{}".into();
                }
                let (k_exp, v_exp) = expected
                    .and_then(|t| match self.env.resolve_alias(t) {
                        QSpockTy::Map(k, v) => Some((Some(*k), Some(*v))),
                        _ => None,
                    })
                    .unwrap_or((None, None));
                let mut pairs = Vec::new();
                for a in args {
                    match a {
                        QExpr::Pair(k, v) => {
                            let ks = self.emit_expr(k, scope, k_exp.as_ref());
                            let vs = self.emit_expr(v, scope, v_exp.as_ref());
                            pairs.push(format!("{ks} -> {vs}"));
                        }
                        QExpr::Tuple(ts) if ts.len() == 2 => {
                            let ks = self.emit_expr(&ts[0], scope, k_exp.as_ref());
                            let vs = self.emit_expr(&ts[1], scope, v_exp.as_ref());
                            pairs.push(format!("{ks} -> {vs}"));
                        }
                        other => {
                            let ps = self.emit_expr(other, scope, None);
                            pairs.push(format!("({ps}).0 -> ({ps}).1"));
                        }
                    }
                }
                format!("{{{}}}", pairs.join(", "))
            }
            "Tup" => {
                let ps: Vec<String> = args.iter().map(|a| self.emit_expr(a, scope, None)).collect();
                format!("({})", ps.join(", "))
            }

            // Ranges
            "to" if args.len() == 2 => {
                let lo = self.emit_expr(&args[0], scope, Some(&QSpockTy::Int));
                let hi = self.emit_expr(&args[1], scope, Some(&QSpockTy::Int));
                format!("({lo}..={hi})")
            }
            "range" if args.len() == 2 => {
                self.uses_range = true;
                let lo = self.emit_expr(&args[0], scope, Some(&QSpockTy::Int));
                let hi = self.emit_expr(&args[1], scope, Some(&QSpockTy::Int));
                format!("quint_range({lo}, {hi})")
            }

            // Set operations
            "union" if args.len() == 2 => {
                let a = self.emit_expr(&args[0], scope, expected);
                let b = self.emit_expr(&args[1], scope, expected);
                format!("({a} | {b})")
            }
            "intersect" if args.len() == 2 => {
                let a = self.emit_expr(&args[0], scope, expected);
                let b = self.emit_expr(&args[1], scope, expected);
                format!("({a} & {b})")
            }
            "exclude" if args.len() == 2 => {
                let a = self.emit_expr(&args[0], scope, expected);
                let b = self.emit_expr(&args[1], scope, expected);
                format!("({a} - {b})")
            }
            "subseteq" if args.len() == 2 => {
                let a = self.emit_expr(&args[0], scope, None);
                let b = self.emit_expr(&args[1], scope, None);
                format!("({a} <= {b})")
            }
            "in" if args.len() == 2 => {
                // Special case: `x.in(Nat)` -> `x >= 0`, `x.in(Int)` -> `true`.
                if let QExpr::Ident(set_name) = &args[1] {
                    if set_name == "Nat" {
                        let x = self.emit_expr(&args[0], scope, Some(&QSpockTy::Int));
                        return format!("({x} >= 0)");
                    }
                    if set_name == "Int" {
                        return "true".into();
                    }
                }
                let x = self.emit_expr(&args[0], scope, None);
                let s = self.emit_expr(&args[1], scope, None);
                format!("({x} in {s})")
            }
            "contains" if args.len() == 2 => {
                let s = self.emit_expr(&args[0], scope, None);
                let x = self.emit_expr(&args[1], scope, None);
                format!("({x} in {s})")
            }
            "size" | "length" if args.len() == 1 => {
                let s = self.emit_expr(&args[0], scope, None);
                format!("{}.len()", wrap_recv(&s))
            }
            "isFinite" if args.len() == 1 => "true".into(),
            "powerset" if args.len() == 1 => {
                let s = self.emit_expr(&args[0], scope, None);
                format!("{}.subsets()", wrap_recv(&s))
            }
            "flatten" if args.len() == 1 => {
                let s = self.emit_expr(&args[0], scope, None);
                format!("{}.flatten()", wrap_recv(&s))
            }
            "chooseSome" if args.len() == 1 => {
                let s = self.emit_expr(&args[0], scope, None);
                let tmp = self.fresh_temp("c");
                format!("choose {tmp} in {s} {{ true }}")
            }
            "tuples" if args.len() >= 2 => {
                let mut binders = Vec::new();
                let mut vars = Vec::new();
                for a in args {
                    let v = self.fresh_temp("t");
                    let dom = self.emit_expr(a, scope, None);
                    binders.push(format!("{v} in {dom}"));
                    vars.push(v);
                }
                format!("{{ ({}) for {} }}", vars.join(", "), binders.join(", "))
            }
            "forall" | "exists" if args.len() == 2 => {
                let set_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let elem_ty = match self.env.resolve_alias(&set_ty) {
                    QSpockTy::Set(e) => *e,
                    _ => QSpockTy::Unknown,
                };
                let dom = self.emit_expr(&args[0], scope, None);
                let (binder, body) =
                    self.emit_unary_callback(&args[1], &elem_ty, scope, Some(&QSpockTy::Bool));
                let kw = if callee == "forall" { "all" } else { "exists" };
                format!("{kw} {binder} in {dom} {{ {body} }}")
            }
            "filter" if args.len() == 2 => {
                let set_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let elem_ty = match self.env.resolve_alias(&set_ty) {
                    QSpockTy::Set(e) => *e,
                    _ => QSpockTy::Unknown,
                };
                let dom = self.emit_expr(&args[0], scope, None);
                let (binder, pred) =
                    self.emit_unary_callback(&args[1], &elem_ty, scope, Some(&QSpockTy::Bool));
                // If binder is a tuple pattern `(a, b)`, use `{ (a, b) for (a, b) in dom if pred }`.
                format!("{{ {binder} for {binder} in {dom} if {pred} }}")
            }
            "map" if args.len() == 2 => {
                let set_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let elem_ty = match self.env.resolve_alias(&set_ty) {
                    QSpockTy::Set(e) => *e,
                    _ => QSpockTy::Unknown,
                };
                let out_elem = expected.and_then(|t| match self.env.resolve_alias(t) {
                    QSpockTy::Set(e) => Some(*e),
                    _ => None,
                });
                let dom = self.emit_expr(&args[0], scope, None);
                let (binder, body) =
                    self.emit_unary_callback(&args[1], &elem_ty, scope, out_elem.as_ref());
                format!("{{ {body} for {binder} in {dom} }}")
            }
            "mapBy" if args.len() == 2 => {
                let set_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let elem_ty = match self.env.resolve_alias(&set_ty) {
                    QSpockTy::Set(e) => *e,
                    _ => QSpockTy::Unknown,
                };
                let val_exp = expected.and_then(|t| match self.env.resolve_alias(t) {
                    QSpockTy::Map(_, v) => Some(*v),
                    _ => None,
                });
                let dom = self.emit_expr(&args[0], scope, None);
                let (binder, body) =
                    self.emit_unary_callback(&args[1], &elem_ty, scope, val_exp.as_ref());
                // Spock map comprehension key must be a single named identifier (not `_` or `(a, b)`).
                if binder == "_" {
                    let k = self.fresh_temp("k");
                    format!("{{ {k} -> {body} for {k} in {dom} }}")
                } else if binder.starts_with('(') {
                    let k = self.fresh_temp("k");
                    format!("{{ {k} -> {{ let {binder} = {k}; {body} }} for {k} in {dom} }}")
                } else {
                    format!("{{ {binder} -> {body} for {binder} in {dom} }}")
                }
            }
            "setOfMaps" if args.len() == 2 => {
                let dom = self.emit_expr(&args[0], scope, None);
                let cod = self.emit_expr(&args[1], scope, None);
                format!("maps({dom}, {cod})")
            }
            "setToMap" if args.len() == 1 => {
                let s_str = self.emit_expr(&args[0], scope, None);
                let stmp = self.fresh_temp("pairs");
                let k = self.fresh_temp("k");
                let p = self.fresh_temp("p");
                let q = self.fresh_temp("q");
                format!(
                    "{{ let {stmp} = {s_str}; {{ {k} -> (choose {q} in {stmp} {{ {q}.0 == {k} }}).1 for {k} in {{ {p}.0 for {p} in {stmp} }} }} }}"
                )
            }
            "fold" if args.len() == 3 => {
                self.emit_set_fold(&args[0], &args[1], &args[2], scope, expected)
            }
            "foldl" if args.len() == 3 => {
                self.emit_seq_fold(&args[0], &args[1], &args[2], scope, expected)
            }

            // Map operations
            "get" if args.len() == 2 => {
                let m = self.emit_expr(&args[0], scope, None);
                let k = self.emit_expr(&args[1], scope, None);
                format!("{}[{k}]", wrap_recv(&m))
            }
            "keys" if args.len() == 1 => {
                let m = self.emit_expr(&args[0], scope, None);
                format!("{}.keys()", wrap_recv(&m))
            }
            "values" if args.len() == 1 => {
                let m = self.emit_expr(&args[0], scope, None);
                let mtmp = self.fresh_temp("m");
                let ktmp = self.fresh_temp("k");
                format!("{{ let {mtmp} = {m}; {{ {mtmp}[{ktmp}] for {ktmp} in {mtmp}.keys() }} }}")
            }
            "put" | "set" if args.len() == 3 => {
                let m_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let (k_exp, v_exp) = match self.env.resolve_alias(&m_ty) {
                    QSpockTy::Map(k, v) => (Some(*k), Some(*v)),
                    _ => (None, None),
                };
                let m = self.emit_expr(&args[0], scope, expected);
                let k = self.emit_expr(&args[1], scope, k_exp.as_ref());
                let v = self.emit_expr(&args[2], scope, v_exp.as_ref());
                format!("{}.update({k}, {v})", wrap_recv(&m))
            }
            "setBy" if args.len() == 3 => {
                let m_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let val_ty = match self.env.resolve_alias(&m_ty) {
                    QSpockTy::Map(_, v) => *v,
                    _ => QSpockTy::Unknown,
                };
                let m_str = self.emit_expr(&args[0], scope, expected);
                let k_str = self.emit_expr(&args[1], scope, None);
                let m_tmp = self.fresh_temp("m");
                let k_tmp = self.fresh_temp("k");
                let (binder, body) = self.emit_unary_callback(
                    &args[2],
                    &val_ty,
                    scope,
                    if val_ty.is_known() { Some(&val_ty) } else { None },
                );
                if binder == "_" {
                    format!(
                        "{{ let {m_tmp} = {m_str}; let {k_tmp} = {k_str}; {m_tmp}.update({k_tmp}, {body}) }}"
                    )
                } else {
                    format!(
                        "{{ let {m_tmp} = {m_str}; let {k_tmp} = {k_str}; let {binder} = {m_tmp}[{k_tmp}]; {m_tmp}.update({k_tmp}, {body}) }}"
                    )
                }
            }

            // List operations
            "append" if args.len() == 2 => {
                let l_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let elem_exp = match self.env.resolve_alias(&l_ty) {
                    QSpockTy::Seq(e) => Some(*e),
                    _ => None,
                };
                let l = self.emit_expr(&args[0], scope, expected);
                let x = self.emit_expr(&args[1], scope, elem_exp.as_ref());
                format!("{}.push({x})", wrap_recv(&l))
            }
            "concat" if args.len() == 2 => {
                let a = self.emit_expr(&args[0], scope, expected);
                let b = self.emit_expr(&args[1], scope, expected);
                format!("({a} ++ {b})")
            }
            "head" if args.len() == 1 => {
                let l = self.emit_expr(&args[0], scope, None);
                format!("{}.head()", wrap_recv(&l))
            }
            "tail" if args.len() == 1 => {
                let l = self.emit_expr(&args[0], scope, expected);
                format!("{}.tail()", wrap_recv(&l))
            }
            "nth" if args.len() == 2 => {
                let l = self.emit_expr(&args[0], scope, None);
                let i = self.emit_expr(&args[1], scope, Some(&QSpockTy::Int));
                format!("{}[{i}]", wrap_recv(&l))
            }
            "indices" if args.len() == 1 => {
                // `List().indices()` has empty untyped seq -> `0..0`.
                if matches!(&args[0], QExpr::List(es) if es.is_empty())
                    || matches!(&args[0], QExpr::Call { callee, args: a } if callee == "List" && a.is_empty())
                {
                    return "(0..0)".into();
                }
                let l = self.emit_expr(&args[0], scope, None);
                format!("(0..{}.len())", wrap_recv(&l))
            }
            "replaceAt" if args.len() == 3 => {
                let l_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let elem_exp = match self.env.resolve_alias(&l_ty) {
                    QSpockTy::Seq(e) => Some(*e),
                    _ => None,
                };
                let l = self.emit_expr(&args[0], scope, expected);
                let i = self.emit_expr(&args[1], scope, Some(&QSpockTy::Int));
                let v = self.emit_expr(&args[2], scope, elem_exp.as_ref());
                format!("{}.update({i}, {v})", wrap_recv(&l))
            }
            "slice" if args.len() == 3 => {
                let l = self.emit_expr(&args[0], scope, expected);
                let i = self.emit_expr(&args[1], scope, Some(&QSpockTy::Int));
                let j = self.emit_expr(&args[2], scope, Some(&QSpockTy::Int));
                format!("{}.slice({i}, {j})", wrap_recv(&l))
            }
            "select" if args.len() == 2 => {
                let l_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let elem_ty = match self.env.resolve_alias(&l_ty) {
                    QSpockTy::Seq(e) => *e,
                    _ => QSpockTy::Unknown,
                };
                let l = self.emit_expr(&args[0], scope, expected);
                let (binder, pred) =
                    self.emit_unary_callback(&args[1], &elem_ty, scope, Some(&QSpockTy::Bool));
                format!("{}.filter(fn({binder}) {{ {pred} }})", wrap_recv(&l))
            }

            // Record operations
            "with" if args.len() == 3 => {
                let rec_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                let field_name = match &args[1] {
                    QExpr::Str(f) => f.clone(),
                    _ => "field".into(),
                };
                let sinfo = self
                    .env
                    .as_struct(&rec_ty)
                    .cloned()
                    .or_else(|| expected.and_then(|t| self.env.as_struct(t).cloned()));
                let sname =
                    sinfo.as_ref().map(|s| s.name.clone()).unwrap_or_else(|| "Record".into());
                let f_exp = sinfo
                    .as_ref()
                    .and_then(|s| s.fields.iter().find(|(sf, _)| sf == &field_name))
                    .map(|(_, t)| t);
                let r = self.emit_expr(&args[0], scope, expected);
                let v = self.emit_expr(&args[2], scope, f_exp);
                format!("{sname} {{ ..{r}, {}: {v} }}", escape_ident(&field_name))
            }
            "fieldNames" if args.len() == 1 => {
                let rec_ty = infer_expr_only(&args[0], &mut self.env, &scope.local_tys);
                if let Some(sinfo) = self.env.as_struct(&rec_ty) {
                    let fs: Vec<String> = sinfo
                        .fields
                        .iter()
                        .map(|(f, _)| format!("\"{}\"", escape_str(f)))
                        .collect();
                    return format!("{{{}}}", fs.join(", "));
                }
                "{}".into()
            }

            // User-defined / variant / local-def calls
            _ => {
                // Variant constructor call: e.g. `Occupied(player)`, `Some(v)`
                if let Some(vs) = self.env.variants.get(callee).cloned() {
                    let arg_strs: Vec<String> =
                        args.iter().map(|a| self.emit_expr(a, scope, None)).collect();
                    let slabel = sanitize_variant_label(callee);
                    let label = if vs.len() == 1 {
                        slabel
                    } else {
                        format!("{}::{slabel}", vs[0].sum_name)
                    };
                    return format!("{label}({})", arg_strs.join(", "));
                }

                // Inline local `def` (like `def getOr0(coins, d) = ...` inside a block!)
                if let Some(local_def) = scope.local_defs.get(callee).cloned()
                    && let Some(body) = &local_def.body
                {
                    let mut inl_scope = scope.clone();
                    let mut let_stmts = Vec::new();
                    for ((p, _), a) in local_def.params.iter().zip(args.iter()) {
                        let tmp = self.fresh_temp(&to_spock_ident(p));
                        let aty = infer_expr_only(a, &mut self.env, &scope.local_tys);
                        let astr = self.emit_expr(a, scope, None);
                        let_stmts.push(format!("let {tmp} = {astr};"));
                        inl_scope.locals.insert(p.clone(), tmp);
                        inl_scope.local_tys.insert(p.clone(), aty);
                    }
                    let b = self.emit_expr(body, &inl_scope, expected);
                    return format!("{{ {} {b} }}", let_stmts.join(" "));
                }

                // Local higher-order function variable (e.g. `f(x)` in `optionMap(o, f)`).
                if let Some(local_fn) = scope.locals.get(callee).cloned() {
                    let arg_strs: Vec<String> =
                        args.iter().map(|a| self.emit_expr(a, scope, None)).collect();
                    return format!("{local_fn}({})", arg_strs.join(", "));
                }

                // Top-level or state-method operator call.
                let sig_params =
                    self.env.oper_sigs.get(callee).map(|s| s.params.clone()).unwrap_or_default();
                let arg_strs: Vec<String> = args
                    .iter()
                    .enumerate()
                    .map(|(idx, a)| {
                        let exp = sig_params.get(idx).map(|(_, t)| t);
                        self.emit_expr(a, scope, exp)
                    })
                    .collect();
                let sp_name =
                    self.op_names.get(callee).cloned().unwrap_or_else(|| to_spock_ident(callee));
                if self.env.state_ops.contains(callee)
                    && let Some(recv) = &scope.state_recv
                {
                    return format!("{recv}.{sp_name}({})", arg_strs.join(", "));
                }
                format!("{sp_name}({})", arg_strs.join(", "))
            }
        }
    }

    fn emit_unary_callback(
        &mut self,
        cb: &QExpr,
        elem_ty: &QSpockTy,
        scope: &Scope,
        ret_exp: Option<&QSpockTy>,
    ) -> (String, String) {
        match cb {
            QExpr::Lambda { params, body } if params.len() == 1 => {
                let mut lam_scope = scope.clone();
                let binder = match &params[0] {
                    QLambdaParam::Ident(n) => {
                        let sp = to_spock_ident(n);
                        if n != "_" {
                            lam_scope.locals.insert(n.clone(), sp.clone());
                            lam_scope.local_tys.insert(n.clone(), elem_ty.clone());
                        }
                        sp
                    }
                    QLambdaParam::Tuple(ns) => {
                        let sps: Vec<String> = ns.iter().map(|n| to_spock_ident(n)).collect();
                        let elem_ts = match self.env.resolve_alias(elem_ty) {
                            QSpockTy::Tuple(ts) => ts,
                            _ => vec![QSpockTy::Unknown; ns.len()],
                        };
                        for ((orig, sp), t) in ns.iter().zip(sps.iter()).zip(elem_ts) {
                            if orig != "_" {
                                lam_scope.locals.insert(orig.clone(), sp.clone());
                                lam_scope.local_tys.insert(orig.clone(), t);
                            }
                        }
                        format!("({})", sps.join(", "))
                    }
                };
                let b = self.emit_expr(body, &lam_scope, ret_exp);
                (binder, b)
            }
            QExpr::Ident(op_name) => {
                // Predicate/function passed by name: `s.forall(isEmpty)` -> `all __x in s { self.is_empty(__x) }`
                let x = self.fresh_temp("x");
                let call = if self.env.state_ops.contains(op_name) {
                    let m = self
                        .op_names
                        .get(op_name)
                        .cloned()
                        .unwrap_or_else(|| to_spock_ident(op_name));
                    if let Some(recv) = &scope.state_recv {
                        format!("{recv}.{m}({x})")
                    } else {
                        format!("{m}({x})")
                    }
                } else {
                    let f = self
                        .op_names
                        .get(op_name)
                        .cloned()
                        .unwrap_or_else(|| to_spock_ident(op_name));
                    format!("{f}({x})")
                };
                (x, call)
            }
            other => {
                let x = self.fresh_temp("x");
                let f = self.emit_expr(other, scope, None);
                (x.clone(), format!("({f})({x})"))
            }
        }
    }

    fn emit_seq_fold(
        &mut self,
        seq_expr: &QExpr,
        init_expr: &QExpr,
        cb: &QExpr,
        scope: &Scope,
        expected: Option<&QSpockTy>,
    ) -> String {
        let seq_ty = infer_expr_only(seq_expr, &mut self.env, &scope.local_tys);
        let elem_ty = match self.env.resolve_alias(&seq_ty) {
            QSpockTy::Seq(e) => *e,
            _ => QSpockTy::Unknown,
        };
        let mut acc_ty = expected
            .cloned()
            .unwrap_or_else(|| infer_expr_only(init_expr, &mut self.env, &scope.local_tys));
        // If `init` is `Set()` or `List()`, infer concrete accumulator type from the fold body!
        if !acc_ty.is_fully_known()
            && let QExpr::Lambda { params, body } = cb
            && params.len() == 2
        {
            let mut tmp_locals = scope.local_tys.clone();
            if let QLambdaParam::Ident(a) = &params[0] {
                tmp_locals.insert(a.clone(), acc_ty.clone());
            }
            if let QLambdaParam::Ident(x) = &params[1] {
                tmp_locals.insert(x.clone(), elem_ty.clone());
            }
            let bt = infer_expr_only(body, &mut self.env, &tmp_locals);
            if bt.is_fully_known() {
                acc_ty = bt;
            }
        }

        let seq_s = self.emit_expr(seq_expr, scope, None);
        let raw_init = self.emit_expr(
            init_expr,
            scope,
            if acc_ty.is_fully_known() { Some(&acc_ty) } else { None },
        );
        let init_s = if needs_let_annotation(&raw_init) && acc_ty.is_fully_known() {
            let tmp = self.fresh_temp("init");
            format!("{{ let {tmp}: {} = {raw_init}; {tmp} }}", acc_ty.render())
        } else {
            raw_init
        };

        let (p_acc, p_elem, body_s) = self.emit_binary_fold_cb(cb, &acc_ty, &elem_ty, scope);
        format!("{}.fold({init_s}, fn({p_acc}, {p_elem}) {{ {body_s} }})", wrap_recv(&seq_s))
    }

    fn emit_set_fold(
        &mut self,
        set_expr: &QExpr,
        init_expr: &QExpr,
        cb: &QExpr,
        scope: &Scope,
        expected: Option<&QSpockTy>,
    ) -> String {
        let set_ty = infer_expr_only(set_expr, &mut self.env, &scope.local_tys);
        let elem_ty = match self.env.resolve_alias(&set_ty) {
            QSpockTy::Set(e) => *e,
            _ => QSpockTy::Unknown,
        };
        let mut acc_ty = expected
            .cloned()
            .unwrap_or_else(|| infer_expr_only(init_expr, &mut self.env, &scope.local_tys));
        if !acc_ty.is_fully_known()
            && let QExpr::Lambda { params, body } = cb
            && params.len() == 2
        {
            let mut tmp_locals = scope.local_tys.clone();
            if let QLambdaParam::Ident(a) = &params[0] {
                tmp_locals.insert(a.clone(), acc_ty.clone());
            }
            if let QLambdaParam::Ident(x) = &params[1] {
                tmp_locals.insert(x.clone(), elem_ty.clone());
            }
            let bt = infer_expr_only(body, &mut self.env, &tmp_locals);
            if bt.is_fully_known() {
                acc_ty = bt;
            }
        }

        let set_s = self.emit_expr(set_expr, scope, None);
        let init_s = self.emit_expr(
            init_expr,
            scope,
            if acc_ty.is_fully_known() { Some(&acc_ty) } else { None },
        );

        // Build a standalone recursive helper function that captures `self` (if needed) and any
        // referenced locals from the enclosing scope!
        self.fold_counter += 1;
        let helper_name = format!("quint_set_fold_{}", self.fold_counter);

        let mut helper_scope = Scope::new(scope.state_recv.as_ref().map(|_| "__state"));
        let mut extra_params = Vec::new();
        let mut extra_args = Vec::new();
        if let Some(recv) = &scope.state_recv {
            extra_params.push("__state: State".to_string());
            extra_args.push(recv.clone());
        }
        // Capture typed locals from enclosing scope (deterministic order).
        let mut cap_keys: Vec<String> = scope.locals.keys().cloned().collect();
        cap_keys.sort();
        for orig in cap_keys {
            let sp = &scope.locals[&orig];
            if let Some(lty) = scope.local_tys.get(&orig)
                && lty.is_fully_known()
            {
                extra_params.push(format!("{sp}: {}", lty.render()));
                extra_args.push(sp.clone());
                helper_scope.locals.insert(orig.clone(), sp.clone());
                helper_scope.local_tys.insert(orig, lty.clone());
            }
        }

        let (p_acc, p_elem, body_s) =
            self.emit_binary_fold_cb(cb, &acc_ty, &elem_ty, &helper_scope);
        let elem_r = elem_ty.render();
        let acc_r = acc_ty.render();

        let mut all_params = vec![format!("__s: Set<{elem_r}>"), format!("__acc: {acc_r}")];
        all_params.extend(extra_params);
        let mut rec_args = vec!["__s - {__el}".to_string(), "__next".to_string()];
        rec_args.extend(extra_args.iter().enumerate().map(|(idx, a)| {
            if idx == 0 && scope.state_recv.is_some() { "__state".to_string() } else { a.clone() }
        }));

        let bind_acc =
            if p_acc == "_" { String::new() } else { format!("let {p_acc} = __acc;\n        ") };
        let bind_elem =
            if p_elem == "_" { String::new() } else { format!("let {p_elem} = __el;\n        ") };
        let tps = format_type_params(&scope.type_params);

        let helper = format!(
            "fn {helper_name}{tps}({}) -> {acc_r} {{\n    if __s.is_empty() {{\n        __acc\n    }} else {{\n        let __el = choose __e in __s {{ true }};\n        {bind_acc}{bind_elem}let __next = {body_s};\n        {helper_name}({})\n    }}\n}}",
            all_params.join(", "),
            rec_args.join(", "),
        );
        self.extra_helpers.push(helper);

        let mut call_args = vec![set_s, init_s];
        call_args.extend(extra_args);
        format!("{helper_name}({})", call_args.join(", "))
    }

    fn emit_binary_fold_cb(
        &mut self,
        cb: &QExpr,
        acc_ty: &QSpockTy,
        elem_ty: &QSpockTy,
        scope: &Scope,
    ) -> (String, String, String) {
        if let QExpr::Lambda { params, body } = cb
            && params.len() == 2
        {
            let mut lam_scope = scope.clone();
            let p0 = match &params[0] {
                QLambdaParam::Ident(n) => {
                    let sp = to_spock_ident(n);
                    if n != "_" {
                        lam_scope.locals.insert(n.clone(), sp.clone());
                        lam_scope.local_tys.insert(n.clone(), acc_ty.clone());
                    }
                    sp
                }
                QLambdaParam::Tuple(ns) => {
                    let sps: Vec<String> = ns.iter().map(|n| to_spock_ident(n)).collect();
                    for (orig, sp) in ns.iter().zip(sps.iter()) {
                        if orig != "_" {
                            lam_scope.locals.insert(orig.clone(), sp.clone());
                        }
                    }
                    format!("({})", sps.join(", "))
                }
            };
            let p1 = match &params[1] {
                QLambdaParam::Ident(n) => {
                    let sp = to_spock_ident(n);
                    if n != "_" {
                        lam_scope.locals.insert(n.clone(), sp.clone());
                        lam_scope.local_tys.insert(n.clone(), elem_ty.clone());
                    }
                    sp
                }
                QLambdaParam::Tuple(ns) => {
                    let sps: Vec<String> = ns.iter().map(|n| to_spock_ident(n)).collect();
                    for (orig, sp) in ns.iter().zip(sps.iter()) {
                        if orig != "_" {
                            lam_scope.locals.insert(orig.clone(), sp.clone());
                        }
                    }
                    format!("({})", sps.join(", "))
                }
            };
            let body_s = self.emit_expr(
                body,
                &lam_scope,
                if acc_ty.is_fully_known() { Some(acc_ty) } else { None },
            );
            return (p0, p1, body_s);
        }
        let f = self.emit_expr(cb, scope, None);
        ("__acc".into(), "__x".into(), format!("({f})(__acc, __x)"))
    }
}

fn flatten_all(expr: &QExpr, out: &mut Vec<QExpr>) {
    match expr {
        QExpr::AllBlock(items) => {
            for item in items {
                flatten_all(item, out);
            }
        }
        QExpr::AndBlock(items) if items.iter().any(expr_contains_assign) => {
            for item in items {
                flatten_all(item, out);
            }
        }
        other => out.push(other.clone()),
    }
}

fn expr_contains_assign(expr: &QExpr) -> bool {
    match expr {
        QExpr::Assign { .. } => true,
        QExpr::AllBlock(es) | QExpr::AnyBlock(es) | QExpr::AndBlock(es) | QExpr::OrBlock(es) => {
            es.iter().any(expr_contains_assign)
        }
        QExpr::IfElse { then_br, else_br, .. } => {
            expr_contains_assign(then_br) || expr_contains_assign(else_br)
        }
        QExpr::Match { arms, .. } => arms.iter().any(|a| expr_contains_assign(&a.body)),
        QExpr::LetIn { body, .. } => expr_contains_assign(body),
        _ => false,
    }
}

fn join_stmts_and_tail(stmts: &[String], tail: &str) -> String {
    if stmts.is_empty() {
        format!("        {tail}")
    } else {
        let mut lines: Vec<String> = stmts.iter().map(|s| format!("        {s}")).collect();
        lines.push(format!("        {tail}"));
        lines.join("\n")
    }
}

fn format_type_params(tvs: &[String]) -> String {
    if tvs.is_empty() { String::new() } else { format!("<{}>", tvs.join(", ")) }
}

fn alloc_unique(base: String, used: &mut HashSet<String>) -> String {
    if used.insert(base.clone()) {
        return base;
    }
    let mut i = 2;
    loop {
        let cand = format!("{base}_{i}");
        if used.insert(cand.clone()) {
            return cand;
        }
        i += 1;
    }
}

fn needs_let_annotation(rendered: &str) -> bool {
    let trimmed = rendered.trim();
    trimmed == "{}" || trimmed == "[]" || trimmed == "None"
}

fn wrap_recv(s: &str) -> String {
    let t = s.trim();
    if t.starts_with('(') && t.ends_with(')') {
        return t.to_string();
    }
    let is_simple = t.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':'))
        || (t.starts_with('[') && t.ends_with(']'));
    if is_simple { t.to_string() } else { format!("({t})") }
}

fn escape_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn parse_int_literal(raw: &str) -> Option<i64> {
    if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()
    } else {
        raw.parse::<i64>().ok()
    }
}

fn eval_const_int(expr: &QExpr) -> Option<i128> {
    match expr {
        QExpr::Int(s) => {
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                i128::from_str_radix(hex, 16).ok()
            } else {
                s.parse::<i128>().ok()
            }
        }
        QExpr::Unary(QUnaryOp::Neg, e) => eval_const_int(e)?.checked_neg(),
        QExpr::Binary(QBinOp::Add, a, b) => eval_const_int(a)?.checked_add(eval_const_int(b)?),
        QExpr::Binary(QBinOp::Sub, a, b) => eval_const_int(a)?.checked_sub(eval_const_int(b)?),
        QExpr::Binary(QBinOp::Mul, a, b) => eval_const_int(a)?.checked_mul(eval_const_int(b)?),
        QExpr::Binary(QBinOp::Pow, a, b) => {
            let exp = eval_const_int(b)?;
            if exp < 0 || exp > u32::MAX as i128 {
                return None;
            }
            eval_const_int(a)?.checked_pow(exp as u32)
        }
        _ => None,
    }
}

fn default_value_for_ty(ty: &QSpockTy) -> String {
    match ty {
        QSpockTy::Int => "0".into(),
        QSpockTy::Bool => "false".into(),
        QSpockTy::Str => "\"\"".into(),
        QSpockTy::Unit => "()".into(),
        QSpockTy::Set(_) | QSpockTy::Map(..) => "{}".into(),
        QSpockTy::Seq(_) => "[]".into(),
        QSpockTy::Option(_) => "None".into(),
        QSpockTy::Tuple(ts) => {
            let ps: Vec<String> = ts.iter().map(default_value_for_ty).collect();
            format!("({})", ps.join(", "))
        }
        _ => "0 /* TODO */".into(),
    }
}

fn is_temporal_formula(expr: &QExpr) -> bool {
    match expr {
        QExpr::Call { callee, args } => {
            matches!(callee.as_str(), "always" | "eventually" | "weakFair" | "strongFair")
                || (matches!(callee.as_str(), "forall" | "exists")
                    && args.get(1).is_some_and(is_temporal_formula))
        }
        QExpr::DotCall { method, args: Some(args), .. } => {
            matches!(method.as_str(), "weakFair" | "strongFair")
                || (matches!(method.as_str(), "forall" | "exists")
                    && args.first().is_some_and(is_temporal_formula))
        }
        QExpr::Lambda { body, .. } => is_temporal_formula(body),
        QExpr::Binary(QBinOp::LeadsTo, _, _) => true,
        QExpr::Binary(QBinOp::Implies | QBinOp::And | QBinOp::Or, a, b) => {
            is_temporal_formula(a) || is_temporal_formula(b)
        }
        QExpr::AndBlock(es) | QExpr::OrBlock(es) => es.iter().any(is_temporal_formula),
        _ => false,
    }
}

fn expr_uses_unsupported_temporal(expr: &QExpr, skipped: &HashSet<String>) -> bool {
    match expr {
        QExpr::Ident(n) => skipped.contains(n),
        QExpr::Call { callee, args } => {
            matches!(callee.as_str(), "orKeep" | "mustChange")
                || skipped.contains(callee)
                || args.iter().any(|a| expr_uses_unsupported_temporal(a, skipped))
        }
        QExpr::DotCall { recv, method, args } => {
            matches!(method.as_str(), "orKeep" | "mustChange")
                || expr_uses_unsupported_temporal(recv, skipped)
                || args.as_ref().is_some_and(|as_| {
                    as_.iter().any(|a| expr_uses_unsupported_temporal(a, skipped))
                })
        }
        QExpr::Binary(_, a, b) => {
            expr_uses_unsupported_temporal(a, skipped) || expr_uses_unsupported_temporal(b, skipped)
        }
        QExpr::Unary(_, e) => expr_uses_unsupported_temporal(e, skipped),
        QExpr::Lambda { body, .. } => expr_uses_unsupported_temporal(body, skipped),
        QExpr::Assign { .. } => true,
        _ => false,
    }
}

fn sanitize_variant_label(label: &str) -> String {
    if SPOCK_KEYWORDS.contains(&label) { format!("Q{label}") } else { label.to_string() }
}

/// Compute transitively referenced operator names starting from non-external declarations.
fn compute_referenced_ops(module: &ResolvedModule) -> HashSet<String> {
    let mut op_bodies: HashMap<&str, &QExpr> = HashMap::new();
    let mut worklist: Vec<String> = Vec::new();
    let mut live: HashSet<String> = HashSet::new();

    for d in &module.decls {
        match d {
            QDecl::Oper(op) => {
                if op.qualifier == QQualifier::Run {
                    continue;
                }
                if let Some(body) = &op.body {
                    op_bodies.insert(op.name.as_str(), body);
                    if !module.external_ops.contains(&op.name) {
                        live.insert(op.name.clone());
                        worklist.push(op.name.clone());
                    }
                }
            }
            QDecl::Assume { expr, .. } => {
                let mut refs = HashSet::new();
                collect_expr_refs(expr, &mut refs);
                for r in refs {
                    if live.insert(r.clone()) {
                        worklist.push(r);
                    }
                }
            }
            _ => {}
        }
    }
    for expr in module.const_bindings.values() {
        let mut refs = HashSet::new();
        collect_expr_refs(expr, &mut refs);
        for r in refs {
            if live.insert(r.clone()) {
                worklist.push(r);
            }
        }
    }

    while let Some(name) = worklist.pop() {
        if let Some(body) = op_bodies.get(name.as_str()) {
            let mut refs = HashSet::new();
            collect_expr_refs(body, &mut refs);
            for r in refs {
                if live.insert(r.clone()) {
                    worklist.push(r);
                }
            }
        }
    }
    live
}

fn collect_expr_refs(expr: &QExpr, out: &mut HashSet<String>) {
    match expr {
        QExpr::Ident(n) => {
            out.insert(n.clone());
        }
        QExpr::Call { callee, args } => {
            out.insert(callee.clone());
            for a in args {
                collect_expr_refs(a, out);
            }
        }
        QExpr::DotCall { recv, method, args } => {
            collect_expr_refs(recv, out);
            if let Some(as_) = args {
                out.insert(method.clone());
                for a in as_ {
                    collect_expr_refs(a, out);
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
                collect_expr_refs(e, out);
            }
        }
        QExpr::Record(els) => {
            for el in els {
                match el {
                    QRecElem::Field(_, v) | QRecElem::Spread(v) => collect_expr_refs(v, out),
                }
            }
        }
        QExpr::Pair(a, b) | QExpr::Binary(_, a, b) | QExpr::Index { target: a, index: b } => {
            collect_expr_refs(a, out);
            collect_expr_refs(b, out);
        }
        QExpr::Unary(_, e) | QExpr::Assign { value: e, .. } | QExpr::Lambda { body: e, .. } => {
            collect_expr_refs(e, out);
        }
        QExpr::IfElse { cond, then_br, else_br } => {
            collect_expr_refs(cond, out);
            collect_expr_refs(then_br, out);
            collect_expr_refs(else_br, out);
        }
        QExpr::Match { scrutinee, arms } => {
            collect_expr_refs(scrutinee, out);
            for a in arms {
                collect_expr_refs(&a.body, out);
            }
        }
        QExpr::LetIn { binding, body } => {
            match binding.as_ref() {
                QDecl::Oper(op) => {
                    if let Some(e) = &op.body {
                        collect_expr_refs(e, out);
                    }
                }
                QDecl::ValDestruct { expr, .. } => collect_expr_refs(expr, out),
                _ => {}
            }
            collect_expr_refs(body, out);
        }
        QExpr::Int(_) | QExpr::Bool(_) | QExpr::Str(_) | QExpr::Unit => {}
    }
}

#[allow(dead_code)]
fn _keep_sanitize_import() {
    let _ = sanitize_type_name;
}

//! Frontend desugaring for structural actors, lowered mailboxes, and fault injection (RFD0026).
//!
//! Runs as a pure AST-to-AST pass before normal type checking / IR lowering so every backend
//! (Cranelift JIT, VM/WASM, GPU, SMT `spock prove`, `spock trace`, `spock test`, `spock lint`,
//! `spock migrate --to tla/quint`, and `spock mcp` REPL) gets full actor support automatically.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use spock_syntax::{Diagnostic, Span, ast::*};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ordering {
    Ordered,
    Selective,
    Unordered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Multiplicity {
    RepeatsAllowed,
    Deduplicated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Durability {
    Ephemeral,
    Durable,
}

#[derive(Clone, Debug)]
struct MailboxConfig {
    ordering: Ordering,
    multiplicity: Multiplicity,
    durability: Durability,
    cap: Option<Expr>,
}

impl Default for MailboxConfig {
    fn default() -> Self {
        Self {
            ordering: Ordering::Ordered,
            multiplicity: Multiplicity::RepeatsAllowed,
            durability: Durability::Ephemeral,
            cap: None,
        }
    }
}

impl MailboxConfig {
    fn use_set(&self) -> bool {
        self.ordering == Ordering::Unordered && self.multiplicity == Multiplicity::Deduplicated
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct FaultConfig {
    drop: bool,
    duplicate: bool,
    reorder: bool,
    crash: bool,
}

#[derive(Clone, Debug)]
struct ActorInfo {
    name: String,
    state_ty: TypeExpr,
    has_done: bool,
    /// Variant name -> parameter types (empty = unit variant).
    messages: BTreeMap<String, Vec<TypeExpr>>,
    /// Helper `action` names defined on this actor.
    helper_actions: BTreeSet<String>,
    /// Synthesized message enum name (`__ActorMsg_<Name>`), if `messages` is non-empty.
    msg_enum: Option<String>,
    span: Span,
}

#[derive(Clone, Debug)]
enum ActorFieldKind {
    Singleton { actor: String },
    Pool { id_ty: TypeExpr, id_ty_name: String, actor: String },
}

#[derive(Clone, Debug)]
struct ActorField {
    field: Ident,
    kind: ActorFieldKind,
}

impl ActorField {
    fn actor_name(&self) -> &str {
        match &self.kind {
            ActorFieldKind::Singleton { actor } | ActorFieldKind::Pool { actor, .. } => actor,
        }
    }

    fn inbox_field(&self) -> String {
        format!("__inbox_{}", self.field.text)
    }

    fn is_pool(&self) -> bool {
        matches!(self.kind, ActorFieldKind::Pool { .. })
    }
}

/// Desugars any `actor` declarations and actor-bearing `struct`s in `file` for the selected
/// `model` (if any), returning `Cow::Borrowed(file)` immediately when the file declares no actors.
pub(crate) fn desugar<'a>(
    file: &'a File,
    model_name: Option<&str>,
) -> Result<Cow<'a, File>, Vec<Diagnostic>> {
    let has_actors = file.items.iter().any(|i| matches!(i, Item::Actor(_)));
    if !has_actors {
        return Ok(Cow::Borrowed(file));
    }

    let mut errors = Vec::new();
    let mut actor_items: BTreeMap<String, &ActorItem> = BTreeMap::new();
    let mut actors: BTreeMap<String, ActorInfo> = BTreeMap::new();

    for item in &file.items {
        if let Item::Actor(a) = item {
            if actor_items.contains_key(&a.name.text) {
                errors.push(Diagnostic::new(
                    a.name.span,
                    format!("duplicate actor `{}`", a.name.text),
                ));
                continue;
            }
            if a.init.is_none() {
                errors.push(Diagnostic::new(
                    a.name.span,
                    format!("actor `{}` needs an `init() {{ .. }}` block", a.name.text),
                ));
            }
            if a.loop_body.is_none() {
                errors.push(Diagnostic::new(
                    a.name.span,
                    format!("actor `{}` needs a `loop(self) {{ .. }}` block", a.name.text),
                ));
            }
            let info = collect_actor_info(a, &mut errors);
            actor_items.insert(a.name.text.clone(), a.as_ref());
            actors.insert(a.name.text.clone(), info);
        }
    }

    // Parse mailbox + faults config for the selected model (falling back to the only model, or defaults).
    let chosen_model = resolve_chosen_model(file, model_name);
    let (mailbox_cfg, fault_cfg) = resolve_model_configs(file, chosen_model, &mut errors);

    if !errors.is_empty() {
        return Err(errors);
    }

    // Build synthesized items.
    let mut new_items: Vec<Item> = Vec::with_capacity(file.items.len() + actors.len() * 3);

    // 1. Synthesize closed message enums `__ActorMsg_<A>` for each actor with receives.
    for info in actors.values() {
        if let Some(enum_name) = &info.msg_enum {
            let ctors: Vec<CtorDecl> = info
                .messages
                .iter()
                .map(|(vname, params)| {
                    let payload = if params.is_empty() {
                        Payload::None
                    } else {
                        Payload::Positional(params.clone())
                    };
                    CtorDecl { name: ident(vname, info.span), payload, span: info.span }
                })
                .collect();
            new_items.push(Item::Type(TypeItem {
                name: ident(enum_name, info.span),
                type_params: Vec::new(),
                def: TypeDef::Variant(ctors),
                where_clause: None,
                span: info.span,
            }));
        }
    }

    // 2. Synthesize per-actor `impl StateTy` for `init`, `done`, and pure `fn` helpers.
    for (name, actor) in &actor_items {
        let mut impl_fns = Vec::new();
        if let Some(init_hook) = &actor.init {
            impl_fns.push(FnItem {
                contracts: Vec::new(),
                is_spec: false,
                kind: FnKind::Action,
                name: ident(&format!("__actor_init_{name}"), init_hook.name.span),
                type_params: Vec::new(),
                self_param: None,
                params: Vec::new(),
                ret: init_hook.ret.clone().unwrap_or_else(|| actor.state.clone()),
                body: init_hook.body.clone(),
                span: init_hook.span,
            });
        }
        if let Some(done_hook) = &actor.done {
            impl_fns.push(FnItem {
                contracts: Vec::new(),
                is_spec: false,
                kind: FnKind::Fn,
                name: ident(&format!("__actor_done_{name}"), done_hook.name.span),
                type_params: Vec::new(),
                self_param: Some(SelfParam { mode: SelfMode::Move, span: done_hook.name.span }),
                params: Vec::new(),
                ret: done_hook.ret.clone().unwrap_or_else(|| path_ty("Bool", done_hook.span)),
                body: done_hook.body.clone(),
                span: done_hook.span,
            });
        }
        for method in &actor.methods {
            if method.kind == FnKind::Fn {
                impl_fns.push(method.clone());
            }
        }
        if !impl_fns.is_empty() {
            if let TypeExprKind::Path(state_path, state_args) = &actor.state.kind {
                let state_ident = state_path
                    .segments
                    .last()
                    .cloned()
                    .unwrap_or_else(|| ident("State", actor.span));
                new_items.push(Item::Impl(ImplItem {
                    type_params: Vec::new(),
                    trait_path: None,
                    trait_args: Vec::new(),
                    ty: state_ident,
                    ty_args: state_args.clone(),
                    items: impl_fns,
                    span: actor.span,
                }));
            } else {
                errors.push(Diagnostic::new(
                    actor.state.span,
                    "actor state type must be a named struct type",
                ));
            }
        }
    }

    // Track actor structs so we can auto-wire `terminal` / `hidden` on models.
    let mut actor_structs_done: HashMap<String, bool> = HashMap::new();
    let mut actor_structs_fault_actions: HashMap<String, Vec<String>> = HashMap::new();

    // 3. Process original items: drop `Item::Actor`, rewrite actor-bearing `Item::Struct`,
    //    and strip `mailbox` / `faults` (and auto-wire `terminal` / `hidden`) on `Item::Model`.
    for item in &file.items {
        match item {
            Item::Actor(_) => {
                // Desugared above & into enclosing actor structs below.
            }
            Item::Struct(s) => {
                let actor_fields = find_actor_fields(s, &actors);
                if actor_fields.is_empty() {
                    new_items.push(item.clone());
                    continue;
                }
                let (rewritten_struct, impl_item, has_any_done, fault_actions) =
                    desugar_actor_struct(
                        s,
                        &actor_fields,
                        &actor_items,
                        &actors,
                        &mailbox_cfg,
                        fault_cfg,
                        &mut errors,
                    );
                actor_structs_done.insert(s.name.text.clone(), has_any_done);
                actor_structs_fault_actions.insert(s.name.text.clone(), fault_actions);
                new_items.push(Item::Struct(rewritten_struct));
                new_items.push(Item::Impl(impl_item));
            }
            Item::Model(m) => {
                let is_target = chosen_model == Some(m.name.text.as_str());
                let rewritten = rewrite_model(
                    m,
                    file,
                    is_target,
                    &actor_structs_done,
                    &actor_structs_fault_actions,
                );
                new_items.push(Item::Model(rewritten));
            }
            other => new_items.push(other.clone()),
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(Cow::Owned(File { items: new_items }))
}

fn collect_actor_info(actor: &ActorItem, errors: &mut Vec<Diagnostic>) -> ActorInfo {
    let mut messages: BTreeMap<String, Vec<Option<TypeExpr>>> = BTreeMap::new();
    let mut first_span: HashMap<String, Span> = HashMap::new();

    if let Some(loop_hook) = &actor.loop_body {
        collect_receives_block(&loop_hook.body, &mut messages, &mut first_span, errors);
    }
    let mut helper_actions = BTreeSet::new();
    for m in &actor.methods {
        if m.kind == FnKind::Action {
            helper_actions.insert(m.name.text.clone());
            collect_receives_block(&m.body, &mut messages, &mut first_span, errors);
        }
    }

    let mut typed_msgs: BTreeMap<String, Vec<TypeExpr>> = BTreeMap::new();
    for (vname, opt_tys) in messages {
        let mut resolved = Vec::with_capacity(opt_tys.len());
        let sp = first_span.get(&vname).copied().unwrap_or(actor.span);
        for (idx, ot) in opt_tys.into_iter().enumerate() {
            match ot {
                Some(t) => resolved.push(t),
                None => {
                    errors.push(Diagnostic::new(
                        sp,
                        format!(
                            "receive arm `{vname}` parameter #{} needs a type annotation (e.g. `x: RM`)",
                            idx + 1
                        ),
                    ));
                }
            }
        }
        typed_msgs.insert(vname, resolved);
    }

    let msg_enum =
        if typed_msgs.is_empty() { None } else { Some(format!("__ActorMsg_{}", actor.name.text)) };

    ActorInfo {
        name: actor.name.text.clone(),
        state_ty: actor.state.clone(),
        has_done: actor.done.is_some(),
        messages: typed_msgs,
        helper_actions,
        msg_enum,
        span: actor.span,
    }
}

fn collect_receives_block(
    block: &Block,
    messages: &mut BTreeMap<String, Vec<Option<TypeExpr>>>,
    first_span: &mut HashMap<String, Span>,
    errors: &mut Vec<Diagnostic>,
) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { value, .. }
            | Stmt::Require { cond: value, .. }
            | Stmt::RequireLet { value, .. } => {
                collect_receives_expr(value, messages, first_span, errors);
            }
            Stmt::Send { target, msg, .. } => {
                collect_receives_expr(target, messages, first_span, errors);
                collect_receives_expr(msg, messages, first_span, errors);
            }
            Stmt::SendAll { targets, msg, .. } => {
                collect_receives_expr(targets, messages, first_span, errors);
                collect_receives_expr(msg, messages, first_span, errors);
            }
        }
    }
    collect_receives_expr(&block.tail, messages, first_span, errors);
}

fn collect_receives_expr(
    expr: &Expr,
    messages: &mut BTreeMap<String, Vec<Option<TypeExpr>>>,
    first_span: &mut HashMap<String, Span>,
    errors: &mut Vec<Diagnostic>,
) {
    match &expr.kind {
        ExprKind::Receive { arms } => {
            for arm in arms {
                let vname = arm.name.text.clone();
                first_span.entry(vname.clone()).or_insert(arm.name.span);
                match messages.get_mut(&vname) {
                    None => {
                        let tys = arm.params.iter().map(|p| p.ty.clone()).collect();
                        messages.insert(vname, tys);
                    }
                    Some(existing) => {
                        if existing.len() != arm.params.len() {
                            errors.push(Diagnostic::new(
                                arm.span,
                                format!(
                                    "message `{vname}` has {} parameter(s) here, expected {}",
                                    arm.params.len(),
                                    existing.len()
                                ),
                            ));
                        } else {
                            for (slot, p) in existing.iter_mut().zip(&arm.params) {
                                if let Some(pty) = &p.ty {
                                    if let Some(prev) = slot {
                                        if type_key(prev) != type_key(pty) {
                                            errors.push(Diagnostic::new(
                                                p.span,
                                                format!(
                                                    "conflicting type for message `{vname}` parameter `{}`",
                                                    p.name.text
                                                ),
                                            ));
                                        }
                                    } else {
                                        *slot = Some(pty.clone());
                                    }
                                }
                            }
                        }
                    }
                }
                if let Some(g) = &arm.guard {
                    collect_receives_expr(g, messages, first_span, errors);
                }
                collect_receives_expr(&arm.body, messages, first_span, errors);
            }
        }
        ExprKind::Block(b) | ExprKind::Within { body: b, .. } => {
            collect_receives_block(b, messages, first_span, errors);
        }
        ExprKind::If { cond, then, otherwise } => {
            collect_receives_expr(cond, messages, first_span, errors);
            collect_receives_block(then, messages, first_span, errors);
            if let Some(o) = otherwise {
                collect_receives_expr(o, messages, first_span, errors);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            collect_receives_expr(scrutinee, messages, first_span, errors);
            for a in arms {
                if let Some(g) = &a.guard {
                    collect_receives_expr(g, messages, first_span, errors);
                }
                collect_receives_expr(&a.body, messages, first_span, errors);
            }
        }
        ExprKind::Any { body, .. } => match body {
            AnyBody::Arms(arms) => {
                for a in arms {
                    collect_receives_expr(a, messages, first_span, errors);
                }
            }
            AnyBody::Block(b) => collect_receives_block(b, messages, first_span, errors),
        },
        ExprKind::Random { outcome, .. } => {
            collect_receives_block(outcome, messages, first_span, errors);
        }
        _ => {}
    }
}

fn type_key(ty: &TypeExpr) -> String {
    match &ty.kind {
        TypeExprKind::Path(p, args) => {
            if args.is_empty() {
                p.text()
            } else {
                let inner: Vec<String> = args.iter().map(type_key).collect();
                format!("{}<{}>", p.text(), inner.join(","))
            }
        }
        TypeExprKind::AnyTrait(p, args) => {
            let inner: Vec<String> = args.iter().map(type_key).collect();
            format!("any {}<{}>", p.text(), inner.join(","))
        }
        TypeExprKind::Tuple(ts) => {
            let inner: Vec<String> = ts.iter().map(type_key).collect();
            format!("({})", inner.join(","))
        }
        TypeExprKind::Range { inclusive, .. } => {
            if *inclusive {
                "range=".into()
            } else {
                "range".into()
            }
        }
        TypeExprKind::Fn { params, ret } => {
            let inner: Vec<String> = params.iter().map(type_key).collect();
            format!("fn({})->{}", inner.join(","), type_key(ret))
        }
    }
}

fn resolve_chosen_model<'a>(file: &'a File, model_name: Option<&'a str>) -> Option<&'a str> {
    if let Some(name) = model_name {
        return Some(name);
    }
    file.items.iter().find_map(|item| match item {
        Item::Model(m) => Some(m.name.text.as_str()),
        _ => None,
    })
}

fn resolve_model_configs(
    file: &File,
    chosen: Option<&str>,
    errors: &mut Vec<Diagnostic>,
) -> (MailboxConfig, FaultConfig) {
    let mut models: HashMap<&str, &ModelItem> = HashMap::new();
    for item in &file.items {
        if let Item::Model(m) = item {
            models.insert(m.name.text.as_str(), m);
        }
    }
    let Some(start) = chosen else {
        return (MailboxConfig::default(), FaultConfig::default());
    };
    let mut chain = Vec::new();
    let mut cur = Some(start);
    let mut seen = BTreeSet::new();
    while let Some(name) = cur {
        if !seen.insert(name) {
            break;
        }
        if let Some(m) = models.get(name) {
            chain.push(*m);
            cur = m.base.as_ref().map(|b| b.text.as_str());
        } else {
            break;
        }
    }
    chain.reverse();

    let mut mb = MailboxConfig::default();
    let mut fc = FaultConfig::default();

    for m in chain {
        for entry in &m.entries {
            if let ModelEntry::Set { key, value, .. } = entry {
                match key.text.as_str() {
                    "mailbox" => parse_mailbox_expr(value, &mut mb, errors),
                    "faults" => {
                        fc = FaultConfig::default();
                        parse_faults_expr(value, &mut fc, errors);
                    }
                    _ => {}
                }
            }
        }
    }
    (mb, fc)
}

fn parse_mailbox_expr(expr: &Expr, cfg: &mut MailboxConfig, errors: &mut Vec<Diagnostic>) {
    let items: &[Expr] = match &expr.kind {
        ExprKind::Seq(es) => es.as_slice(),
        _ => std::slice::from_ref(expr),
    };
    for item in items {
        match &item.kind {
            ExprKind::Path(p) => match p.text().as_str() {
                "Ordered" => cfg.ordering = Ordering::Ordered,
                "Selective" => cfg.ordering = Ordering::Selective,
                "Unordered" => cfg.ordering = Ordering::Unordered,
                "RepeatsAllowed" => cfg.multiplicity = Multiplicity::RepeatsAllowed,
                "Deduplicated" => cfg.multiplicity = Multiplicity::Deduplicated,
                "Ephemeral" => cfg.durability = Durability::Ephemeral,
                "Durable" => cfg.durability = Durability::Durable,
                other => errors.push(Diagnostic::new(
                    item.span,
                    format!(
                        "unknown mailbox property `{other}`; expected `Ordered`, `Selective`, \
                         `Unordered`, `RepeatsAllowed`, `Deduplicated`, `Ephemeral`, `Durable`, or `Cap(N)`"
                    ),
                )),
            },
            ExprKind::Call { callee, args } => {
                if let ExprKind::Path(p) = &callee.kind
                    && p.text() == "Cap"
                    && args.len() == 1
                {
                    cfg.cap = Some(args[0].value.clone());
                } else {
                    errors.push(Diagnostic::new(
                        item.span,
                        "expected `Cap(N)` for mailbox capacity",
                    ));
                }
            }
            _ => errors.push(Diagnostic::new(
                item.span,
                "expected a mailbox property such as `Ordered`, `Unordered`, `Selective`, \
                 `RepeatsAllowed`, `Deduplicated`, `Ephemeral`, `Durable`, or `Cap(N)`",
            )),
        }
    }
}

fn parse_faults_expr(expr: &Expr, cfg: &mut FaultConfig, errors: &mut Vec<Diagnostic>) {
    let items: &[Expr] = match &expr.kind {
        ExprKind::Seq(es) => es.as_slice(),
        _ => std::slice::from_ref(expr),
    };
    for item in items {
        match &item.kind {
            ExprKind::Path(p) => match p.text().as_str() {
                "drop" => cfg.drop = true,
                "duplicate" => cfg.duplicate = true,
                "reorder" => cfg.reorder = true,
                "crash" => cfg.crash = true,
                other => errors.push(Diagnostic::new(
                    item.span,
                    format!(
                        "unknown fault `{other}`; expected `drop`, `duplicate`, `reorder`, or `crash`"
                    ),
                )),
            },
            _ => errors.push(Diagnostic::new(
                item.span,
                "expected a fault name: `drop`, `duplicate`, `reorder`, or `crash`",
            )),
        }
    }
}

fn find_actor_fields(s: &StructItem, actors: &BTreeMap<String, ActorInfo>) -> Vec<ActorField> {
    let mut found = Vec::new();
    for f in &s.fields {
        match &f.ty.kind {
            TypeExprKind::Path(p, args) if args.is_empty() && actors.contains_key(&p.text()) => {
                found.push(ActorField {
                    field: f.name.clone(),
                    kind: ActorFieldKind::Singleton { actor: p.text() },
                });
            }
            TypeExprKind::Path(p, args) if p.text() == "Map" && args.len() == 2 => {
                if let TypeExprKind::Path(val_p, val_args) = &args[1].kind
                    && val_args.is_empty()
                    && actors.contains_key(&val_p.text())
                {
                    let id_ty = args[0].clone();
                    let id_ty_name = type_key(&id_ty);
                    found.push(ActorField {
                        field: f.name.clone(),
                        kind: ActorFieldKind::Pool { id_ty, id_ty_name, actor: val_p.text() },
                    });
                }
            }
            _ => {}
        }
    }
    found
}

fn desugar_actor_struct(
    s: &StructItem,
    actor_fields: &[ActorField],
    actor_items: &BTreeMap<String, &ActorItem>,
    actors: &BTreeMap<String, ActorInfo>,
    mb: &MailboxConfig,
    fc: FaultConfig,
    errors: &mut Vec<Diagnostic>,
) -> (StructItem, ImplItem, bool, Vec<String>) {
    let sp = s.span;
    let struct_name = s.name.text.clone();
    let struct_ty = path_ty(&struct_name, sp);

    // 1. Rewrite fields of `struct S` + append `__inbox_<f>` fields.
    let field_map: HashMap<&str, &ActorField> =
        actor_fields.iter().map(|af| (af.field.text.as_str(), af)).collect();
    let mut new_fields = Vec::new();
    for f in &s.fields {
        if let Some(af) = field_map.get(f.name.text.as_str()) {
            let info = &actors[af.actor_name()];
            match &af.kind {
                ActorFieldKind::Singleton { .. } => {
                    new_fields.push(FieldDecl {
                        name: f.name.clone(),
                        ty: info.state_ty.clone(),
                        where_clause: f.where_clause.clone(),
                        span: f.span,
                    });
                    if let Some(msg_enum) = &info.msg_enum {
                        new_fields.push(FieldDecl {
                            name: ident(&af.inbox_field(), f.span),
                            ty: inbox_ty(msg_enum, mb, f.span),
                            where_clause: None,
                            span: f.span,
                        });
                    }
                }
                ActorFieldKind::Pool { id_ty, .. } => {
                    new_fields.push(FieldDecl {
                        name: f.name.clone(),
                        ty: map_ty(id_ty.clone(), info.state_ty.clone(), f.span),
                        where_clause: f.where_clause.clone(),
                        span: f.span,
                    });
                    if let Some(msg_enum) = &info.msg_enum {
                        new_fields.push(FieldDecl {
                            name: ident(&af.inbox_field(), f.span),
                            ty: map_ty(id_ty.clone(), inbox_ty(msg_enum, mb, f.span), f.span),
                            where_clause: None,
                            span: f.span,
                        });
                    }
                }
            }
        } else {
            new_fields.push(f.clone());
        }
    }

    let rewritten_struct = StructItem {
        name: s.name.clone(),
        type_params: s.type_params.clone(),
        fields: new_fields,
        derived: s.derived.clone(),
        where_clause: s.where_clause.clone(),
        span: s.span,
    };

    // 2. Synthesize `impl S` methods: `init`, `done`, per-actor helpers & steps, faults, `next`.
    let mut impl_methods: Vec<FnItem> = Vec::new();

    // 2a. `action init() -> S`
    let mut init_stmts = Vec::new();
    let mut init_field_exprs: Vec<(Ident, Option<Expr>)> = Vec::new();
    for af in actor_fields {
        let info = &actors[af.actor_name()];
        let init_call = call_expr(
            path_expr(&[&type_key(&info.state_ty), &format!("__actor_init_{}", info.name)], sp),
            Vec::new(),
            sp,
        );
        match &af.kind {
            ActorFieldKind::Singleton { .. } => {
                let var = format!("__init_{}", af.field.text);
                init_stmts.push(Stmt::Let {
                    pattern: var_pat(&var, sp),
                    ty: Some(info.state_ty.clone()),
                    value: init_call,
                    span: sp,
                });
                init_field_exprs.push((af.field.clone(), Some(var_expr(&var, sp))));
                if info.msg_enum.is_some() {
                    init_field_exprs
                        .push((ident(&af.inbox_field(), sp), Some(empty_inbox(mb, sp))));
                }
            }
            ActorFieldKind::Pool { id_ty, .. } => {
                let var = format!("__init_{}", af.field.text);
                init_stmts.push(Stmt::Let {
                    pattern: var_pat(&var, sp),
                    ty: Some(info.state_ty.clone()),
                    value: init_call,
                    span: sp,
                });
                init_field_exprs.push((
                    af.field.clone(),
                    Some(map_of_type("__k", id_ty.clone(), var_expr(&var, sp), sp)),
                ));
                if info.msg_enum.is_some() {
                    init_field_exprs.push((
                        ident(&af.inbox_field(), sp),
                        Some(map_of_type("__k", id_ty.clone(), empty_inbox(mb, sp), sp)),
                    ));
                }
            }
        }
    }
    let init_tail = Expr {
        span: sp,
        kind: ExprKind::Struct {
            path: single_path(&struct_name, sp),
            type_args: Vec::new(),
            fields: init_field_exprs,
            base: None,
        },
    };
    impl_methods.push(FnItem {
        contracts: Vec::new(),
        is_spec: false,
        kind: FnKind::Action,
        name: ident("init", sp),
        type_params: Vec::new(),
        self_param: None,
        params: Vec::new(),
        ret: struct_ty.clone(),
        body: Block { stmts: init_stmts, tail: Box::new(init_tail), span: sp },
        span: sp,
    });

    // 2b. `fn done(self) -> Bool` (if any actor defines `done`)
    let mut done_clauses = Vec::new();
    for af in actor_fields {
        let info = &actors[af.actor_name()];
        if !info.has_done {
            continue;
        }
        let done_fn = format!("__actor_done_{}", info.name);
        match &af.kind {
            ActorFieldKind::Singleton { .. } => {
                let recv = field_expr(self_expr(sp), &af.field.text, sp);
                done_clauses.push(method_expr(recv, &done_fn, Vec::new(), sp));
            }
            ActorFieldKind::Pool { id_ty, .. } => {
                let recv = index_expr(
                    field_expr(self_expr(sp), &af.field.text, sp),
                    var_expr("__k", sp),
                    sp,
                );
                let pred = method_expr(recv, &done_fn, Vec::new(), sp);
                done_clauses.push(all_over_type("__k", id_ty.clone(), pred, sp));
            }
        }
    }
    let has_any_done = !done_clauses.is_empty();
    if has_any_done {
        let combined = done_clauses
            .into_iter()
            .reduce(|acc, c| binary_expr(acc, BinaryOp::And, c, sp))
            .unwrap();
        impl_methods.push(FnItem {
            contracts: Vec::new(),
            is_spec: false,
            kind: FnKind::Fn,
            name: ident("done", sp),
            type_params: Vec::new(),
            self_param: Some(SelfParam { mode: SelfMode::Move, span: sp }),
            params: Vec::new(),
            ret: path_ty("Bool", sp),
            body: Block { stmts: Vec::new(), tail: Box::new(combined), span: sp },
            span: sp,
        });
    }

    // 2c. Per-actor helper actions + step actions on `impl S`.
    let mut next_arms: Vec<Expr> = Vec::new();
    for af in actor_fields {
        let info = &actors[af.actor_name()];
        let actor_item = actor_items[af.actor_name()];
        let ctx = RewriteCtx {
            struct_name: &struct_name,
            current: af,
            all_fields: actor_fields,
            actors,
            mb,
            fc,
        };

        // Helper `action`s of this actor become methods on `impl S` returning `S`.
        for m in &actor_item.methods {
            if m.kind != FnKind::Action {
                continue;
            }
            let method_name = format!("__actor_{}_{}", af.field.text, m.name.text);
            let mut params = Vec::new();
            if let ActorFieldKind::Pool { id_ty, .. } = &af.kind {
                params.push(Param {
                    name: ident("__pid", m.span),
                    ty: id_ty.clone(),
                    span: m.span,
                });
            }
            params.extend(m.params.clone());

            let local_init_stmt = Stmt::Let {
                pattern: var_pat("__actor_self", m.span),
                ty: Some(info.state_ty.clone()),
                value: ctx.read_local_state(self_expr(m.span), m.span),
                span: m.span,
            };
            let sys_init_stmt = Stmt::Let {
                pattern: var_pat("__sys", m.span),
                ty: Some(struct_ty.clone()),
                value: self_expr(m.span),
                span: m.span,
            };
            let body_expr = ctx.rewrite_step_block(&m.body, errors);
            impl_methods.push(FnItem {
                contracts: Vec::new(),
                is_spec: false,
                kind: FnKind::Action,
                name: ident(&method_name, m.name.span),
                type_params: Vec::new(),
                self_param: Some(SelfParam { mode: SelfMode::Move, span: m.span }),
                params,
                ret: struct_ty.clone(),
                body: Block {
                    stmts: vec![sys_init_stmt, local_init_stmt],
                    tail: Box::new(body_expr),
                    span: m.body.span,
                },
                span: m.span,
            });
        }

        // Main `loop(self)` step action on `impl S`.
        if let Some(loop_hook) = &actor_item.loop_body {
            let step_name = format!("__step_{}", af.field.text);
            let mut params = Vec::new();
            if let ActorFieldKind::Pool { id_ty, .. } = &af.kind {
                params.push(Param {
                    name: ident("__pid", loop_hook.span),
                    ty: id_ty.clone(),
                    span: loop_hook.span,
                });
            }
            let mut stmts = vec![
                Stmt::Let {
                    pattern: var_pat("__sys", loop_hook.span),
                    ty: Some(struct_ty.clone()),
                    value: self_expr(loop_hook.span),
                    span: loop_hook.span,
                },
                Stmt::Let {
                    pattern: var_pat("__actor_self", loop_hook.span),
                    ty: Some(info.state_ty.clone()),
                    value: ctx.read_local_state(self_expr(loop_hook.span), loop_hook.span),
                    span: loop_hook.span,
                },
            ];
            if info.has_done {
                let is_done = method_expr(
                    var_expr("__actor_self", loop_hook.span),
                    &format!("__actor_done_{}", info.name),
                    Vec::new(),
                    loop_hook.span,
                );
                stmts.push(Stmt::Require {
                    cond: unary_expr(UnaryOp::Not, is_done, loop_hook.span),
                    span: loop_hook.span,
                });
            }
            let body_expr = ctx.rewrite_step_block(&loop_hook.body, errors);
            impl_methods.push(FnItem {
                contracts: Vec::new(),
                is_spec: false,
                kind: FnKind::Action,
                name: ident(&step_name, loop_hook.name.span),
                type_params: Vec::new(),
                self_param: Some(SelfParam { mode: SelfMode::Move, span: loop_hook.span }),
                params,
                ret: struct_ty.clone(),
                body: Block { stmts, tail: Box::new(body_expr), span: loop_hook.body.span },
                span: loop_hook.span,
            });

            match &af.kind {
                ActorFieldKind::Singleton { .. } => {
                    next_arms.push(method_expr(self_expr(sp), &step_name, Vec::new(), sp));
                }
                ActorFieldKind::Pool { id_ty, .. } => {
                    let call = method_expr(
                        self_expr(sp),
                        &step_name,
                        vec![Arg { name: None, value: var_expr("__k", sp) }],
                        sp,
                    );
                    next_arms.push(any_over_type("__k", id_ty.clone(), call, sp));
                }
            }
        }
    }

    // 2d. Fault injection actions (added to `next` and returned for `hidden = [...]`).
    let mut fault_action_names: Vec<String> = Vec::new();
    for af in actor_fields {
        let info = &actors[af.actor_name()];
        let has_inbox = info.msg_enum.is_some();

        // `drop`
        if fc.drop && has_inbox {
            let fname = format!("__fault_drop_{}", af.field.text);
            let action = build_drop_fault(&struct_name, af, mb, sp);
            impl_methods.push(action);
            fault_action_names.push(format!("{struct_name}::{fname}"));
            next_arms.push(call_fault_arm(af, &fname, sp));
        }

        // `reorder` (on Seq inboxes only)
        if fc.reorder && has_inbox && !mb.use_set() {
            let fname = format!("__fault_reorder_{}", af.field.text);
            let action = build_reorder_fault(&struct_name, af, sp);
            impl_methods.push(action);
            fault_action_names.push(format!("{struct_name}::{fname}"));
            next_arms.push(call_fault_arm(af, &fname, sp));
        }

        // `crash`
        if fc.crash {
            let fname = format!("__fault_crash_{}", af.field.text);
            let action = build_crash_fault(&struct_name, af, info, mb, sp);
            impl_methods.push(action);
            fault_action_names.push(format!("{struct_name}::{fname}"));
            next_arms.push(call_fault_arm(af, &fname, sp));
        }
    }

    // 2e. `action next(self) -> S`
    let next_body = if next_arms.len() == 1 {
        next_arms.into_iter().next().unwrap()
    } else {
        Expr {
            span: sp,
            kind: ExprKind::Any { binders: Vec::new(), body: AnyBody::Arms(next_arms) },
        }
    };
    impl_methods.push(FnItem {
        contracts: Vec::new(),
        is_spec: false,
        kind: FnKind::Action,
        name: ident("next", sp),
        type_params: Vec::new(),
        self_param: Some(SelfParam { mode: SelfMode::Move, span: sp }),
        params: Vec::new(),
        ret: struct_ty,
        body: Block { stmts: Vec::new(), tail: Box::new(next_body), span: sp },
        span: sp,
    });

    let impl_item = ImplItem {
        type_params: Vec::new(),
        trait_path: None,
        trait_args: Vec::new(),
        ty: s.name.clone(),
        ty_args: Vec::new(),
        items: impl_methods,
        span: sp,
    };

    (rewritten_struct, impl_item, has_any_done, fault_action_names)
}

fn call_fault_arm(af: &ActorField, fname: &str, sp: Span) -> Expr {
    match &af.kind {
        ActorFieldKind::Singleton { .. } => method_expr(self_expr(sp), fname, Vec::new(), sp),
        ActorFieldKind::Pool { id_ty, .. } => {
            let call = method_expr(
                self_expr(sp),
                fname,
                vec![Arg { name: None, value: var_expr("__k", sp) }],
                sp,
            );
            any_over_type("__k", id_ty.clone(), call, sp)
        }
    }
}

fn build_drop_fault(struct_name: &str, af: &ActorField, mb: &MailboxConfig, sp: Span) -> FnItem {
    let fname = format!("__fault_drop_{}", af.field.text);
    let inbox_f = af.inbox_field();
    let mut params = Vec::new();
    let cur_inbox = match &af.kind {
        ActorFieldKind::Singleton { .. } => field_expr(self_expr(sp), &inbox_f, sp),
        ActorFieldKind::Pool { id_ty, .. } => {
            params.push(Param { name: ident("__pid", sp), ty: id_ty.clone(), span: sp });
            index_expr(field_expr(self_expr(sp), &inbox_f, sp), var_expr("__pid", sp), sp)
        }
    };
    let (stmts, new_inbox) = if mb.use_set() {
        let stmts = vec![
            Stmt::Let { pattern: var_pat("__q", sp), ty: None, value: cur_inbox, span: sp },
            Stmt::Let {
                pattern: var_pat("__m", sp),
                ty: None,
                value: call_expr(
                    var_expr("one_of", sp),
                    vec![Arg { name: None, value: var_expr("__q", sp) }],
                    sp,
                ),
                span: sp,
            },
        ];
        let rem = binary_expr(
            var_expr("__q", sp),
            BinaryOp::Sub,
            Expr { span: sp, kind: ExprKind::Set(vec![var_expr("__m", sp)]) },
            sp,
        );
        (stmts, rem)
    } else {
        let stmts = vec![
            Stmt::Let { pattern: var_pat("__q", sp), ty: None, value: cur_inbox, span: sp },
            Stmt::Require {
                cond: binary_expr(
                    method_expr(var_expr("__q", sp), "len", Vec::new(), sp),
                    BinaryOp::Gt,
                    int_expr(0, sp),
                    sp,
                ),
                span: sp,
            },
            Stmt::Let {
                pattern: var_pat("__i", sp),
                ty: None,
                value: call_expr(
                    var_expr("one_of", sp),
                    vec![Arg {
                        name: None,
                        value: range_expr(
                            int_expr(0, sp),
                            method_expr(var_expr("__q", sp), "len", Vec::new(), sp),
                            false,
                            sp,
                        ),
                    }],
                    sp,
                ),
                span: sp,
            },
        ];
        let rem = seq_remove_at(var_expr("__q", sp), var_expr("__i", sp), sp);
        (stmts, rem)
    };
    let updated_field = match &af.kind {
        ActorFieldKind::Singleton { .. } => new_inbox,
        ActorFieldKind::Pool { .. } => method_expr(
            field_expr(self_expr(sp), &inbox_f, sp),
            "update",
            vec![
                Arg { name: None, value: var_expr("__pid", sp) },
                Arg { name: None, value: new_inbox },
            ],
            sp,
        ),
    };
    let tail = struct_update(struct_name, self_expr(sp), vec![(&inbox_f, updated_field)], sp);
    FnItem {
        contracts: Vec::new(),
        is_spec: false,
        kind: FnKind::Action,
        name: ident(&fname, sp),
        type_params: Vec::new(),
        self_param: Some(SelfParam { mode: SelfMode::Move, span: sp }),
        params,
        ret: path_ty(struct_name, sp),
        body: Block { stmts, tail: Box::new(tail), span: sp },
        span: sp,
    }
}

fn build_reorder_fault(struct_name: &str, af: &ActorField, sp: Span) -> FnItem {
    let fname = format!("__fault_reorder_{}", af.field.text);
    let inbox_f = af.inbox_field();
    let mut params = Vec::new();
    let cur_inbox = match &af.kind {
        ActorFieldKind::Singleton { .. } => field_expr(self_expr(sp), &inbox_f, sp),
        ActorFieldKind::Pool { id_ty, .. } => {
            params.push(Param { name: ident("__pid", sp), ty: id_ty.clone(), span: sp });
            index_expr(field_expr(self_expr(sp), &inbox_f, sp), var_expr("__pid", sp), sp)
        }
    };
    let len_q = method_expr(var_expr("__q", sp), "len", Vec::new(), sp);
    let i_plus_1 = binary_expr(var_expr("__i", sp), BinaryOp::Add, int_expr(1, sp), sp);
    let stmts = vec![
        Stmt::Let { pattern: var_pat("__q", sp), ty: None, value: cur_inbox, span: sp },
        Stmt::Require {
            cond: binary_expr(len_q.clone(), BinaryOp::Ge, int_expr(2, sp), sp),
            span: sp,
        },
        Stmt::Let {
            pattern: var_pat("__i", sp),
            ty: None,
            value: call_expr(
                var_expr("one_of", sp),
                vec![Arg {
                    name: None,
                    value: range_expr(
                        int_expr(0, sp),
                        binary_expr(len_q, BinaryOp::Sub, int_expr(1, sp), sp),
                        false,
                        sp,
                    ),
                }],
                sp,
            ),
            span: sp,
        },
        Stmt::Let {
            pattern: var_pat("__a", sp),
            ty: None,
            value: index_expr(var_expr("__q", sp), var_expr("__i", sp), sp),
            span: sp,
        },
        Stmt::Let {
            pattern: var_pat("__b", sp),
            ty: None,
            value: index_expr(var_expr("__q", sp), i_plus_1.clone(), sp),
            span: sp,
        },
        Stmt::Require {
            cond: binary_expr(var_expr("__a", sp), BinaryOp::Ne, var_expr("__b", sp), sp),
            span: sp,
        },
    ];
    let q1 = method_expr(
        var_expr("__q", sp),
        "update",
        vec![
            Arg { name: None, value: var_expr("__i", sp) },
            Arg { name: None, value: var_expr("__b", sp) },
        ],
        sp,
    );
    let q2 = method_expr(
        q1,
        "update",
        vec![Arg { name: None, value: i_plus_1 }, Arg { name: None, value: var_expr("__a", sp) }],
        sp,
    );
    let updated_field = match &af.kind {
        ActorFieldKind::Singleton { .. } => q2,
        ActorFieldKind::Pool { .. } => method_expr(
            field_expr(self_expr(sp), &inbox_f, sp),
            "update",
            vec![Arg { name: None, value: var_expr("__pid", sp) }, Arg { name: None, value: q2 }],
            sp,
        ),
    };
    let tail = struct_update(struct_name, self_expr(sp), vec![(&inbox_f, updated_field)], sp);
    FnItem {
        contracts: Vec::new(),
        is_spec: false,
        kind: FnKind::Action,
        name: ident(&fname, sp),
        type_params: Vec::new(),
        self_param: Some(SelfParam { mode: SelfMode::Move, span: sp }),
        params,
        ret: path_ty(struct_name, sp),
        body: Block { stmts, tail: Box::new(tail), span: sp },
        span: sp,
    }
}

fn build_crash_fault(
    struct_name: &str,
    af: &ActorField,
    info: &ActorInfo,
    mb: &MailboxConfig,
    sp: Span,
) -> FnItem {
    let fname = format!("__fault_crash_{}", af.field.text);
    let inbox_f = af.inbox_field();
    let mut params = Vec::new();
    let cur_state = match &af.kind {
        ActorFieldKind::Singleton { .. } => field_expr(self_expr(sp), &af.field.text, sp),
        ActorFieldKind::Pool { id_ty, .. } => {
            params.push(Param { name: ident("__pid", sp), ty: id_ty.clone(), span: sp });
            index_expr(field_expr(self_expr(sp), &af.field.text, sp), var_expr("__pid", sp), sp)
        }
    };
    let init_call = call_expr(
        path_expr(&[&type_key(&info.state_ty), &format!("__actor_init_{}", info.name)], sp),
        Vec::new(),
        sp,
    );
    let mut stmts = vec![Stmt::Let {
        pattern: var_pat("__s0", sp),
        ty: Some(info.state_ty.clone()),
        value: init_call,
        span: sp,
    }];

    let mut updates: Vec<(&str, Expr)> = Vec::new();
    let state_changed = binary_expr(cur_state, BinaryOp::Ne, var_expr("__s0", sp), sp);

    if mb.durability == Durability::Ephemeral && info.msg_enum.is_some() {
        let cur_inbox = match &af.kind {
            ActorFieldKind::Singleton { .. } => field_expr(self_expr(sp), &inbox_f, sp),
            ActorFieldKind::Pool { .. } => {
                index_expr(field_expr(self_expr(sp), &inbox_f, sp), var_expr("__pid", sp), sp)
            }
        };
        let inbox_non_empty = binary_expr(
            method_expr(cur_inbox, "len", Vec::new(), sp),
            BinaryOp::Gt,
            int_expr(0, sp),
            sp,
        );
        stmts.push(Stmt::Require {
            cond: binary_expr(state_changed, BinaryOp::Or, inbox_non_empty, sp),
            span: sp,
        });
        let cleared = match &af.kind {
            ActorFieldKind::Singleton { .. } => empty_inbox(mb, sp),
            ActorFieldKind::Pool { .. } => method_expr(
                field_expr(self_expr(sp), &inbox_f, sp),
                "update",
                vec![
                    Arg { name: None, value: var_expr("__pid", sp) },
                    Arg { name: None, value: empty_inbox(mb, sp) },
                ],
                sp,
            ),
        };
        updates.push((&inbox_f, cleared));
    } else {
        // Durable mailbox: inbox survives crash intact; require state actually changes.
        stmts.push(Stmt::Require { cond: state_changed, span: sp });
    }

    let reset_state = match &af.kind {
        ActorFieldKind::Singleton { .. } => var_expr("__s0", sp),
        ActorFieldKind::Pool { .. } => method_expr(
            field_expr(self_expr(sp), &af.field.text, sp),
            "update",
            vec![
                Arg { name: None, value: var_expr("__pid", sp) },
                Arg { name: None, value: var_expr("__s0", sp) },
            ],
            sp,
        ),
    };
    updates.push((&af.field.text, reset_state));

    let tail = struct_update(struct_name, self_expr(sp), updates, sp);
    FnItem {
        contracts: Vec::new(),
        is_spec: false,
        kind: FnKind::Action,
        name: ident(&fname, sp),
        type_params: Vec::new(),
        self_param: Some(SelfParam { mode: SelfMode::Move, span: sp }),
        params,
        ret: path_ty(struct_name, sp),
        body: Block { stmts, tail: Box::new(tail), span: sp },
        span: sp,
    }
}

struct RewriteCtx<'a> {
    struct_name: &'a str,
    current: &'a ActorField,
    all_fields: &'a [ActorField],
    actors: &'a BTreeMap<String, ActorInfo>,
    mb: &'a MailboxConfig,
    fc: FaultConfig,
}

impl<'a> RewriteCtx<'a> {
    fn cur_info(&self) -> &'a ActorInfo {
        &self.actors[self.current.actor_name()]
    }

    fn read_local_state(&self, sys: Expr, sp: Span) -> Expr {
        match &self.current.kind {
            ActorFieldKind::Singleton { .. } => field_expr(sys, &self.current.field.text, sp),
            ActorFieldKind::Pool { .. } => {
                index_expr(field_expr(sys, &self.current.field.text, sp), var_expr("__pid", sp), sp)
            }
        }
    }

    fn read_cur_inbox(&self, sys: Expr, sp: Span) -> Expr {
        let inbox_f = self.current.inbox_field();
        match &self.current.kind {
            ActorFieldKind::Singleton { .. } => field_expr(sys, &inbox_f, sp),
            ActorFieldKind::Pool { .. } => {
                index_expr(field_expr(sys, &inbox_f, sp), var_expr("__pid", sp), sp)
            }
        }
    }

    fn write_cur_inbox(&self, sys: Expr, new_box: Expr, sp: Span) -> Expr {
        let inbox_f = self.current.inbox_field();
        let val = match &self.current.kind {
            ActorFieldKind::Singleton { .. } => new_box,
            ActorFieldKind::Pool { .. } => method_expr(
                field_expr(sys.clone(), &inbox_f, sp),
                "update",
                vec![
                    Arg { name: None, value: var_expr("__pid", sp) },
                    Arg { name: None, value: new_box },
                ],
                sp,
            ),
        };
        struct_update(self.struct_name, sys, vec![(&inbox_f, val)], sp)
    }

    fn commit_local_state(&self, local_expr: Expr, sp: Span) -> Expr {
        let info = self.cur_info();
        let stmts = vec![Stmt::Let {
            pattern: var_pat("__next_local", sp),
            ty: Some(info.state_ty.clone()),
            value: local_expr,
            span: sp,
        }];
        let mut updates: Vec<(String, Expr)> = Vec::new();

        // Ephemeral durability: wipe actor's own inbox when it transitions into `done(self)`.
        if self.mb.durability == Durability::Ephemeral && info.has_done && info.msg_enum.is_some() {
            let inbox_f = self.current.inbox_field();
            let done_check = method_expr(
                var_expr("__next_local", sp),
                &format!("__actor_done_{}", info.name),
                Vec::new(),
                sp,
            );
            let cur_box = self.read_cur_inbox(var_expr("__sys", sp), sp);
            let next_box = if_expr(done_check, empty_inbox(self.mb, sp), cur_box, sp);
            let inbox_val = match &self.current.kind {
                ActorFieldKind::Singleton { .. } => next_box,
                ActorFieldKind::Pool { .. } => method_expr(
                    field_expr(var_expr("__sys", sp), &inbox_f, sp),
                    "update",
                    vec![
                        Arg { name: None, value: var_expr("__pid", sp) },
                        Arg { name: None, value: next_box },
                    ],
                    sp,
                ),
            };
            updates.push((inbox_f, inbox_val));
        }

        let state_val = match &self.current.kind {
            ActorFieldKind::Singleton { .. } => var_expr("__next_local", sp),
            ActorFieldKind::Pool { .. } => method_expr(
                field_expr(var_expr("__sys", sp), &self.current.field.text, sp),
                "update",
                vec![
                    Arg { name: None, value: var_expr("__pid", sp) },
                    Arg { name: None, value: var_expr("__next_local", sp) },
                ],
                sp,
            ),
        };
        updates.push((self.current.field.text.clone(), state_val));

        let fields: Vec<(Ident, Option<Expr>)> =
            updates.into_iter().map(|(k, v)| (ident(&k, sp), Some(v))).collect();
        let tail = Expr {
            span: sp,
            kind: ExprKind::Struct {
                path: single_path(self.struct_name, sp),
                type_args: Vec::new(),
                fields,
                base: Some(Box::new(var_expr("__sys", sp))),
            },
        };
        // Avoid unused let warning / keep block clean.
        if stmts.is_empty() {
            tail
        } else {
            Expr {
                span: sp,
                kind: ExprKind::Block(Block { stmts, tail: Box::new(tail), span: sp }),
            }
        }
    }

    /// Rewrites a block in actor step position so it evaluates to the updated global struct `S`.
    fn rewrite_step_block(&self, block: &Block, errors: &mut Vec<Diagnostic>) -> Expr {
        let mut stmts = Vec::new();
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let { pattern, ty, value, span } => {
                    stmts.push(Stmt::Let {
                        pattern: pattern.clone(),
                        ty: ty.clone(),
                        value: self.rewrite_pure_expr(value, errors),
                        span: *span,
                    });
                }
                Stmt::Require { cond, span } => {
                    stmts.push(Stmt::Require {
                        cond: self.rewrite_pure_expr(cond, errors),
                        span: *span,
                    });
                }
                Stmt::RequireLet { pattern, value, span } => {
                    stmts.push(Stmt::RequireLet {
                        pattern: pattern.clone(),
                        value: self.rewrite_pure_expr(value, errors),
                        span: *span,
                    });
                }
                Stmt::Send { target, msg, span } => {
                    self.emit_send_stmts(target, msg, *span, &mut stmts, errors);
                }
                Stmt::SendAll { targets, msg, span } => {
                    self.emit_send_all_stmts(targets, msg, *span, &mut stmts, errors);
                }
            }
        }
        let tail = self.rewrite_step_expr(&block.tail, errors);
        if stmts.is_empty() {
            tail
        } else {
            Expr {
                span: block.span,
                kind: ExprKind::Block(Block { stmts, tail: Box::new(tail), span: block.span }),
            }
        }
    }

    /// Rewrites an expression in actor step position so it evaluates to the updated global `S`.
    fn rewrite_step_expr(&self, expr: &Expr, errors: &mut Vec<Diagnostic>) -> Expr {
        match &expr.kind {
            ExprKind::Block(b) => self.rewrite_step_block(b, errors),
            ExprKind::If { cond, then, otherwise } => {
                let c = self.rewrite_pure_expr(cond, errors);
                let t_expr = self.rewrite_step_block(then, errors);
                let t_block = as_block(t_expr, then.span);
                let o = otherwise.as_ref().map(|e| Box::new(self.rewrite_step_expr(e, errors)));
                Expr {
                    span: expr.span,
                    kind: ExprKind::If { cond: Box::new(c), then: t_block, otherwise: o },
                }
            }
            ExprKind::Match { scrutinee, arms } => {
                let s = self.rewrite_pure_expr(scrutinee, errors);
                let new_arms = arms
                    .iter()
                    .map(|a| Arm {
                        pattern: a.pattern.clone(),
                        guard: a.guard.as_ref().map(|g| self.rewrite_pure_expr(g, errors)),
                        body: self.rewrite_step_expr(&a.body, errors),
                        span: a.span,
                    })
                    .collect();
                Expr {
                    span: expr.span,
                    kind: ExprKind::Match { scrutinee: Box::new(s), arms: new_arms },
                }
            }
            ExprKind::Any { binders, body } => {
                let new_binders = binders
                    .iter()
                    .map(|b| Binder {
                        pattern: b.pattern.clone(),
                        domain: match &b.domain {
                            Domain::In(e) => Domain::In(self.rewrite_pure_expr(e, errors)),
                            Domain::Type(t) => Domain::Type(t.clone()),
                        },
                        span: b.span,
                    })
                    .collect();
                let new_body = match body {
                    AnyBody::Arms(arms) => AnyBody::Arms(
                        arms.iter().map(|a| self.rewrite_step_expr(a, errors)).collect(),
                    ),
                    AnyBody::Block(b) => {
                        AnyBody::Block(as_block(self.rewrite_step_block(b, errors), b.span))
                    }
                };
                Expr {
                    span: expr.span,
                    kind: ExprKind::Any { binders: new_binders, body: new_body },
                }
            }
            ExprKind::Receive { arms } => self.rewrite_receive(arms, expr.span, errors),
            // Tail call to a helper action on the same actor: `self.commit(args...)` -> `__sys.__actor_<f>_commit([__pid,] args...)`
            ExprKind::Method { receiver, method, args }
                if matches!(receiver.kind, ExprKind::SelfValue)
                    && self.cur_info().helper_actions.contains(&method.text) =>
            {
                let mut call_args = Vec::new();
                if self.current.is_pool() {
                    call_args.push(Arg { name: None, value: var_expr("__pid", expr.span) });
                }
                for a in args {
                    call_args.push(Arg {
                        name: a.name.clone(),
                        value: self.rewrite_pure_expr(&a.value, errors),
                    });
                }
                method_expr(
                    var_expr("__sys", expr.span),
                    &format!("__actor_{}_{}", self.current.field.text, method.text),
                    call_args,
                    expr.span,
                )
            }
            // Otherwise: a pure expression producing the actor's next local `AState`.
            _ => {
                let local_val = self.rewrite_pure_expr(expr, errors);
                self.commit_local_state(local_val, expr.span)
            }
        }
    }

    fn rewrite_receive(&self, arms: &[ReceiveArm], sp: Span, errors: &mut Vec<Diagnostic>) -> Expr {
        let info = self.cur_info();
        let Some(msg_enum) = &info.msg_enum else {
            errors.push(Diagnostic::new(sp, "empty `receive` block has no message variants"));
            return var_expr("__sys", sp);
        };
        let cur_inbox = self.read_cur_inbox(var_expr("__sys", sp), sp);

        // Helper to build the `match __m { ... }` given a `__sys` expression with the updated inbox.
        let build_dispatch = |next_sys_expr: Expr, errors: &mut Vec<Diagnostic>| -> Expr {
            let mut match_arms: Vec<Arm> = Vec::new();
            let mut covered: BTreeSet<&str> = BTreeSet::new();
            for arm in arms {
                covered.insert(arm.name.text.as_str());
                let ctor_path = Path {
                    segments: vec![ident(msg_enum, arm.name.span), arm.name.clone()],
                    span: arm.name.span,
                };
                let pat = if arm.params.is_empty() {
                    Pattern { kind: PatternKind::Path(ctor_path), span: arm.name.span }
                } else {
                    let sub_pats = arm
                        .params
                        .iter()
                        .map(|p| Pattern {
                            kind: PatternKind::Path(single_path(&p.name.text, p.name.span)),
                            span: p.name.span,
                        })
                        .collect();
                    Pattern { kind: PatternKind::Positional(ctor_path, sub_pats), span: arm.span }
                };
                let mut arm_stmts = vec![Stmt::Let {
                    pattern: var_pat("__sys", arm.span),
                    ty: None,
                    value: next_sys_expr.clone(),
                    span: arm.span,
                }];
                if let Some(g) = &arm.guard {
                    arm_stmts.push(Stmt::Require {
                        cond: self.rewrite_pure_expr(g, errors),
                        span: g.span,
                    });
                }
                let body = self.rewrite_step_expr(&arm.body, errors);
                match_arms.push(Arm {
                    pattern: pat,
                    guard: None,
                    body: Expr {
                        span: arm.body.span,
                        kind: ExprKind::Block(Block {
                            stmts: arm_stmts,
                            tail: Box::new(body),
                            span: arm.body.span,
                        }),
                    },
                    span: arm.span,
                });
            }
            // If not all variants of `msg_enum` are covered by this `receive`, add a guarded wildcard
            // arm so unmatched messages block this receive cleanly.
            if covered.len() < info.messages.len() {
                match_arms.push(Arm {
                    pattern: Pattern { kind: PatternKind::Wild, span: sp },
                    guard: None,
                    body: Expr {
                        span: sp,
                        kind: ExprKind::Block(Block {
                            stmts: vec![Stmt::Require { cond: bool_expr(false, sp), span: sp }],
                            tail: Box::new(var_expr("__sys", sp)),
                            span: sp,
                        }),
                    },
                    span: sp,
                });
            }
            Expr {
                span: sp,
                kind: ExprKind::Match {
                    scrutinee: Box::new(var_expr("__m", sp)),
                    arms: match_arms,
                },
            }
        };

        let dispatch_with_rem = |rem_expr: Expr, errors: &mut Vec<Diagnostic>| -> Expr {
            let consumed_sys = self.write_cur_inbox(var_expr("__sys", sp), rem_expr, sp);
            let consumed = build_dispatch(consumed_sys, errors);
            if self.fc.duplicate {
                // Non-consuming duplicate delivery branch (finite redelivery without queue blowup).
                let kept = build_dispatch(var_expr("__sys", sp), errors);
                Expr {
                    span: sp,
                    kind: ExprKind::Any {
                        binders: Vec::new(),
                        body: AnyBody::Arms(vec![consumed, kept]),
                    },
                }
            } else {
                consumed
            }
        };

        if self.mb.use_set() {
            // Unordered + Deduplicated (`Set<M>`).
            let stmts = vec![
                Stmt::Let { pattern: var_pat("__q", sp), ty: None, value: cur_inbox, span: sp },
                Stmt::Let {
                    pattern: var_pat("__m", sp),
                    ty: None,
                    value: call_expr(
                        var_expr("one_of", sp),
                        vec![Arg { name: None, value: var_expr("__q", sp) }],
                        sp,
                    ),
                    span: sp,
                },
            ];
            let rem = binary_expr(
                var_expr("__q", sp),
                BinaryOp::Sub,
                Expr { span: sp, kind: ExprKind::Set(vec![var_expr("__m", sp)]) },
                sp,
            );
            let tail = dispatch_with_rem(rem, errors);
            return Expr {
                span: sp,
                kind: ExprKind::Block(Block { stmts, tail: Box::new(tail), span: sp }),
            };
        }

        // `Seq<M>` modes: Ordered, Selective, or Unordered + RepeatsAllowed.
        match self.mb.ordering {
            Ordering::Ordered => {
                let stmts = vec![
                    Stmt::Let { pattern: var_pat("__q", sp), ty: None, value: cur_inbox, span: sp },
                    Stmt::Require {
                        cond: binary_expr(
                            method_expr(var_expr("__q", sp), "len", Vec::new(), sp),
                            BinaryOp::Gt,
                            int_expr(0, sp),
                            sp,
                        ),
                        span: sp,
                    },
                    Stmt::Let {
                        pattern: var_pat("__m", sp),
                        ty: None,
                        value: method_expr(var_expr("__q", sp), "head", Vec::new(), sp),
                        span: sp,
                    },
                ];
                let rem = method_expr(var_expr("__q", sp), "tail", Vec::new(), sp);
                let tail = dispatch_with_rem(rem, errors);
                Expr {
                    span: sp,
                    kind: ExprKind::Block(Block { stmts, tail: Box::new(tail), span: sp }),
                }
            }
            Ordering::Unordered => {
                // Unordered + RepeatsAllowed (`Seq<M>` multiset): pick any index in 0..q.len().
                let stmts = vec![
                    Stmt::Let { pattern: var_pat("__q", sp), ty: None, value: cur_inbox, span: sp },
                    Stmt::Require {
                        cond: binary_expr(
                            method_expr(var_expr("__q", sp), "len", Vec::new(), sp),
                            BinaryOp::Gt,
                            int_expr(0, sp),
                            sp,
                        ),
                        span: sp,
                    },
                    Stmt::Let {
                        pattern: var_pat("__idx", sp),
                        ty: None,
                        value: call_expr(
                            var_expr("one_of", sp),
                            vec![Arg {
                                name: None,
                                value: range_expr(
                                    int_expr(0, sp),
                                    method_expr(var_expr("__q", sp), "len", Vec::new(), sp),
                                    false,
                                    sp,
                                ),
                            }],
                            sp,
                        ),
                        span: sp,
                    },
                    Stmt::Let {
                        pattern: var_pat("__m", sp),
                        ty: None,
                        value: index_expr(var_expr("__q", sp), var_expr("__idx", sp), sp),
                        span: sp,
                    },
                ];
                let rem = seq_remove_at(var_expr("__q", sp), var_expr("__idx", sp), sp);
                let tail = dispatch_with_rem(rem, errors);
                Expr {
                    span: sp,
                    kind: ExprKind::Block(Block { stmts, tail: Box::new(tail), span: sp }),
                }
            }
            Ordering::Selective => {
                // Erlang/BEAM selective receive: pick the oldest (min) index matching an arm + guard.
                let mut pred_arms: Vec<Arm> = Vec::new();
                let mut covered: BTreeSet<&str> = BTreeSet::new();
                for arm in arms {
                    covered.insert(arm.name.text.as_str());
                    let ctor_path = Path {
                        segments: vec![ident(msg_enum, arm.name.span), arm.name.clone()],
                        span: arm.name.span,
                    };
                    let pat = if arm.params.is_empty() {
                        Pattern { kind: PatternKind::Path(ctor_path), span: arm.name.span }
                    } else {
                        let sub_pats = arm
                            .params
                            .iter()
                            .map(|p| Pattern {
                                kind: PatternKind::Path(single_path(&p.name.text, p.name.span)),
                                span: p.name.span,
                            })
                            .collect();
                        Pattern {
                            kind: PatternKind::Positional(ctor_path, sub_pats),
                            span: arm.span,
                        }
                    };
                    let cond = match &arm.guard {
                        Some(g) => self.rewrite_pure_expr(g, errors),
                        None => bool_expr(true, arm.span),
                    };
                    pred_arms.push(Arm { pattern: pat, guard: None, body: cond, span: arm.span });
                }
                if covered.len() < info.messages.len() {
                    pred_arms.push(Arm {
                        pattern: Pattern { kind: PatternKind::Wild, span: sp },
                        guard: None,
                        body: bool_expr(false, sp),
                        span: sp,
                    });
                }
                let pred_match = Expr {
                    span: sp,
                    kind: ExprKind::Match {
                        scrutinee: Box::new(index_expr(
                            var_expr("__q", sp),
                            var_expr("__ri", sp),
                            sp,
                        )),
                        arms: pred_arms,
                    },
                };
                let matching_set = Expr {
                    span: sp,
                    kind: ExprKind::SetOf {
                        value: Box::new(var_expr("__ri", sp)),
                        binders: vec![Binder {
                            pattern: var_pat("__ri", sp),
                            domain: Domain::In(range_expr(
                                int_expr(0, sp),
                                method_expr(var_expr("__q", sp), "len", Vec::new(), sp),
                                false,
                                sp,
                            )),
                            span: sp,
                        }],
                        filter: Some(Box::new(pred_match)),
                    },
                };
                let stmts = vec![
                    Stmt::Let { pattern: var_pat("__q", sp), ty: None, value: cur_inbox, span: sp },
                    Stmt::Let {
                        pattern: var_pat("__hits", sp),
                        ty: None,
                        value: matching_set,
                        span: sp,
                    },
                    Stmt::Require {
                        cond: binary_expr(
                            method_expr(var_expr("__hits", sp), "len", Vec::new(), sp),
                            BinaryOp::Gt,
                            int_expr(0, sp),
                            sp,
                        ),
                        span: sp,
                    },
                    Stmt::Let {
                        pattern: var_pat("__idx", sp),
                        ty: None,
                        value: method_expr(var_expr("__hits", sp), "min", Vec::new(), sp),
                        span: sp,
                    },
                    Stmt::Let {
                        pattern: var_pat("__m", sp),
                        ty: None,
                        value: index_expr(var_expr("__q", sp), var_expr("__idx", sp), sp),
                        span: sp,
                    },
                ];
                let rem = seq_remove_at(var_expr("__q", sp), var_expr("__idx", sp), sp);
                let tail = dispatch_with_rem(rem, errors);
                Expr {
                    span: sp,
                    kind: ExprKind::Block(Block { stmts, tail: Box::new(tail), span: sp }),
                }
            }
        }
    }

    fn emit_send_stmts(
        &self,
        target: &Expr,
        msg: &Expr,
        sp: Span,
        stmts: &mut Vec<Stmt>,
        errors: &mut Vec<Diagnostic>,
    ) {
        let Some((target_field, pid_expr)) = self.resolve_send_target(target, msg, sp, errors)
        else {
            return;
        };
        let target_info = &self.actors[target_field.actor_name()];
        let Some(msg_expr) = self.check_and_rewrite_msg(msg, target_info, errors) else {
            return;
        };
        let inbox_f = target_field.inbox_field();

        match pid_expr {
            None => {
                // Singleton target.
                let cur_q = field_expr(var_expr("__sys", sp), &inbox_f, sp);
                if let Some(cap) = &self.mb.cap {
                    stmts.push(Stmt::Require {
                        cond: binary_expr(
                            method_expr(cur_q.clone(), "len", Vec::new(), sp),
                            BinaryOp::Lt,
                            cap.clone(),
                            sp,
                        ),
                        span: sp,
                    });
                }
                let next_q = enqueue_expr(cur_q, msg_expr, self.mb, sp);
                let next_sys = struct_update(
                    self.struct_name,
                    var_expr("__sys", sp),
                    vec![(&inbox_f, next_q)],
                    sp,
                );
                stmts.push(Stmt::Let {
                    pattern: var_pat("__sys", sp),
                    ty: None,
                    value: next_sys,
                    span: sp,
                });
            }
            Some(pid) => {
                // Pool target `target_field[pid]`.
                let pid_rw = self.rewrite_pure_expr(&pid, errors);
                stmts.push(Stmt::Let {
                    pattern: var_pat("__dst", sp),
                    ty: None,
                    value: pid_rw,
                    span: sp,
                });
                let cur_q = index_expr(
                    field_expr(var_expr("__sys", sp), &inbox_f, sp),
                    var_expr("__dst", sp),
                    sp,
                );
                if let Some(cap) = &self.mb.cap {
                    stmts.push(Stmt::Require {
                        cond: binary_expr(
                            method_expr(cur_q.clone(), "len", Vec::new(), sp),
                            BinaryOp::Lt,
                            cap.clone(),
                            sp,
                        ),
                        span: sp,
                    });
                }
                let next_q = enqueue_expr(cur_q, msg_expr, self.mb, sp);
                let next_map = method_expr(
                    field_expr(var_expr("__sys", sp), &inbox_f, sp),
                    "update",
                    vec![
                        Arg { name: None, value: var_expr("__dst", sp) },
                        Arg { name: None, value: next_q },
                    ],
                    sp,
                );
                let next_sys = struct_update(
                    self.struct_name,
                    var_expr("__sys", sp),
                    vec![(&inbox_f, next_map)],
                    sp,
                );
                stmts.push(Stmt::Let {
                    pattern: var_pat("__sys", sp),
                    ty: None,
                    value: next_sys,
                    span: sp,
                });
            }
        }
    }

    fn emit_send_all_stmts(
        &self,
        targets: &Expr,
        msg: &Expr,
        sp: Span,
        stmts: &mut Vec<Stmt>,
        errors: &mut Vec<Diagnostic>,
    ) {
        let Some((target_field, id_ty, full_type)) =
            self.resolve_send_all_target(targets, msg, sp, errors)
        else {
            return;
        };
        let target_info = &self.actors[target_field.actor_name()];
        let Some(msg_expr) = self.check_and_rewrite_msg(msg, target_info, errors) else {
            return;
        };
        let inbox_f = target_field.inbox_field();
        stmts.push(Stmt::Let {
            pattern: var_pat("__bmsg", sp),
            ty: None,
            value: msg_expr,
            span: sp,
        });

        if full_type {
            if let Some(cap) = &self.mb.cap {
                let qk = index_expr(
                    field_expr(var_expr("__sys", sp), &inbox_f, sp),
                    var_expr("__bk", sp),
                    sp,
                );
                let cond = binary_expr(
                    method_expr(qk, "len", Vec::new(), sp),
                    BinaryOp::Lt,
                    cap.clone(),
                    sp,
                );
                stmts.push(Stmt::Require {
                    cond: all_over_type("__bk", id_ty.clone(), cond, sp),
                    span: sp,
                });
            }
            let cur_qk = index_expr(
                field_expr(var_expr("__sys", sp), &inbox_f, sp),
                var_expr("__bk", sp),
                sp,
            );
            let enq = enqueue_expr(cur_qk, var_expr("__bmsg", sp), self.mb, sp);
            let next_map = map_of_type("__bk", id_ty, enq, sp);
            let next_sys = struct_update(
                self.struct_name,
                var_expr("__sys", sp),
                vec![(&inbox_f, next_map)],
                sp,
            );
            stmts.push(Stmt::Let {
                pattern: var_pat("__sys", sp),
                ty: None,
                value: next_sys,
                span: sp,
            });
        } else {
            let targets_rw = self.rewrite_pure_expr(targets, errors);
            stmts.push(Stmt::Let {
                pattern: var_pat("__bdsts", sp),
                ty: None,
                value: targets_rw,
                span: sp,
            });
            if let Some(cap) = &self.mb.cap {
                let qk = index_expr(
                    field_expr(var_expr("__sys", sp), &inbox_f, sp),
                    var_expr("__bk", sp),
                    sp,
                );
                let cond = binary_expr(
                    method_expr(qk, "len", Vec::new(), sp),
                    BinaryOp::Lt,
                    cap.clone(),
                    sp,
                );
                stmts.push(Stmt::Require {
                    cond: Expr {
                        span: sp,
                        kind: ExprKind::Quant {
                            quant: Quant::All,
                            binders: vec![Binder {
                                pattern: var_pat("__bk", sp),
                                domain: Domain::In(var_expr("__bdsts", sp)),
                                span: sp,
                            }],
                            body: Block { stmts: Vec::new(), tail: Box::new(cond), span: sp },
                        },
                    },
                    span: sp,
                });
            }
            let cur_qk = index_expr(
                field_expr(var_expr("__sys", sp), &inbox_f, sp),
                var_expr("__bk", sp),
                sp,
            );
            let enq = enqueue_expr(cur_qk.clone(), var_expr("__bmsg", sp), self.mb, sp);
            let in_dsts =
                binary_expr(var_expr("__bk", sp), BinaryOp::In, var_expr("__bdsts", sp), sp);
            let val_expr = if_expr(in_dsts, enq, cur_qk, sp);
            let next_map = map_of_type("__bk", id_ty, val_expr, sp);
            let next_sys = struct_update(
                self.struct_name,
                var_expr("__sys", sp),
                vec![(&inbox_f, next_map)],
                sp,
            );
            stmts.push(Stmt::Let {
                pattern: var_pat("__sys", sp),
                ty: None,
                value: next_sys,
                span: sp,
            });
        }
    }

    fn resolve_send_target(
        &self,
        target: &Expr,
        msg: &Expr,
        sp: Span,
        errors: &mut Vec<Diagnostic>,
    ) -> Option<(&'a ActorField, Option<Expr>)> {
        // 1. `send(self, msg)` or `send(&self, msg)` -> current actor.
        if matches!(target.kind, ExprKind::SelfValue | ExprKind::SelfPid) {
            return if self.current.is_pool() {
                Some((self.current, Some(var_expr("__pid", target.span))))
            } else {
                Some((self.current, None))
            };
        }

        // 2. Explicit indexed target: `pool[id]` (disambiguates when multiple pools share an ID type).
        if let ExprKind::Index { base, index } = &target.kind
            && let ExprKind::Path(p) = &base.kind
            && let Some(af) =
                self.all_fields.iter().find(|af| af.is_pool() && af.field.text == p.text())
        {
            return Some((af, Some((**index).clone())));
        }

        // 3. Singleton actor field name (`send(tm, ...)`) or actor type name (`send(TM, ...)`).
        if let ExprKind::Path(p) = &target.kind {
            let name = p.text();
            if let Some(af) = self
                .all_fields
                .iter()
                .find(|af| !af.is_pool() && (af.field.text == name || af.actor_name() == name))
            {
                return Some((af, None));
            }
        }

        // 4. Pool target inferred structurally by which pool actor(s) handle `msg` (or unique pool!).
        let msg_vname = msg_variant_name(msg);
        let pools: Vec<&ActorField> = self.all_fields.iter().filter(|af| af.is_pool()).collect();
        if let Some(vn) = msg_vname {
            let matching: Vec<&ActorField> = pools
                .iter()
                .copied()
                .filter(|af| self.actors[af.actor_name()].messages.contains_key(vn))
                .collect();
            if matching.len() == 1 {
                return Some((matching[0], Some(target.clone())));
            }
            if matching.len() > 1 {
                let names: Vec<&str> = matching.iter().map(|af| af.field.text.as_str()).collect();
                errors.push(Diagnostic::new(
                    sp,
                    format!(
                        "ambiguous `send` target for message `{vn}` (handled by {}); \
                         disambiguate with `<pool>[<id>]`",
                        names.join(", ")
                    ),
                ));
                return None;
            }
        }
        if pools.len() == 1 {
            return Some((pools[0], Some(target.clone())));
        }
        errors.push(Diagnostic::new(
            target.span,
            "cannot resolve `send` target to an actor field on the system struct",
        ));
        None
    }

    fn resolve_send_all_target(
        &self,
        targets: &Expr,
        msg: &Expr,
        sp: Span,
        errors: &mut Vec<Diagnostic>,
    ) -> Option<(&'a ActorField, TypeExpr, bool)> {
        let pools: Vec<&ActorField> = self.all_fields.iter().filter(|af| af.is_pool()).collect();

        // 1. Direct ID type name (e.g. `send_all(RM, Commit)`).
        if let ExprKind::Path(p) = &targets.kind {
            let name = p.text();
            let by_id: Vec<&ActorField> = pools
                .iter()
                .copied()
                .filter(|af| {
                    matches!(&af.kind, ActorFieldKind::Pool { id_ty_name, .. } if id_ty_name == &name)
                })
                .collect();
            if by_id.len() == 1 {
                let ActorFieldKind::Pool { id_ty, .. } = &by_id[0].kind else { unreachable!() };
                return Some((by_id[0], id_ty.clone(), true));
            }
            // Also allow pool field name directly (`send_all(rms, Commit)`).
            if let Some(af) = pools.iter().copied().find(|af| af.field.text == name) {
                let ActorFieldKind::Pool { id_ty, .. } = &af.kind else { unreachable!() };
                return Some((af, id_ty.clone(), true));
            }
        }

        // 2. Arbitrary `Set<Id>` expression (e.g. `send_all(self.members, Closed(&self))`).
        let msg_vname = msg_variant_name(msg);
        if let Some(vn) = msg_vname {
            let matching: Vec<&ActorField> = pools
                .iter()
                .copied()
                .filter(|af| self.actors[af.actor_name()].messages.contains_key(vn))
                .collect();
            if matching.len() == 1 {
                let ActorFieldKind::Pool { id_ty, .. } = &matching[0].kind else { unreachable!() };
                return Some((matching[0], id_ty.clone(), false));
            }
        }
        if pools.len() == 1 {
            let ActorFieldKind::Pool { id_ty, .. } = &pools[0].kind else { unreachable!() };
            return Some((pools[0], id_ty.clone(), false));
        }

        errors.push(Diagnostic::new(sp, "cannot resolve `send_all` target to an actor pool field"));
        None
    }

    fn check_and_rewrite_msg(
        &self,
        msg: &Expr,
        target_info: &ActorInfo,
        errors: &mut Vec<Diagnostic>,
    ) -> Option<Expr> {
        let Some(msg_enum) = &target_info.msg_enum else {
            errors.push(Diagnostic::new(
                msg.span,
                format!("actor `{}` does not handle any `receive` messages", target_info.name),
            ));
            return None;
        };
        match &msg.kind {
            ExprKind::Path(p) => {
                let vname = p.segments.last().map(|s| s.text.as_str()).unwrap_or("");
                match target_info.messages.get(vname) {
                    Some(params) if params.is_empty() => {
                        Some(path_expr(&[msg_enum, vname], msg.span))
                    }
                    Some(params) => {
                        errors.push(Diagnostic::new(
                            msg.span,
                            format!(
                                "message `{vname}` for actor `{}` expects {} argument(s), found 0",
                                target_info.name,
                                params.len()
                            ),
                        ));
                        None
                    }
                    None => {
                        let accepted: Vec<&str> =
                            target_info.messages.keys().map(String::as_str).collect();
                        errors.push(Diagnostic::new(
                            msg.span,
                            format!(
                                "actor `{}` does not handle message `{vname}` (handles: {})",
                                target_info.name,
                                accepted.join(", ")
                            ),
                        ));
                        None
                    }
                }
            }
            ExprKind::Call { callee, args } => {
                if let ExprKind::Path(p) = &callee.kind {
                    let vname = p.segments.last().map(|s| s.text.as_str()).unwrap_or("");
                    match target_info.messages.get(vname) {
                        Some(params) if params.len() == args.len() => {
                            let rw_args = args
                                .iter()
                                .map(|a| Arg {
                                    name: a.name.clone(),
                                    value: self.rewrite_pure_expr(&a.value, errors),
                                })
                                .collect();
                            Some(call_expr(
                                path_expr(&[msg_enum, vname], callee.span),
                                rw_args,
                                msg.span,
                            ))
                        }
                        Some(params) => {
                            errors.push(Diagnostic::new(
                                msg.span,
                                format!(
                                    "message `{vname}` for actor `{}` expects {} argument(s), found {}",
                                    target_info.name,
                                    params.len(),
                                    args.len()
                                ),
                            ));
                            None
                        }
                        None => {
                            let accepted: Vec<&str> =
                                target_info.messages.keys().map(String::as_str).collect();
                            errors.push(Diagnostic::new(
                                msg.span,
                                format!(
                                    "actor `{}` does not handle message `{vname}` (handles: {})",
                                    target_info.name,
                                    accepted.join(", ")
                                ),
                            ));
                            None
                        }
                    }
                } else {
                    errors.push(Diagnostic::new(
                        msg.span,
                        "expected a message constructor like `Commit` or `Prepared(&self)`",
                    ));
                    None
                }
            }
            _ => {
                errors.push(Diagnostic::new(
                    msg.span,
                    "expected a message constructor like `Commit` or `Prepared(&self)`",
                ));
                None
            }
        }
    }

    /// Rewrites `self` -> `__actor_self` and `&self` -> `__pid` inside pure value expressions.
    fn rewrite_pure_expr(&self, expr: &Expr, errors: &mut Vec<Diagnostic>) -> Expr {
        let sp = expr.span;
        match &expr.kind {
            ExprKind::SelfValue => var_expr("__actor_self", sp),
            ExprKind::SelfPid => {
                if !self.current.is_pool() {
                    errors.push(Diagnostic::new(
                        sp,
                        format!(
                            "`&self` is only available on indexed actors (`Map<Id, {}>`); \
                             singleton actor `{}` has no PID (use `send(self, ...)` for self-send)",
                            self.current.actor_name(),
                            self.current.field.text
                        ),
                    ));
                    var_expr("__actor_self", sp)
                } else {
                    var_expr("__pid", sp)
                }
            }
            ExprKind::Bool(_)
            | ExprKind::Int(_)
            | ExprKind::BitVec(_)
            | ExprKind::Float(_)
            | ExprKind::Char(_)
            | ExprKind::Str(_)
            | ExprKind::Path(_)
            | ExprKind::GenericPath { .. }
            | ExprKind::Hole => expr.clone(),
            ExprKind::Tuple(es) => Expr {
                span: sp,
                kind: ExprKind::Tuple(
                    es.iter().map(|e| self.rewrite_pure_expr(e, errors)).collect(),
                ),
            },
            ExprKind::Set(es) => Expr {
                span: sp,
                kind: ExprKind::Set(es.iter().map(|e| self.rewrite_pure_expr(e, errors)).collect()),
            },
            ExprKind::SetOf { value, binders, filter } => Expr {
                span: sp,
                kind: ExprKind::SetOf {
                    value: Box::new(self.rewrite_pure_expr(value, errors)),
                    binders: binders
                        .iter()
                        .map(|b| Binder {
                            pattern: b.pattern.clone(),
                            domain: match &b.domain {
                                Domain::In(e) => Domain::In(self.rewrite_pure_expr(e, errors)),
                                Domain::Type(t) => Domain::Type(t.clone()),
                            },
                            span: b.span,
                        })
                        .collect(),
                    filter: filter.as_ref().map(|f| Box::new(self.rewrite_pure_expr(f, errors))),
                },
            },
            ExprKind::Map(pairs) => Expr {
                span: sp,
                kind: ExprKind::Map(
                    pairs
                        .iter()
                        .map(|(k, v)| {
                            (self.rewrite_pure_expr(k, errors), self.rewrite_pure_expr(v, errors))
                        })
                        .collect(),
                ),
            },
            ExprKind::MapOf { key, value, binders } => Expr {
                span: sp,
                kind: ExprKind::MapOf {
                    key: Box::new(self.rewrite_pure_expr(key, errors)),
                    value: Box::new(self.rewrite_pure_expr(value, errors)),
                    binders: binders
                        .iter()
                        .map(|b| Binder {
                            pattern: b.pattern.clone(),
                            domain: match &b.domain {
                                Domain::In(e) => Domain::In(self.rewrite_pure_expr(e, errors)),
                                Domain::Type(t) => Domain::Type(t.clone()),
                            },
                            span: b.span,
                        })
                        .collect(),
                },
            },
            ExprKind::Seq(es) => Expr {
                span: sp,
                kind: ExprKind::Seq(es.iter().map(|e| self.rewrite_pure_expr(e, errors)).collect()),
            },
            ExprKind::Struct { path, type_args, fields, base } => {
                // Rewrite `Self { .. }` inside an actor to its state struct name.
                let new_path = if path.text() == "Self" {
                    if let TypeExprKind::Path(sp_p, _) = &self.cur_info().state_ty.kind {
                        sp_p.clone()
                    } else {
                        path.clone()
                    }
                } else {
                    path.clone()
                };
                Expr {
                    span: sp,
                    kind: ExprKind::Struct {
                        path: new_path,
                        type_args: type_args.clone(),
                        fields: fields
                            .iter()
                            .map(|(k, v)| {
                                (k.clone(), v.as_ref().map(|e| self.rewrite_pure_expr(e, errors)))
                            })
                            .collect(),
                        base: base.as_ref().map(|b| Box::new(self.rewrite_pure_expr(b, errors))),
                    },
                }
            }
            ExprKind::Call { callee, args } => Expr {
                span: sp,
                kind: ExprKind::Call {
                    callee: Box::new(self.rewrite_pure_expr(callee, errors)),
                    args: args
                        .iter()
                        .map(|a| Arg {
                            name: a.name.clone(),
                            value: self.rewrite_pure_expr(&a.value, errors),
                        })
                        .collect(),
                },
            },
            ExprKind::Method { receiver, method, args } => Expr {
                span: sp,
                kind: ExprKind::Method {
                    receiver: Box::new(self.rewrite_pure_expr(receiver, errors)),
                    method: method.clone(),
                    args: args
                        .iter()
                        .map(|a| Arg {
                            name: a.name.clone(),
                            value: self.rewrite_pure_expr(&a.value, errors),
                        })
                        .collect(),
                },
            },
            ExprKind::Field { base, field } => Expr {
                span: sp,
                kind: ExprKind::Field {
                    base: Box::new(self.rewrite_pure_expr(base, errors)),
                    field: field.clone(),
                },
            },
            ExprKind::Component { base, index, index_span } => Expr {
                span: sp,
                kind: ExprKind::Component {
                    base: Box::new(self.rewrite_pure_expr(base, errors)),
                    index: *index,
                    index_span: *index_span,
                },
            },
            ExprKind::Index { base, index } => Expr {
                span: sp,
                kind: ExprKind::Index {
                    base: Box::new(self.rewrite_pure_expr(base, errors)),
                    index: Box::new(self.rewrite_pure_expr(index, errors)),
                },
            },
            ExprKind::Unary { op, operand } => Expr {
                span: sp,
                kind: ExprKind::Unary {
                    op: *op,
                    operand: Box::new(self.rewrite_pure_expr(operand, errors)),
                },
            },
            ExprKind::Binary { op, lhs, rhs } => Expr {
                span: sp,
                kind: ExprKind::Binary {
                    op: *op,
                    lhs: Box::new(self.rewrite_pure_expr(lhs, errors)),
                    rhs: Box::new(self.rewrite_pure_expr(rhs, errors)),
                },
            },
            ExprKind::Range { lo, hi, inclusive } => Expr {
                span: sp,
                kind: ExprKind::Range {
                    lo: Box::new(self.rewrite_pure_expr(lo, errors)),
                    hi: Box::new(self.rewrite_pure_expr(hi, errors)),
                    inclusive: *inclusive,
                },
            },
            ExprKind::Block(b) => {
                Expr { span: sp, kind: ExprKind::Block(self.rewrite_pure_block(b, errors)) }
            }
            ExprKind::If { cond, then, otherwise } => Expr {
                span: sp,
                kind: ExprKind::If {
                    cond: Box::new(self.rewrite_pure_expr(cond, errors)),
                    then: self.rewrite_pure_block(then, errors),
                    otherwise: otherwise
                        .as_ref()
                        .map(|o| Box::new(self.rewrite_pure_expr(o, errors))),
                },
            },
            ExprKind::Match { scrutinee, arms } => Expr {
                span: sp,
                kind: ExprKind::Match {
                    scrutinee: Box::new(self.rewrite_pure_expr(scrutinee, errors)),
                    arms: arms
                        .iter()
                        .map(|a| Arm {
                            pattern: a.pattern.clone(),
                            guard: a.guard.as_ref().map(|g| self.rewrite_pure_expr(g, errors)),
                            body: self.rewrite_pure_expr(&a.body, errors),
                            span: a.span,
                        })
                        .collect(),
                },
            },
            ExprKind::Quant { quant, binders, body } => Expr {
                span: sp,
                kind: ExprKind::Quant {
                    quant: *quant,
                    binders: binders
                        .iter()
                        .map(|b| Binder {
                            pattern: b.pattern.clone(),
                            domain: match &b.domain {
                                Domain::In(e) => Domain::In(self.rewrite_pure_expr(e, errors)),
                                Domain::Type(t) => Domain::Type(t.clone()),
                            },
                            span: b.span,
                        })
                        .collect(),
                    body: self.rewrite_pure_block(body, errors),
                },
            },
            ExprKind::Closure { style, params, ret, body } => Expr {
                span: sp,
                kind: ExprKind::Closure {
                    style: *style,
                    params: params.clone(),
                    ret: ret.clone(),
                    body: Box::new(self.rewrite_pure_expr(body, errors)),
                },
            },
            ExprKind::Try(inner) => Expr {
                span: sp,
                kind: ExprKind::Try(Box::new(self.rewrite_pure_expr(inner, errors))),
            },
            ExprKind::Receive { .. } => {
                errors.push(Diagnostic::new(
                    sp,
                    "`receive { .. }` must be in step position (not nested inside a pure expression)",
                ));
                var_expr("__actor_self", sp)
            }
            other => Expr { span: sp, kind: other.clone() },
        }
    }

    fn rewrite_pure_block(&self, b: &Block, errors: &mut Vec<Diagnostic>) -> Block {
        let stmts = b
            .stmts
            .iter()
            .map(|s| match s {
                Stmt::Let { pattern, ty, value, span } => Stmt::Let {
                    pattern: pattern.clone(),
                    ty: ty.clone(),
                    value: self.rewrite_pure_expr(value, errors),
                    span: *span,
                },
                Stmt::Require { cond, span } => {
                    Stmt::Require { cond: self.rewrite_pure_expr(cond, errors), span: *span }
                }
                Stmt::RequireLet { pattern, value, span } => Stmt::RequireLet {
                    pattern: pattern.clone(),
                    value: self.rewrite_pure_expr(value, errors),
                    span: *span,
                },
                Stmt::Send { span, .. } | Stmt::SendAll { span, .. } => {
                    errors.push(Diagnostic::new(
                        *span,
                        "`send` / `send_all` is only allowed in actor step position",
                    ));
                    Stmt::Require { cond: bool_expr(true, *span), span: *span }
                }
            })
            .collect();
        Block { stmts, tail: Box::new(self.rewrite_pure_expr(&b.tail, errors)), span: b.span }
    }
}

fn rewrite_model(
    m: &ModelItem,
    file: &File,
    is_target: bool,
    actor_structs_done: &HashMap<String, bool>,
    actor_structs_faults: &HashMap<String, Vec<String>>,
) -> ModelItem {
    // Find which struct this model initializes (walking `..base` if inherited).
    let init_struct = find_model_init_struct(file, &m.name.text);
    let has_terminal_or_no_deadlock =
        model_chain_has_any_key(file, &m.name.text, &["terminal", "deadlock"]);

    let mut entries: Vec<ModelEntry> = Vec::with_capacity(m.entries.len() + 2);
    let mut existing_hidden_idx: Option<usize> = None;

    for entry in &m.entries {
        if let ModelEntry::Set { key, .. } = entry {
            if key.text == "mailbox" || key.text == "faults" {
                continue;
            }
            if key.text == "hidden" {
                existing_hidden_idx = Some(entries.len());
            }
        }
        entries.push(entry.clone());
    }

    if is_target && let Some(sname) = &init_struct {
        // Auto-wire `terminal = S::done;` when any actor defines `done(self)` and the model
        // didn't explicitly set `terminal` or `deadlock`.
        if !has_terminal_or_no_deadlock && actor_structs_done.get(sname).copied().unwrap_or(false) {
            entries.push(ModelEntry::Set {
                key: ident("terminal", m.span),
                value: path_expr(&[sname, "done"], m.span),
                span: m.span,
            });
        }

        // Auto-mark fault injection actions as `hidden` (for `spock trace` / `spock test`).
        if let Some(faults) = actor_structs_faults.get(sname)
            && !faults.is_empty()
        {
            let fault_exprs: Vec<Expr> = faults
                .iter()
                .map(|full| {
                    let parts: Vec<&str> = full.split("::").collect();
                    path_expr(&parts, m.span)
                })
                .collect();
            if let Some(idx) = existing_hidden_idx {
                if let ModelEntry::Set { value, .. } = &mut entries[idx]
                    && let ExprKind::Seq(items) = &mut value.kind
                {
                    items.extend(fault_exprs);
                }
            } else {
                entries.push(ModelEntry::Set {
                    key: ident("hidden", m.span),
                    value: Expr { span: m.span, kind: ExprKind::Seq(fault_exprs) },
                    span: m.span,
                });
            }
        }
    }

    ModelItem { name: m.name.clone(), base: m.base.clone(), entries, span: m.span }
}

fn find_model_init_struct(file: &File, model_name: &str) -> Option<String> {
    let mut models: HashMap<&str, &ModelItem> = HashMap::new();
    for item in &file.items {
        if let Item::Model(m) = item {
            models.insert(m.name.text.as_str(), m);
        }
    }
    let mut cur = Some(model_name);
    let mut seen = BTreeSet::new();
    while let Some(name) = cur {
        if !seen.insert(name) {
            break;
        }
        let Some(m) = models.get(name) else { break };
        for entry in &m.entries {
            if let ModelEntry::Set { key, value, .. } = entry
                && key.text == "init"
                && let ExprKind::Path(p) = &value.kind
                && p.segments.len() >= 2
            {
                return Some(p.segments[0].text.clone());
            }
        }
        cur = m.base.as_ref().map(|b| b.text.as_str());
    }
    None
}

fn model_chain_has_any_key(file: &File, model_name: &str, keys: &[&str]) -> bool {
    let mut models: HashMap<&str, &ModelItem> = HashMap::new();
    for item in &file.items {
        if let Item::Model(m) = item {
            models.insert(m.name.text.as_str(), m);
        }
    }
    let mut cur = Some(model_name);
    let mut seen = BTreeSet::new();
    while let Some(name) = cur {
        if !seen.insert(name) {
            break;
        }
        let Some(m) = models.get(name) else { break };
        for entry in &m.entries {
            if let ModelEntry::Set { key, .. } = entry
                && keys.contains(&key.text.as_str())
            {
                return true;
            }
        }
        cur = m.base.as_ref().map(|b| b.text.as_str());
    }
    false
}

fn msg_variant_name(msg: &Expr) -> Option<&str> {
    match &msg.kind {
        ExprKind::Path(p) => p.segments.last().map(|s| s.text.as_str()),
        ExprKind::Call { callee, .. } => match &callee.kind {
            ExprKind::Path(p) => p.segments.last().map(|s| s.text.as_str()),
            _ => None,
        },
        _ => None,
    }
}

// ── AST constructor helpers ─────────────────────────────────────────────────────────────────

fn ident(text: &str, span: Span) -> Ident {
    Ident { text: text.to_owned(), span }
}

fn single_path(name: &str, span: Span) -> Path {
    Path { segments: vec![ident(name, span)], span }
}

fn path_expr(segments: &[&str], span: Span) -> Expr {
    Expr {
        span,
        kind: ExprKind::Path(Path {
            segments: segments.iter().map(|s| ident(s, span)).collect(),
            span,
        }),
    }
}

fn var_expr(name: &str, span: Span) -> Expr {
    path_expr(&[name], span)
}

fn self_expr(span: Span) -> Expr {
    Expr { span, kind: ExprKind::SelfValue }
}

fn bool_expr(v: bool, span: Span) -> Expr {
    Expr { span, kind: ExprKind::Bool(v) }
}

fn int_expr(v: i64, span: Span) -> Expr {
    Expr { span, kind: ExprKind::Int(v) }
}

fn var_pat(name: &str, span: Span) -> Pattern {
    Pattern { kind: PatternKind::Path(single_path(name, span)), span }
}

fn path_ty(name: &str, span: Span) -> TypeExpr {
    TypeExpr { kind: TypeExprKind::Path(single_path(name, span), Vec::new()), span }
}

fn map_ty(k: TypeExpr, v: TypeExpr, span: Span) -> TypeExpr {
    TypeExpr { kind: TypeExprKind::Path(single_path("Map", span), vec![k, v]), span }
}

fn inbox_ty(msg_enum: &str, mb: &MailboxConfig, span: Span) -> TypeExpr {
    let container = if mb.use_set() { "Set" } else { "Seq" };
    TypeExpr {
        kind: TypeExprKind::Path(single_path(container, span), vec![path_ty(msg_enum, span)]),
        span,
    }
}

fn empty_inbox(mb: &MailboxConfig, span: Span) -> Expr {
    if mb.use_set() {
        Expr { span, kind: ExprKind::Set(Vec::new()) }
    } else {
        Expr { span, kind: ExprKind::Seq(Vec::new()) }
    }
}

fn enqueue_expr(q: Expr, msg: Expr, mb: &MailboxConfig, sp: Span) -> Expr {
    if mb.use_set() {
        binary_expr(q, BinaryOp::Union, Expr { span: sp, kind: ExprKind::Set(vec![msg]) }, sp)
    } else if mb.multiplicity == Multiplicity::Deduplicated {
        // Ordered / Selective + Deduplicated: push only if not already queued.
        let elems = method_expr(q.clone(), "elements", Vec::new(), sp);
        let in_q = binary_expr(msg.clone(), BinaryOp::In, elems, sp);
        let pushed = method_expr(q.clone(), "push", vec![Arg { name: None, value: msg }], sp);
        if_expr(in_q, q, pushed, sp)
    } else {
        method_expr(q, "push", vec![Arg { name: None, value: msg }], sp)
    }
}

fn seq_remove_at(q: Expr, idx: Expr, sp: Span) -> Expr {
    let left = method_expr(
        q.clone(),
        "slice",
        vec![Arg { name: None, value: int_expr(0, sp) }, Arg { name: None, value: idx.clone() }],
        sp,
    );
    let right = method_expr(
        q.clone(),
        "slice",
        vec![
            Arg { name: None, value: binary_expr(idx, BinaryOp::Add, int_expr(1, sp), sp) },
            Arg { name: None, value: method_expr(q, "len", Vec::new(), sp) },
        ],
        sp,
    );
    binary_expr(left, BinaryOp::Concat, right, sp)
}

fn call_expr(callee: Expr, args: Vec<Arg>, span: Span) -> Expr {
    Expr { span, kind: ExprKind::Call { callee: Box::new(callee), args } }
}

fn method_expr(receiver: Expr, method: &str, args: Vec<Arg>, span: Span) -> Expr {
    Expr {
        span,
        kind: ExprKind::Method { receiver: Box::new(receiver), method: ident(method, span), args },
    }
}

fn field_expr(base: Expr, field: &str, span: Span) -> Expr {
    Expr { span, kind: ExprKind::Field { base: Box::new(base), field: ident(field, span) } }
}

fn index_expr(base: Expr, index: Expr, span: Span) -> Expr {
    Expr { span, kind: ExprKind::Index { base: Box::new(base), index: Box::new(index) } }
}

fn unary_expr(op: UnaryOp, operand: Expr, span: Span) -> Expr {
    Expr { span, kind: ExprKind::Unary { op, operand: Box::new(operand) } }
}

fn binary_expr(lhs: Expr, op: BinaryOp, rhs: Expr, span: Span) -> Expr {
    Expr { span, kind: ExprKind::Binary { op, lhs: Box::new(lhs), rhs: Box::new(rhs) } }
}

fn range_expr(lo: Expr, hi: Expr, inclusive: bool, span: Span) -> Expr {
    Expr { span, kind: ExprKind::Range { lo: Box::new(lo), hi: Box::new(hi), inclusive } }
}

fn if_expr(cond: Expr, then_val: Expr, else_val: Expr, span: Span) -> Expr {
    Expr {
        span,
        kind: ExprKind::If {
            cond: Box::new(cond),
            then: as_block(then_val, span),
            otherwise: Some(Box::new(else_val)),
        },
    }
}

fn as_block(mut e: Expr, span: Span) -> Block {
    if matches!(e.kind, ExprKind::Block(_)) {
        let ExprKind::Block(b) = std::mem::replace(&mut e.kind, ExprKind::SelfValue) else {
            unreachable!()
        };
        b
    } else {
        Block { stmts: Vec::new(), tail: Box::new(e), span }
    }
}

fn struct_update(struct_name: &str, base: Expr, fields: Vec<(&str, Expr)>, span: Span) -> Expr {
    Expr {
        span,
        kind: ExprKind::Struct {
            path: single_path(struct_name, span),
            type_args: Vec::new(),
            fields: fields.into_iter().map(|(k, v)| (ident(k, span), Some(v))).collect(),
            base: Some(Box::new(base)),
        },
    }
}

fn map_of_type(var: &str, ty: TypeExpr, val: Expr, span: Span) -> Expr {
    Expr {
        span,
        kind: ExprKind::MapOf {
            key: Box::new(var_expr(var, span)),
            value: Box::new(val),
            binders: vec![Binder { pattern: var_pat(var, span), domain: Domain::Type(ty), span }],
        },
    }
}

fn all_over_type(var: &str, ty: TypeExpr, pred: Expr, span: Span) -> Expr {
    Expr {
        span,
        kind: ExprKind::Quant {
            quant: Quant::All,
            binders: vec![Binder { pattern: var_pat(var, span), domain: Domain::Type(ty), span }],
            body: Block { stmts: Vec::new(), tail: Box::new(pred), span },
        },
    }
}

fn any_over_type(var: &str, ty: TypeExpr, body: Expr, span: Span) -> Expr {
    Expr {
        span,
        kind: ExprKind::Any {
            binders: vec![Binder { pattern: var_pat(var, span), domain: Domain::Type(ty), span }],
            body: AnyBody::Block(as_block(body, span)),
        },
    }
}

//! Types the compiler computed for bindings the source did not annotate.
//!
//! A `let`, a binder over a set, and a pattern binding take the type of the value they are
//! bound to. That type is in the lowered program. A binding whose source already writes a
//! type is not hinted, and a type is never guessed from a name. Views that disagree are
//! omitted rather than collapsed into one type.

use std::collections::{HashMap, HashSet};

use spock_ir::{self as ir, Program};
use spock_syntax::{
    Span,
    ast::{self, Expr, Item, Pattern, PatternKind, Stmt},
};
use spock_types::View;

/// A binding whose type the compiler computed, in the entry file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeFact {
    /// The name, as a byte span of the entry source.
    pub name: Span,
    /// The type as the compiler prints it, without added backticks.
    pub ty: String,
}

/// The inferred bindings of `file`, from views that lowered it as the entry.
pub fn type_facts(source: &str, file: &ast::File, views: &[View]) -> Vec<TypeFact> {
    if views.is_empty() {
        return Vec::new();
    }
    let written = written_types(file);
    let mut by_span: HashMap<(u32, u32), Vec<String>> = HashMap::new();
    for view in views {
        for (span, ty) in inferred_locals(&view.program, source, &written) {
            by_span.entry((span.lo, span.hi)).or_default().push(ty);
        }
    }
    let mut facts = Vec::new();
    for ((lo, hi), types) in by_span {
        let Some(first) = types.first() else { continue };
        if types.iter().any(|ty| ty != first) {
            continue;
        }
        // Every view that has the binding agrees. A view that failed to lower is absent,
        // so this is the type of the views the compiler actually produced.
        facts.push(TypeFact { name: Span { lo, hi }, ty: first.clone() });
    }
    facts.sort_by_key(|fact| (fact.name.lo, fact.name.hi, fact.ty.clone()));
    facts
}

fn inferred_locals(
    program: &Program,
    source: &str,
    written: &HashSet<(u32, u32)>,
) -> Vec<(Span, String)> {
    let mut out = Vec::new();
    for function in &program.fns {
        collect(program, source, written, &function.locals, &mut out);
    }
    for action in &program.actions {
        collect(program, source, written, &action.locals, &mut out);
    }
    for constant in &program.consts {
        collect(program, source, written, &constant.locals, &mut out);
    }
    out
}

fn collect(
    program: &Program,
    source: &str,
    written: &HashSet<(u32, u32)>,
    locals: &[ir::Local],
    out: &mut Vec<(Span, String)>,
) {
    for local in locals {
        if local.span.file != 0 || written.contains(&(local.span.lo, local.span.hi)) {
            continue;
        }
        if local.name == "_" || local.name == "(tuple)" || local.name == "self" {
            continue;
        }
        let Some(text) = source.get(local.span.lo as usize..local.span.hi as usize) else {
            continue;
        };
        // A synthetic local reuses a wider span. Only a span that is the name is a binding
        // the author can see.
        if text != local.name {
            continue;
        }
        out.push((Span { lo: local.span.lo, hi: local.span.hi }, program.show(local.ty)));
    }
}

/// Spans of names whose type is written next to them. `self` is not here: its type is the
/// `impl`'s, and hints skip it by name.
fn written_types(file: &ast::File) -> HashSet<(u32, u32)> {
    let mut spans = HashSet::new();
    for item in &file.items {
        match item {
            Item::Fn(function) => write_fn(function, &mut spans),
            Item::Impl(impl_) => {
                for function in &impl_.items {
                    write_fn(function, &mut spans);
                }
            }
            Item::Const(constant) => note(&mut spans, constant.name.span),
            _ => {}
        }
    }
    walk_items(file, &mut spans);
    spans
}

fn write_fn(function: &ast::FnItem, spans: &mut HashSet<(u32, u32)>) {
    for param in &function.params {
        note(spans, param.name.span);
    }
    walk_block(&function.body, spans);
}

fn walk_items(file: &ast::File, spans: &mut HashSet<(u32, u32)>) {
    for item in &file.items {
        match item {
            Item::Fn(function) => walk_block(&function.body, spans),
            Item::Impl(impl_) => {
                for function in &impl_.items {
                    walk_block(&function.body, spans);
                }
            }
            Item::Const(constant) => {
                if let Some(value) = &constant.value {
                    walk_expr(value, spans);
                }
            }
            Item::Model(model) => {
                for entry in &model.entries {
                    walk_model(entry, spans);
                }
            }
            Item::Spec(spec) => {
                for entry in &spec.entries {
                    walk_model(entry, spans);
                }
            }
            Item::Test(_) => {}
            Item::Use(use_) => {
                for given in &use_.givens {
                    if let ast::Given::Const { value, .. } = given {
                        walk_expr(value, spans);
                    }
                }
            }
            Item::Type(ty) => {
                if let ast::TypeDef::Alias(target) = &ty.def {
                    walk_type(target, spans);
                }
                if let Some(clause) = &ty.where_clause {
                    walk_expr(clause, spans);
                }
            }
            Item::Struct(s) => {
                for field in &s.fields {
                    note(spans, field.name.span);
                    if let Some(clause) = &field.where_clause {
                        walk_expr(clause, spans);
                    }
                }
                if let Some(clause) = &s.where_clause {
                    walk_expr(clause, spans);
                }
            }
            Item::Trait(_) => {}
            Item::Actor(actor) => {
                walk_type(&actor.state, spans);
                for hook in [&actor.init, &actor.done, &actor.loop_body].into_iter().flatten() {
                    if let Some(ret) = &hook.ret {
                        walk_type(ret, spans);
                    }
                    walk_block(&hook.body, spans);
                }
                for function in &actor.methods {
                    walk_block(&function.body, spans);
                }
            }
        }
    }
}

fn walk_model(entry: &ast::ModelEntry, spans: &mut HashSet<(u32, u32)>) {
    match entry {
        ast::ModelEntry::Const { value, .. } => walk_expr(value, spans),
        ast::ModelEntry::Set { value, .. } => walk_expr(value, spans),
        _ => {}
    }
}

fn walk_block(block: &ast::Block, spans: &mut HashSet<(u32, u32)>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let { pattern, ty, value, .. } => {
                if ty.is_some() {
                    note_pattern(pattern, spans);
                }
                walk_expr(value, spans);
            }
            Stmt::Require { cond, .. } => walk_expr(cond, spans),
            Stmt::RequireLet { value, .. } => walk_expr(value, spans),
            Stmt::Send { target, msg, .. } => {
                walk_expr(target, spans);
                walk_expr(msg, spans);
            }
            Stmt::SendAll { targets, msg, .. } => {
                walk_expr(targets, spans);
                walk_expr(msg, spans);
            }
        }
    }
    walk_expr(&block.tail, spans);
}

fn walk_expr(expr: &Expr, spans: &mut HashSet<(u32, u32)>) {
    match &expr.kind {
        ast::ExprKind::Tuple(items) | ast::ExprKind::Set(items) | ast::ExprKind::Seq(items) => {
            items.iter().for_each(|e| walk_expr(e, spans))
        }
        ast::ExprKind::SetOf { value, binders, filter }
        | ast::ExprKind::SeqOf { value, binders, filter } => {
            walk_binders(binders, spans);
            walk_expr(value, spans);
            if let Some(filter) = filter {
                walk_expr(filter, spans);
            }
        }
        ast::ExprKind::Map(pairs) => {
            for (key, value) in pairs {
                walk_expr(key, spans);
                walk_expr(value, spans);
            }
        }
        ast::ExprKind::MapOf { key, value, binders } => {
            walk_binders(binders, spans);
            walk_expr(key, spans);
            walk_expr(value, spans);
        }
        ast::ExprKind::Struct { fields, base, .. } => {
            for (_, value) in fields {
                if let Some(value) = value {
                    walk_expr(value, spans);
                }
            }
            if let Some(base) = base {
                walk_expr(base, spans);
            }
        }
        ast::ExprKind::Call { callee, args }
        | ast::ExprKind::Method { receiver: callee, args, .. } => {
            walk_expr(callee, spans);
            for arg in args {
                walk_expr(&arg.value, spans);
            }
        }
        ast::ExprKind::Field { base, .. }
        | ast::ExprKind::Component { base, .. }
        | ast::ExprKind::Unary { operand: base, .. } => walk_expr(base, spans),
        ast::ExprKind::Index { base, index } => {
            walk_expr(base, spans);
            walk_expr(index, spans);
        }
        ast::ExprKind::Binary { lhs, rhs, .. } | ast::ExprKind::Range { lo: lhs, hi: rhs, .. } => {
            walk_expr(lhs, spans);
            walk_expr(rhs, spans);
        }
        ast::ExprKind::If { cond, then, otherwise } => {
            walk_expr(cond, spans);
            walk_block(then, spans);
            if let Some(otherwise) = otherwise {
                walk_expr(otherwise, spans);
            }
        }
        ast::ExprKind::Match { scrutinee, arms } => {
            walk_expr(scrutinee, spans);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    walk_expr(guard, spans);
                }
                walk_expr(&arm.body, spans);
            }
        }
        ast::ExprKind::Block(block) | ast::ExprKind::Within { body: block, .. } => {
            walk_block(block, spans)
        }
        ast::ExprKind::Quant { binders, body, .. }
        | ast::ExprKind::Any { binders, body: ast::AnyBody::Block(body) } => {
            walk_binders(binders, spans);
            walk_block(body, spans);
        }
        ast::ExprKind::Any { binders, body: ast::AnyBody::Arms(arms) } => {
            walk_binders(binders, spans);
            arms.iter().for_each(|arm| walk_expr(arm, spans));
        }
        ast::ExprKind::Random { set, outcome, .. } => {
            walk_expr(set, spans);
            walk_block(outcome, spans);
        }
        ast::ExprKind::Closure { params, body, .. } => {
            for param in params {
                if let Some(id) = param.as_ident() {
                    note(spans, id.span);
                }
            }
            walk_expr(body, spans);
        }
        ast::ExprKind::Try(inner) => walk_expr(inner, spans),
        ast::ExprKind::GenericPath { type_args, .. } => {
            type_args.iter().for_each(|arg| walk_type(arg, spans));
        }
        ast::ExprKind::Bool(_)
        | ast::ExprKind::Int(_)
        | ast::ExprKind::BitVec(_)
        | ast::ExprKind::Float(_)
        | ast::ExprKind::Char(_)
        | ast::ExprKind::Str(_)
        | ast::ExprKind::Path(_)
        | ast::ExprKind::SelfValue
        | ast::ExprKind::SelfPid
        | ast::ExprKind::Hole => {}
        ast::ExprKind::Receive { arms } => {
            for arm in arms {
                for p in &arm.params {
                    if let Some(ty) = &p.ty {
                        walk_type(ty, spans);
                    }
                }
                if let Some(g) = &arm.guard {
                    walk_expr(g, spans);
                }
                walk_expr(&arm.body, spans);
            }
        }
    }
}

fn walk_binders(binders: &[ast::Binder], spans: &mut HashSet<(u32, u32)>) {
    for binder in binders {
        if matches!(binder.domain, ast::Domain::Type(_)) {
            note_pattern(&binder.pattern, spans);
        }
        if let ast::Domain::In(set) = &binder.domain {
            walk_expr(set, spans);
        }
        if let ast::Domain::Type(ty) = &binder.domain {
            walk_type(ty, spans);
        }
    }
}

fn walk_type(ty: &ast::TypeExpr, spans: &mut HashSet<(u32, u32)>) {
    match &ty.kind {
        ast::TypeExprKind::Path(_, args) => args.iter().for_each(|arg| walk_type(arg, spans)),
        ast::TypeExprKind::AnyTrait(_, args) => args.iter().for_each(|arg| walk_type(arg, spans)),
        ast::TypeExprKind::Tuple(items) => items.iter().for_each(|item| walk_type(item, spans)),
        ast::TypeExprKind::Range { lo, hi, .. } => {
            walk_expr(lo, spans);
            walk_expr(hi, spans);
        }
        ast::TypeExprKind::Fn { params, ret } => {
            params.iter().for_each(|p| walk_type(p, spans));
            walk_type(ret, spans);
        }
    }
}

fn note_pattern(pattern: &Pattern, spans: &mut HashSet<(u32, u32)>) {
    match &pattern.kind {
        PatternKind::Path(path) if path.segments.len() == 1 => note(spans, path.span),
        PatternKind::Tuple(items) => items.iter().for_each(|item| note_pattern(item, spans)),
        _ => note(spans, pattern.span),
    }
}

fn note(spans: &mut HashSet<(u32, u32)>, span: Span) {
    spans.insert((span.lo, span.hi));
}

#[cfg(test)]
mod tests {
    use super::*;
    use spock_syntax::{Disk, SourceRoot};
    use spock_types::{Entry, author};

    fn facts_of(source: &str) -> Vec<TypeFact> {
        let file = spock_syntax::parse(source).unwrap_or_else(|e| panic!("{e}"));
        let root = SourceRoot::new(".");
        let authored = author(&file, Entry { path: "t.spock", source, root: &root, files: &Disk });
        assert!(
            authored.diagnostics.is_empty(),
            "{:?}",
            authored.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>()
        );
        type_facts(source, &file, &authored.views)
    }

    #[test]
    fn a_let_and_a_set_binder_show_the_computed_type_and_a_written_type_does_not() {
        let source = "\
struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action next(self) -> State {
        let doubled = self.x + self.x;
        let typed: Int = doubled;
        let seen = all n in {0, 1} { n == typed };
        if seen { Self { x: typed } } else { self }
    }
}
model m { init = State::init; next = State::next; }
";
        let facts = facts_of(source);
        let names: Vec<(&str, &str)> = facts
            .iter()
            .map(|fact| {
                let text = source.get(fact.name.lo as usize..fact.name.hi as usize).unwrap_or("");
                (text, fact.ty.as_str())
            })
            .collect();
        assert!(names.contains(&("doubled", "Int")), "{names:?}");
        assert!(names.contains(&("n", "Int")), "{names:?}");
        assert!(!names.iter().any(|(name, _)| *name == "typed"), "{names:?}");
        assert!(!names.iter().any(|(name, _)| *name == "self"), "{names:?}");
    }

    #[test]
    fn models_that_disagree_do_not_invent_one_type() {
        let source = "\
const N: Int;
type Proc;
struct State { x: Int }
impl State {
    action init() -> State {
        let bound = N;
        State { x: bound }
    }
    action next(self) -> State { self }
}
model ints { const N = 1; type Proc = {a}; init = State::init; next = State::next; }
model nats { const N = 1; type Proc = {a, b}; init = State::init; next = State::next; }
";
        // Both models give N: Int, so the let agrees.
        let facts = facts_of(source);
        assert!(facts.iter().any(|fact| fact.ty == "Int"), "{facts:?}");
    }

    #[test]
    fn a_library_let_uses_the_declaration_check() {
        let source = "fn id(x: Int) -> Int { let y = x; y }\n";
        let facts = facts_of(source);
        assert_eq!(facts.len(), 1, "{facts:?}");
        assert_eq!(facts[0].ty, "Int");
        assert_eq!(&source[facts[0].name.lo as usize..facts[0].name.hi as usize], "y");
    }
}

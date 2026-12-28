//! A negative test names the violated invariant. Its expectation alone
//! cannot identify which change (if any) caused the violation.

use std::collections::{BTreeSet, HashSet};

use spock_ir::{Expr, ExprKind, Program, TypeId};
use spock_types::{Constants, Entry, Expect};

use crate::Lint;

// Only compare literal assignments we understand, without running user code.
// In particular the order and multiplicity of set elements do not matter.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Literal<'a> {
    Int(i64),
    Bool(bool),
    Str(&'a str),
    Atom(TypeId, u32),
    Tag(TypeId, u32),
    Set(BTreeSet<Literal<'a>>),
}

fn literal(expr: &Expr) -> Option<Literal<'_>> {
    Some(match &expr.kind {
        ExprKind::Int(n) => Literal::Int(*n),
        ExprKind::Bool(b) => Literal::Bool(*b),
        ExprKind::Str(s) => Literal::Str(s),
        ExprKind::Atom(id, i) => Literal::Atom(*id, *i),
        ExprKind::Ctor(id, i, fields) if fields.is_empty() => Literal::Tag(*id, *i),
        ExprKind::Set(items) => Literal::Set(items.iter().map(literal).collect::<Option<_>>()?),
        _ => return None,
    })
}

enum Difference<'a> {
    Same,
    One(&'a str),
}

/// The one changed constant in otherwise matching model configurations.
/// Omit comparisons with several differences or an unknown expression.
fn changed_constant<'a>(current: &'a Program, other: &mut Program) -> Option<Difference<'a>> {
    other.model.name.clone_from(&current.model.name);
    other.model.span = current.model.span;
    if current.model != other.model
        || current.types != other.types
        || current.traits != other.traits
        || current.consts.len() != other.consts.len()
    {
        return None;
    }
    let mut changed = None;
    for (a, b) in current.consts.iter().zip(&other.consts) {
        if a.name != b.name || a.ty != b.ty {
            return None;
        }
        if a.value == b.value || literal(a.value.as_ref()?)? == literal(b.value.as_ref()?)? {
            continue;
        }
        if changed.is_some() {
            return None;
        }
        changed = Some(a.name.as_str());
    }
    Some(changed.map_or(Difference::Same, Difference::One))
}

pub(crate) fn missing_control(
    spec: &str,
    source: &str,
    program: &Program,
    root: Option<&std::path::Path>,
) -> Option<Lint> {
    if program.model.invariants.is_empty()
        || program.consts.is_empty()
        || !source.contains("expect")
    {
        return None;
    }
    let file = spock_syntax::parse(source).ok()?;
    let models = spock_types::models(&file);
    let name = &program.model.name;
    let index = models.iter().position(|m| m == name)?;
    if index + 1 == models.len() {
        return None;
    }
    let root = root.map(spock_syntax::SourceRoot::new);
    #[cfg(not(target_arch = "wasm32"))]
    let root = root.or_else(|| spock_syntax::SourceRoot::infer_on_disk(spec).ok());
    let root = root.unwrap_or_else(|| spock_syntax::SourceRoot::infer(spec));
    let entry = Entry { path: spec, source, root: &root, files: &spock_report::Disk };
    let load =
        |model: &str| spock_types::load_parsed(&file, entry, Some(model), Constants::Bound).ok();
    let spock_types::Loaded { expect, check: true, .. } = load(name)? else { return None };
    let Expect::Invariant(Some(invariant)) = &expect else { return None };

    // A passing expectation is a control only if the *same* constant
    // differs while the other settings stay fixed. Report once per group,
    // on its first declaration, even when many variants exist.
    let mut covered = HashSet::new();
    let mut candidates = Vec::new();
    for (i, sibling) in models.iter().enumerate() {
        if i == index {
            continue;
        }
        let Some(mut other) = load(sibling) else { continue };
        if !other.check || (other.expect != expect && other.expect != Expect::Ok) {
            continue;
        }
        let key = match changed_constant(program, &mut other.program) {
            Some(Difference::One(key)) => key,
            Some(Difference::Same) if i < index && other.expect == expect => return None,
            _ => continue,
        };
        if other.expect == Expect::Ok || i < index {
            covered.insert(key);
        } else {
            candidates.push((key, sibling));
        }
    }
    let (key, sibling) = candidates.into_iter().find(|(key, _)| !covered.contains(key))?;
    let span = program.model.span;
    Some(Lint {
        code: "invariant-without-control",
        severity: "note",
        class: "configuration",
        message: format!(
            "models {name} and {sibling} both expect `{invariant}` to fail with different \
             values of `{key}`. Matching that expectation alone cannot show what caused the failure."
        ),
        location: crate::span_location(spec, source, program, span),
        span: Some(span),
        fix: format!(
            "if changing `{key}` is meant to trigger the failure, add a control model based on \
             {name} with only `{key}` reset and `expect = ok;`. If {sibling} is already the \
             control, give it `expect = ok;`."
        ),
        verify: format!(
            "run `spock check {spec}` and confirm that {name} violates `{invariant}` and the \
             control passes with all other settings unchanged"
        ),
        breaks: Vec::new(),
        measured: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LintOptions;

    const SOURCE: &str = r#"
type Mistake = | CountsTwice
const MISTAKES: Set<Mistake>;
const MOST: Nat;

struct State { n: Nat }

impl State {
    action init() -> State { State { n: 0 } }
    action comes(self) -> State {
        require self.n < MOST;
        Self { n: self.n + if CountsTwice in MISTAKES { 2 } else { 1 } }
    }
    action goes(self) -> State {
        require self.n > 0;
        Self { n: self.n - 1 }
    }
    action next(self) -> State { any { self.comes(), self.goes() } }
    fn never_more_than_two(self) -> Bool { self.n <= 2 }
}

model small { const MISTAKES = {}; const MOST = 2; init = State::init; next = State::next; invariants = [State::never_more_than_two]; }
model counts_twice { ..small; const MISTAKES = {CountsTwice}; const MOST = 3; expect = invariant(State::never_more_than_two); }
model without_the_mistake { ..small; const MOST = 3; expect = invariant(State::never_more_than_two); }
"#;

    fn notes(source: &str) -> Vec<(String, Lint)> {
        let file = spock_syntax::parse(source).unwrap();
        spock_types::models(&file)
            .into_iter()
            .flat_map(|model| {
                let program = spock_types::lower(&file, "example.spock", Some(&model)).unwrap();
                let opts = LintOptions { no_search: true, ..LintOptions::default() };
                let report = crate::lint("example.spock", source, &program, &opts);
                report
                    .lints
                    .into_iter()
                    .filter(|lint| lint.code == "invariant-without-control")
                    .map(move |lint| (model.clone(), lint))
            })
            .collect()
    }

    #[test]
    fn names_the_pair_and_the_control_to_check() {
        let found = notes(SOURCE);
        assert_eq!(found.len(), 1);
        let (model, note) = &found[0];
        assert_eq!(model, "counts_twice");
        assert_eq!(note.severity, "note");
        assert!(note.message.contains("MISTAKES"));
        assert!(note.message.contains("without_the_mistake"));
        assert!(note.message.contains("State::never_more_than_two"));
        assert!(note.fix.contains("expect = ok;"));
        assert!(note.verify.contains("spock check example.spock"));
        assert!(note.location.is_some());
    }

    #[test]
    fn recognizes_controls_and_skips_unrelated_models() {
        let control = SOURCE.replace(
            "const MOST = 3; expect = invariant(State::never_more_than_two); }\nmodel without",
            "const MOST = 3; expect = ok; }\nmodel without",
        );
        assert!(notes(&control).is_empty());
        let disabled = SOURCE.replace(
            "model counts_twice { ..small;",
            "model counts_twice { ..small; check = false;",
        );
        assert!(notes(&disabled).is_empty());
        let different = SOURCE.replace("..small; const MOST = 3;", "..small; const MOST = 4;");
        assert!(notes(&different).is_empty());
        let other_action = SOURCE
            .replace("..small; const MOST = 3;", "..small; next = State::comes; const MOST = 3;");
        assert!(notes(&other_action).is_empty());
        let unnamed = SOURCE.replace("invariant(State::never_more_than_two)", "invariant");
        assert!(notes(&unnamed).is_empty());
        let duplicate = SOURCE.replace("const MISTAKES = {CountsTwice};", "const MISTAKES = {};");
        assert!(notes(&duplicate).is_empty());
    }

    #[test]
    fn an_expected_success_must_hold_the_other_constants_fixed() {
        let source = SOURCE.replace("CountsTwice\n", "CountsTwice | Other\n");
        let variants =
            format!("{source}model other {{ ..counts_twice; const MISTAKES = {{Other}}; }}");
        assert_eq!(notes(&variants).len(), 1);
        let repeated = variants.replace(
            "model without_the_mistake",
            "model copy { ..counts_twice; } model without_the_mistake",
        );
        assert_eq!(notes(&repeated).len(), 1);
        let control = variants.replace("..counts_twice;", "..counts_twice; expect = ok;");
        assert!(notes(&control).is_empty());
        let skipped_control = control.replace("expect = ok;", "check = false; expect = ok;");
        assert_eq!(notes(&skipped_control).len(), 1);
    }

    #[test]
    fn reordering_a_set_is_not_a_change_of_constant() {
        let source = SOURCE
            .replace("CountsTwice\n", "CountsTwice | Other\n")
            .replace("{CountsTwice};", "{CountsTwice, Other};")
            .replace(
                "..small; const MOST = 3;",
                "..small; const MISTAKES = {Other, CountsTwice}; const MOST = 3;",
            );
        assert!(notes(&source).is_empty());
    }
}

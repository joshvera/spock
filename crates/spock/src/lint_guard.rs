//! `redundant-guard`'s check that the guard is redundant: the model with the `require` (or its
//! conjunct) deleted gives the same answer and the same search, every state and every
//! transition. A guard goal no state meets is only a candidate. Under an `any` inside the
//! action, a require that filters the choice, as Paxos's rule that a new ballot proposes the
//! value a quorum may have chosen, never alone disables the action (some choice passes it),
//! yet deleting it adds behaviors: its goal is unreachable and the guard is not redundant.
//!
//! The deletion is checked in every model of the file whose search finishes: a guard one
//! model's constants make redundant may be the one that keeps another model's invariant.

use serde_json::{Value, json};
use spock_engine::{Options, Report};
use spock_ir::{BinOp, Expr, ExprKind, Program, Step};

use crate::lint_cmd::answer;

/// What deleting a guard does to one model's search.
enum Effect {
    /// The same answer, states and transitions, with the deleted model's numbers.
    Same(Value),
    /// A different answer, states or transitions.
    Changed,
    /// A search didn't finish within the budget, or the guard isn't in the model.
    Unknown,
}

/// One model of the file, and its search once a deletion asks for it.
struct Model {
    name: String,
    program: Program,
    report: Option<Report>,
}

/// The file's models: the linted one first, then the others. A guard one model makes
/// redundant may be load-bearing in another, with other constants, so a deletion is checked
/// in each.
pub(crate) struct Models {
    models: Vec<Model>,
    budget: u64,
}

impl Models {
    pub(crate) fn of(spec: &str, program: &Program, budget: u64) -> Models {
        let linted = &program.model.name;
        let mut models =
            vec![Model { name: linted.clone(), program: program.clone(), report: None }];
        if let Ok(source) = std::fs::read_to_string(spec) {
            let names = spock_syntax::parse(&source).map(|f| spock_types::models(&f));
            for name in names.unwrap_or_default().into_iter().filter(|m| m != linted) {
                if let Ok(program) = spock_types::load(spec, &source, Some(&name)) {
                    models.push(Model { name, program, report: None });
                }
            }
        }
        Models { models, budget }
    }

    /// The comparison when deleting the guard (the coverage report's entry: its place by
    /// file, line and column, and whether it is a conjunct) from `action` changes nothing in
    /// the linted model and in each other model whose searches finish; `None` when it
    /// changes something in any model, or when the linted model's searches don't finish.
    pub(crate) fn deletable(&mut self, action: &str, guard: &Value) -> Option<Value> {
        let budget = self.budget;
        let mut checked = serde_json::Map::new();
        let mut unchecked = Vec::new();
        for (i, model) in self.models.iter_mut().enumerate() {
            match model.effect(action, guard, budget) {
                Effect::Same(numbers) => {
                    checked.insert(model.name.clone(), numbers);
                }
                Effect::Changed => return None,
                Effect::Unknown if i == 0 => return None,
                Effect::Unknown => unchecked.push(model.name.clone()),
            }
        }
        Some(json!({
            "budget": budget,
            "models": checked,
            "unchecked": unchecked,
            "same_answer": true,
            "same_states": true,
            "same_transitions": true,
        }))
    }
}

impl Model {
    fn effect(&mut self, action: &str, guard: &Value, budget: u64) -> Effect {
        let part = !guard["part"].is_null();
        let Some(without) = without_guard(&self.program, action, &guard["at"], part) else {
            return Effect::Unknown;
        };
        let complete = |r: &Report| r.distinct < budget;
        let before = self.report.get_or_insert_with(|| search(&self.program, budget));
        if !complete(before) {
            return Effect::Unknown;
        }
        let after = search(&without, budget);
        if !complete(&after) {
            return Effect::Unknown;
        }
        if answer(&before.outcome) == answer(&after.outcome)
            && before.distinct == after.distinct
            && before.generated == after.generated
        {
            Effect::Same(json!({
                "answer": answer(&after.outcome),
                "distinct": after.distinct,
                "generated": after.generated,
            }))
        } else {
            Effect::Changed
        }
    }
}

fn search(program: &Program, budget: u64) -> Report {
    let options = Options { progress: false, max_distinct: Some(budget), ..Options::default() };
    spock_check::check(program, &options, None).report
}

/// `program` with the require of `action` that starts at `at`, or its conjunct there when
/// `part`, made `true`.
fn without_guard(program: &Program, action: &str, at: &Value, part: bool) -> Option<Program> {
    let file = at["file"].as_str()?;
    let place = (at["line"].as_u64()? as usize, at["column"].as_u64()? as usize);
    let index = program.files.iter().position(|f| f == file)? as u32;
    let text = std::fs::read_to_string(file).ok()?;
    let starts_here =
        |e: &Expr| e.span.file == index && spock_syntax::line_col(&text, e.span.lo) == place;
    let mut out = program.clone();
    let a = out.actions.iter_mut().find(|a| a.name == action)?;
    delete(&mut a.body, &starts_here, part).then_some(out)
}

/// Makes the first require condition that `here` picks, or with `part` the first conjunct of
/// one, `true`.
fn delete(step: &mut Step, here: &impl Fn(&Expr) -> bool, part: bool) -> bool {
    match step {
        Step::If { cond, then, otherwise } => {
            let found = if part {
                conjunct(cond, here)
            } else if here(cond) {
                cond.kind = ExprKind::Bool(true);
                true
            } else {
                false
            };
            found || delete(then, here, part) || delete(otherwise, here, part)
        }
        Step::Let { then, .. } | Step::OneOf { then, .. } | Step::Bind { then, .. } => {
            delete(then, here, part)
        }
        Step::Any(steps) => steps.iter_mut().any(|s| delete(s, here, part)),
        Step::Match { arms, .. } => arms.iter_mut().any(|(_, s)| delete(s, here, part)),
        Step::Yield(_) | Step::Stop | Step::Random { .. } => false,
    }
}

/// Makes the conjunct of `e` that `here` picks, one that isn't itself a conjunction, `true`.
fn conjunct(e: &mut Expr, here: &impl Fn(&Expr) -> bool) -> bool {
    if let ExprKind::Binary(BinOp::And, a, b) = &mut e.kind {
        return conjunct(a, here) || conjunct(b, here);
    }
    if here(e) {
        e.kind = ExprKind::Bool(true);
        return true;
    }
    false
}

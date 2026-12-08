//! `redundant-guard`'s check that the guard is redundant: the model with the `require` (or its
//! conjunct) deleted gives the same answer and the same search, every state and every
//! transition. A guard goal no state meets is only a candidate. Under an `any` inside the
//! action, a require that filters the choice, as Paxos's rule that a new ballot proposes the
//! value a quorum may have chosen, never alone disables the action (some choice passes it),
//! yet deleting it adds behaviors: its goal is unreachable and the guard is not redundant.

use serde_json::{Value, json};
use spock_engine::{Options, Report};
use spock_ir::{BinOp, Expr, ExprKind, Program, Step};

use crate::lint_cmd::answer;

/// The model's search, once, to compare each deletion with.
pub(crate) struct Baseline {
    report: Report,
    budget: u64,
}

impl Baseline {
    pub(crate) fn of(program: &Program, budget: u64) -> Baseline {
        Baseline { report: search(program, budget), budget }
    }

    /// The comparison when deleting the guard at `at` (the coverage report's place: file,
    /// line, column) from `action` changes nothing; `None` when it changes the answer, the
    /// states or the transitions, when a search doesn't finish, or when the guard isn't
    /// found.
    pub(crate) fn deletable(
        &self,
        program: &Program,
        action: &str,
        guard: &Value,
    ) -> Option<Value> {
        let without = without_guard(program, action, &guard["at"], !guard["part"].is_null())?;
        let after = search(&without, self.budget);
        let before = &self.report;
        let complete = |r: &Report| r.distinct < self.budget;
        let same = complete(before)
            && complete(&after)
            && answer(&before.outcome) == answer(&after.outcome)
            && before.distinct == after.distinct
            && before.generated == after.generated;
        same.then(|| {
            json!({
                "budget": self.budget,
                "deleted": {
                    "answer": answer(&after.outcome),
                    "distinct": after.distinct,
                    "generated": after.generated,
                },
                "same_answer": true,
                "same_states": true,
                "same_transitions": true,
            })
        })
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

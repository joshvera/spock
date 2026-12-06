//! Guard coverage of a trace check (RFD0016, RFD0008's coverage): while `spock trace` matches
//! a run, which of `--cover guards`' goals held in the states the run could be in, and where.
//!
//! A pinned case for a guard goal is only the inputs to a state where that guard alone refuses
//! an input. Replayed against an implementation, the run may not get there: the
//! implementation's own choices can take it to another state the model allows, and the trace
//! still matches. This says whether it got there, from the run itself, with the same goals
//! `--cover guards` searches for: the program gets the goal actions `a@k`, stutters `next`
//! binds that hold where require `k` alone keeps `a` disabled, and the trace check records
//! each goal step it runs `next` into from a state the run could be in. A goal step never
//! matches an event, so the verdict is the plain check's.

use spock_ir::{ActionId, Program, Span, Trace};

use crate::{
    Backend,
    requires::{Form, augment_with},
    trace::{GoalHit, NO_GOAL, Options, Outcome, Report, validate_recording},
};

/// A goal of `--cover guards`: require `index` (conjunct `part`) of `action` alone refuses an
/// input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardGoal {
    pub action: ActionId,
    pub index: u32,
    pub part: Option<u32>,
    pub span: Span,
    /// Whether the action is one the model's `hidden` lists: its goal can hold, but no
    /// pinned case drives it.
    pub hidden: bool,
}

/// The goals, and where the run held them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Covered {
    pub form: Form,
    pub goals: Vec<GuardGoal>,
    /// By goal (an index into `goals`), line and arguments.
    pub hits: Vec<GoalHit>,
}

/// Checks `trace` against `program`'s model, as [`crate::validate`] does, and records where each
/// guard goal held. `None` when the check stopped before recording any.
///
/// `form` is the goals' form, as `--cover guards` reports it for the case replayed: a goal held
/// in the other form is another goal. Without one, the unique-cause goals, or the
/// short-circuit ones where evaluating those stops the check.
pub fn validate_guards(
    program: &Program,
    trace: &Trace,
    options: &Options,
    backend: Backend,
    form: Option<Form>,
) -> (Report, Option<Covered>) {
    let mut last = None;
    let forms = match form {
        Some(form) => vec![form],
        None => vec![Form::UniqueCause, Form::ShortCircuit],
    };
    let only = forms.len() == 1;
    for form in forms {
        let (mut augmented, planned) = augment_with(program, form, program.actions.len(), true);
        // The goals go into a copy of `next` that the model steps by, so an action that calls
        // `next` itself, as a `log` action may, still calls the model's own.
        let next = program.model.next;
        let mut stepping = augmented.actions[next.index()].clone();
        stepping.name = format!("{}@goals", stepping.name);
        augmented.actions[next.index()] = program.actions[next.index()].clone();
        augmented.model.next = ActionId(augmented.actions.len() as u32);
        augmented.actions.push(stepping);
        let mut map = vec![NO_GOAL; augmented.actions.len()];
        for (i, goal) in planned.iter().enumerate() {
            map[goal.goal.index()] = i as u32;
        }
        let (report, hits) = validate_recording(&augmented, trace, options, backend, map);
        let goals = planned
            .iter()
            .map(|g| GuardGoal {
                action: g.action,
                index: g.index,
                part: g.part,
                span: g.span,
                hidden: program.model.hidden.contains(&g.action),
            })
            .collect();
        let covered = Covered { form, goals, hits };
        // A negated require can make the rest of its action undefined, as `m[k]` after
        // `require k in m`: the short-circuit goals don't run it.
        if matches!(report.outcome, Outcome::Error { .. }) && form == Form::UniqueCause && !only {
            last = Some((report, covered));
            continue;
        }
        return (report, Some(covered));
    }
    let (report, _) = last.expect("the unique-cause form ran");
    (report, None)
}

#[cfg(test)]
mod tests {
    use spock_ir::{Event, Seen, Value};

    use super::*;

    /// A counter that ticks to 2 and a hidden reset: tick's guard alone refuses at 2, and
    /// with the reset hidden, after the second tick the run is at 2 or, reset, at 0.
    fn counter(hidden: bool) -> (Program, ActionId) {
        let hide = if hidden { "hidden = [State::reset];" } else { "" };
        let source = format!(
            "struct State {{ x: Int, y: Int }}
impl State {{
    action init() -> State {{ State {{ x: 0, y: 0 }} }}
    action tick(self) -> State {{ require self.x < 2; Self {{ x: self.x + 1, y: self.y }} }}
    action reset(self) -> State {{ require self.y == 0; Self {{ x: 0, y: 1 }} }}
    action step(self) -> State {{ any {{ self.tick(), self.reset(), }} }}
}}
model m {{ init = State::init; next = State::step; {hide} deadlock = false; }}
"
        );
        let program = spock_types::load("counter.spock", &source, Some("m")).expect("the spec");
        let tick = program.actions.iter().position(|a| a.name == "State::tick");
        (program, ActionId(tick.expect("State::tick") as u32))
    }

    fn event(tick: ActionId, i: u32, x: Option<i64>) -> Event {
        let x = x.map_or(Seen::Unknown, |x| Seen::Is(Value::Int(x)));
        Event {
            action: (i > 0).then(|| (tick, Vec::new())),
            state: Seen::Fields(vec![x, Seen::Unknown]),
            line: i + 1,
        }
    }

    fn tick_hits(hidden: bool, last: Option<i64>) -> (Report, Vec<GoalHit>) {
        let (program, tick) = counter(hidden);
        let trace = Trace {
            events: vec![event(tick, 0, Some(0)), event(tick, 1, Some(1)), event(tick, 2, last)],
        };
        let (report, covered) =
            validate_guards(&program, &trace, &Options::default(), Backend::default(), None);
        let covered = covered.expect("recorded");
        let i = covered.goals.iter().position(|g| g.action == tick).expect("tick's goal");
        let hits = covered.hits.into_iter().filter(|h| h.goal == i as u32).collect();
        (report, hits)
    }

    #[test]
    fn a_goal_held_after_the_last_line_is_recorded_there() {
        let (report, hits) = tick_hits(false, Some(2));
        assert!(matches!(report.outcome, Outcome::Matches { .. }));
        assert_eq!(hits.len(), 1);
        assert_eq!((hits[0].after, hits[0].states, hits[0].of), (2, 1, 1));
    }

    #[test]
    fn a_goal_held_in_some_states_says_how_many() {
        // The reset is hidden: after the second tick the run is at 2, or reset to 0.
        let (report, hits) = tick_hits(true, None);
        assert!(matches!(report.outcome, Outcome::Matches { .. }));
        let end: Vec<_> = hits.iter().filter(|h| h.after == 2).collect();
        assert_eq!(end.len(), 1);
        assert!(end[0].states < end[0].of, "{end:?}");
    }

    #[test]
    fn a_hidden_action_has_goals_too() {
        let (program, tick) = counter(true);
        let trace = Trace { events: vec![event(tick, 0, Some(0)), event(tick, 1, Some(1))] };
        let (_, covered) =
            validate_guards(&program, &trace, &Options::default(), Backend::default(), None);
        let covered = covered.expect("recorded");
        let reset = covered.goals.iter().position(|g| g.hidden).expect("reset's goal");
        assert_eq!(program.actions[covered.goals[reset].action.index()].name, "State::reset");
    }

    #[test]
    fn recording_goals_keeps_the_verdict() {
        let (program, tick) = counter(false);
        let trace = Trace { events: vec![event(tick, 0, Some(0)), event(tick, 1, Some(5))] };
        let plain = crate::validate(&program, &trace, &Options::default());
        let (report, _) =
            validate_guards(&program, &trace, &Options::default(), Backend::default(), None);
        assert_eq!(plain.outcome, report.outcome);
        assert_eq!(plain.generated, report.generated);
    }
}

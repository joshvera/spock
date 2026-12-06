//! Trace validation (RFD0008): whether some behavior of the model matches a trace of a
//! system's run, and when none does, the first event no behavior explains and why.
//!
//! The check keeps every state the run could be in after each event, without duplicates.
//! From each, it runs `next` in machine code. A successor joins the states after the next
//! event if it matches the event, and the states before the event if its action is one the
//! model's `hidden` lists, which the system doesn't log. The states kept are all those a
//! behavior that matches the events so far can be in, so an event that no state leads to is
//! one that no behavior explains.
//!
//! Matching compares words. The values a trace saw are interned in the check's store before
//! it starts, and two interned values are equal exactly when their words are, so a state
//! matches an event without being decoded.

use std::time::Duration;

use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use spock_ir::{
    Action, ActionId, Event, FnId, Local, Program, Seen, Span, Trace, Ty, Type, TypeDefKind,
};

mod logs;

pub(crate) use logs::validate_logs;
pub use logs::{Cut, LogsReport, Search};

use crate::{
    Backend,
    clock::Instant,
    code::{Arg, Compiled, Fields, Predicate, Site},
    compile::compile,
    layout::Domain,
    order::cmp,
    properties,
    report::{State, Value, decode, decode_fields},
    rt::{Error, Heap},
    search::{failing, panic_message},
    store::{FIRST_LOG2, Store},
    threads::{self, NoStack},
    vm::{Emitted, Noted, Vm},
    word::Word,
};

/// How to check a trace. The actions the system doesn't log are the model's `hidden`: any
/// number of their steps may come between two events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Options {
    /// The most states the run may be in at an event. Past it the check stops with an error:
    /// the trace says too little to tell the states apart.
    pub max_states: usize,
    /// A goal to evaluate on the states the run could be in at the trace's last event, once
    /// a behavior matches every event: the name of a `fn(self: State) -> Bool`, `State::f` or
    /// `f`, whose *negation* is the goal, as with a `seek_*` model's search invariant. The goal
    /// is reached in a state where the function is false. [`Report::goal`] says in how many.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
}

impl Default for Options {
    fn default() -> Options {
        Options { max_states: 1_000_000, goal: None }
    }
}

/// In how many of the states the run could be in a goal holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Holds {
    /// In every one: the run reached the goal.
    All,
    /// In some but not all: the trace says too little to tell whether the run reached it.
    Some,
    /// In none: the run took a branch away from it.
    None,
}

/// Whether a goal holds in the states the run could be in at an event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Goal {
    /// The function whose negation is the goal, as the program names it.
    pub name: String,
    pub holds: Holds,
    /// The states right after the event the goal holds in.
    pub holding: usize,
    /// The states the run could be in right after the event.
    pub candidates: usize,
    /// The same over those states closed under hidden steps, which the run could have taken
    /// since; none when the model has no hidden actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<Closed>,
}

/// In how many of the states the run could be in an event's step is enabled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Enabled {
    pub holds: Holds,
    /// The candidates from which a step matches the event directly, no hidden step first.
    pub enabled: usize,
    /// The states the run could be in right after the last event.
    pub candidates: usize,
    /// The same over those states closed under hidden steps, each still counted only if a step
    /// matches the event from it directly; none when the model has no hidden actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closed: Option<Closed>,
}

/// A count over the states the run could be in after the last event and every hidden step it
/// may have taken since. Both counts are kept: right after a line the direct one blames no
/// correct run, and the closed one says what a hidden step could have changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    pub holds: Holds,
    /// The states counted: the goal holds in them, or the event is enabled from them.
    pub count: usize,
    /// The states closed under hidden steps.
    pub candidates: usize,
}

impl Holds {
    fn of(holding: usize, candidates: usize) -> Holds {
        match holding {
            0 => Holds::None,
            n if n == candidates => Holds::All,
            _ => Holds::Some,
        }
    }
}

impl Closed {
    fn of(count: usize, candidates: usize) -> Closed {
        Closed { holds: Holds::of(count, candidates), count, candidates }
    }
}

/// What checking a trace found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    /// How many of the trace's events, from the first, a behavior matches.
    pub matched: usize,
    /// The most states the run could have been in at one event, hidden steps included: how
    /// much the trace left open.
    pub most: usize,
    /// The successors generated.
    pub generated: u64,
    pub elapsed: Duration,
    pub outcome: Outcome,
    /// With [`Options::goal`], when a behavior matches every event: whether the goal holds in
    /// the states the run could be in after the last.
    /// Boxed, to keep a report, which a refused push returns, small.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<Box<Goal>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// A behavior of the model matches every event: `behavior`, from its initial state to the
    /// state after the last event, hidden steps included.
    Matches { behavior: Vec<Matched> },
    /// A state a behavior matching the trace up to `at` can reach violates the invariant
    /// `name`. `behavior` ends in that state, whose `event` is `Some(at)` or, for a hidden
    /// step before `at`, `None`. With partial observation the run may well not be in the one
    /// state `behavior` shows: `census` says how many it could be in violate `name`.
    InvariantViolated { name: String, at: usize, census: Option<Census>, behavior: Vec<Matched> },
    /// An initial state or step along a behavior matching the trace up to `at` violates the
    /// step or initial property `name`. `behavior` ends in that state.
    PropertyViolated { name: String, at: usize, behavior: Vec<Matched> },
    /// No behavior matches the events up to `at`, an index into the trace's events, while
    /// `behavior` matches those before it. `misses` says why the event's step fails from a
    /// few of the states the run could be in before it.
    Diverges { at: usize, behavior: Vec<Matched>, misses: Vec<Miss> },
    /// The check couldn't finish: at the event `at`, if it got to one, after `behavior`.
    Error { message: String, span: Option<Span>, at: Option<usize>, behavior: Vec<Matched> },
}

/// How many of the states the run could be in at a line violate an invariant: `states` of the
/// `of` distinct states after the line's event, with those a hidden step reached before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Census {
    pub states: usize,
    pub of: usize,
}

/// The most states the run could be in that a violation's census goes on to count. Past it the
/// census is left out: a hidden action can reach more states than anyone wants counted.
const CENSUS_LIMIT: usize = 10_000;

/// A state of a behavior that matches a trace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Matched {
    /// The event the state matches, an index into the trace's events. None after a hidden
    /// step.
    pub event: Option<usize>,
    /// The state, with the step to it. Its action is None for an initial state and for a
    /// stutter.
    pub state: State,
    /// For a step of a line the model's `log` action maps to several (RFD0008 slice 2, phase
    /// B): which. Its event is None before the line's last step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<Part>,
}

/// The step `k` (from 1) of the `of` steps the line of event `event` maps to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub event: usize,
    pub k: u32,
    pub of: u32,
}

/// Why an event's step fails from one of the states the run could be in before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Miss {
    /// The state: None for the first event, which has none before it.
    pub from: Option<State>,
    pub why: Why,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Why {
    /// The event's action isn't enabled in the state. For the first event: the model has no
    /// initial state.
    NotEnabled,
    /// The action is enabled only with other arguments: a few of those the spec takes.
    Arguments(Vec<Vec<Value>>),
    /// No step the event allows reaches a state that matches it. `step` is the closest, the
    /// one with the fewest differences, or the stutter when it is None. `differences` are
    /// where it differs from what the event saw.
    Differs { step: Option<State>, differences: Vec<Difference> },
    /// The event is a line of the system's own log, and the model's `log` action maps it, from
    /// this state, only to `step`: a state no step of `next` reaches (RFD0008 Slice 2).
    NotNext { step: State },
    /// The line is mapped to several steps, and the `k`th of them (from 1), to `step`, is no
    /// step of `next` from the one before (RFD0008 slice 2, phase B).
    StepNotNext { k: u32, of: u32, step: State },
}

/// A place where a state differs from what an event saw of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Difference {
    /// Where, from a field of the state.
    pub path: Vec<Select>,
    /// What the event saw there: None when it saw only parts of it.
    pub seen: Option<Value>,
    /// What the spec's state has there: None when its map or sequence has nothing there.
    pub spec: Option<Value>,
}

/// A step along a path into a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Select {
    /// A field of a struct, the state's too, or a component of a tuple, by index.
    Field(u32),
    Key(Value),
    /// A position in a sequence, from 0.
    Item(u32),
}

/// How many of the states before an event a divergence says why the event fails from.
const MISSES: usize = 3;
/// How many lists of arguments [`Why::Arguments`] gives.
const ARGUMENTS: usize = 8;
/// How many steps a miss compares with the event, to find the closest.
const CANDIDATES: usize = 10_000;
/// The parent of an initial state.
const ROOT: u32 = u32::MAX;
/// Why an action can't be one of a trace's steps.
const NAMES_NO_STEP: &str = "names no step of next: spock names a step by the innermost \
                             action it calls on `self` in tail position";

/// Returns the sorted, deduplicated names of every action that can name a step of
/// `program.model.next` — matching the exact tail-call step sites (`compiled.code.sites`)
/// that `spock trace` uses to label transitions and validate `hidden` / trace labels.
pub fn step_actions(program: &Program) -> Vec<String> {
    use spock_ir::{ActionId, Expr, ExprKind, LocalId, Step};

    #[allow(clippy::too_many_arguments)]
    fn walk(
        program: &Program,
        step: &Step,
        namer: ActionId,
        cur_names: bool,
        self_locals: &[LocalId],
        visiting: &mut Vec<(ActionId, ActionId, bool)>,
        out: &mut Vec<ActionId>,
    ) {
        // The steps still to walk, each with the locals that hold `self` there, on a stack: a
        // step's lets, `require`s and `else if`s nest each in the last, as deep as a spec writes
        // them. The walk recurses only into the actions a step calls, which don't recurse.
        let mut todo = vec![(step, self_locals.to_vec())];
        while let Some((step, mut self_locals)) = todo.pop() {
            match step {
                Step::Yield(_) | Step::Random { .. } => {
                    if !out.contains(&namer) {
                        out.push(namer);
                    }
                }
                Step::Stop => {}
                Step::Let { local, value, then } => {
                    if matches!(value.kind, ExprKind::Local(l) if self_locals.contains(&l)) {
                        self_locals.push(*local);
                    } else {
                        self_locals.retain(|l| l != local);
                    }
                    todo.push((then, self_locals));
                }
                Step::OneOf { local, then, .. } => {
                    self_locals.retain(|l| l != local);
                    todo.push((then, self_locals));
                }
                Step::Any(branches) => {
                    todo.extend(branches.iter().map(|b| (b, self_locals.clone())));
                }
                Step::If { then, otherwise, .. } => {
                    todo.push((otherwise, self_locals.clone()));
                    todo.push((then, self_locals));
                }
                Step::Match { arms, .. } => {
                    todo.extend(arms.iter().map(|(_, body)| (body, self_locals.clone())));
                }
                Step::Bind { local, action, args, then } => {
                    let tail = matches!(
                        then.as_ref(),
                        Step::Yield(Expr { kind: ExprKind::Local(l), .. }) if *l == *local
                    );
                    if !tail {
                        self_locals.retain(|l| l != local);
                        todo.push((then, self_locals));
                        continue;
                    }
                    let callee = &program.actions[action.index()];
                    let has_self = callee.locals.first().is_some_and(|l| l.name == "self");
                    let on_self = if has_self {
                        args.first().is_some_and(
                            |e| matches!(e.kind, ExprKind::Local(l) if self_locals.contains(&l)),
                        )
                    } else {
                        true
                    };
                    let callee_names = on_self && cur_names;
                    let next_namer = if callee_names { *action } else { namer };
                    let key = (*action, next_namer, callee_names);
                    if !visiting.contains(&key) {
                        visiting.push(key);
                        let callee_self: Vec<LocalId> =
                            if has_self && on_self { vec![LocalId(0)] } else { Vec::new() };
                        walk(
                            program,
                            &callee.body,
                            next_namer,
                            callee_names,
                            &callee_self,
                            visiting,
                            out,
                        );
                        visiting.pop();
                    }
                }
            }
        }
    }

    let next_id = program.model.next;
    let next_action = &program.actions[next_id.index()];
    let init_self: Vec<LocalId> = if next_action.locals.first().is_some_and(|l| l.name == "self") {
        vec![LocalId(0)]
    } else {
        Vec::new()
    };
    let mut ids = Vec::new();
    let mut visiting = vec![(next_id, next_id, true)];
    walk(program, &next_action.body, next_id, true, &init_self, &mut visiting, &mut ids);
    ids.sort_unstable_by_key(|id| id.0);
    ids.dedup();
    ids.into_iter().map(|id| program.actions[id.index()].name.clone()).collect()
}

/// Checks `trace` against `program`'s model: whether some behavior of the model matches it.
pub(crate) fn validate(
    program: &Program,
    trace: &Trace,
    options: &Options,
    backend: Backend,
) -> Report {
    // As the search does: deep recursion in a spec needs a big stack, and a panic is a bug
    // in the engine, reported as an error.
    validate_recording(program, trace, options, backend, Vec::new()).0
}

/// A goal action that held in a state the run could be in: the goal's number, from the
/// `goals` [`validate_recording`] took, the line of the trace whose states they are (from 0, the
/// initial line's), hidden steps after it included, and the goal's arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalHit {
    pub goal: u32,
    pub after: usize,
    pub args: Vec<Value>,
    /// How many of the states the run could be in there the goal holds in, with those
    /// arguments.
    pub states: usize,
    /// How many states the run could be in there.
    pub of: usize,
}

/// No goal: an entry of `goals` for an action that isn't one.
pub(crate) const NO_GOAL: u32 = u32::MAX;

/// [`validate`], also recording where the goal actions hold. `goals` gives each action, by
/// index, its goal's number, or [`NO_GOAL`]. A goal action is a stutter `next` binds (as
/// `--cover guards` adds them): its steps never match an event, so the verdict is the one
/// [`validate`] gives, and each step the check runs `next` into is a place the goal holds,
/// in a state the run could be in. After the last event, `next` runs once more from the
/// states the run could be in, for the goals that hold at the end.
pub(crate) fn validate_recording(
    program: &Program,
    trace: &Trace,
    options: &Options,
    backend: Backend,
    goals: Vec<u32>,
) -> (Report, Vec<GoalHit>) {
    let started = Instant::now();
    // As the search does: deep recursion in a spec needs a big stack, and a panic is a bug
    // in the engine, reported as an error.
    let joined =
        crate::threads::on_big_stack(|| run(program, trace, options, started, backend, goals));
    joined.unwrap_or_else(|panic| {
        let message = panic_message(&*panic);
        let outcome = Outcome::Error { message, span: None, at: None, behavior: Vec::new() };
        (failure(started, outcome), Vec::new())
    })
}

fn failure(started: Instant, outcome: Outcome) -> Report {
    Report { matched: 0, most: 0, generated: 0, elapsed: started.elapsed(), outcome, goal: None }
}

fn run(
    program: &Program,
    trace: &Trace,
    options: &Options,
    started: Instant,
    backend: Backend,
    goals: Vec<u32>,
) -> (Report, Vec<GoalHit>) {
    let error = |message: String, at: Option<usize>| {
        failure(started, Outcome::Error { message, span: None, at, behavior: Vec::new() })
    };
    if trace.events.is_empty() {
        return (error("the trace has no events".into(), None), Vec::new());
    }
    // `validate` runs this on a big stack already.
    let (model, progress) = &mut match Session::open_here(program, options, backend) {
        Ok(opened) => opened,
        Err(outcome) => return (failure(started, outcome), Vec::new()),
    };
    model.goals = goals;
    // One heap and one pair of machines for the whole trace, where a session's `push` makes
    // them for each event.
    let mut machines = Machines::new(model);
    // Every event is read before any is matched: an event the check can't read is reported
    // whatever comes before it.
    for (i, event) in trace.events.iter().enumerate() {
        if let Err(message) = progress.read(model, &mut machines.heap, event) {
            return (error(message, Some(i)), Vec::new());
        }
    }
    for _ in 0..trace.events.len() {
        if let Err(outcome) = progress.advance(model, &mut machines) {
            let hits = progress.hits(model);
            return (progress.report(started, outcome), hits);
        }
    }
    if let Err(outcome) = progress.close(model, &mut machines) {
        let hits = progress.hits(model);
        return (progress.report(started, outcome), hits);
    }
    let goal = match progress.goal(model, &mut machines) {
        Ok(goal) => goal,
        Err(outcome) => return (progress.report(started, outcome), Vec::new()),
    };
    let outcome = Outcome::Matches { behavior: progress.behavior(model) };
    progress.finish(model, &mut machines);
    let hits = progress.hits(model);
    (Report { goal: goal.map(Box::new), ..progress.report(started, outcome) }, hits)
}

/// A trace checked as it grows (RFD0011). A system pushes each event as it happens, its first
/// the initial state, and the session says whether a behavior of the model still matches the
/// events so far. An event it refuses leaves it as it was, so the system can refuse the step
/// too. [`validate`] checks a whole trace on one.
///
/// Its calls run on a big stack, as [`validate`] runs on a thread with one: matching an event
/// recurses once per level of the spec (P1-AA, P1-AB). A session holds none between its
/// calls: one is kept for the next call of any session, and a call while another runs maps
/// one of its own (P3). A call that finds no stack and can't map one is an error, which
/// leaves the session as it was. In wasm the calls run on the caller's stack. A panic, a bug
/// in the engine, is resumed on the caller, where [`validate`] reports it as an error, and
/// leaves the session of no use.
pub struct Session {
    model: Model,
    progress: Progress,
}

/// What a session checks events against: the model, compiled.
struct Model {
    /// The program, its properties lowered.
    program: Program,
    store: Store,
    compiled: Compiled,
    /// Whether each action names a step, by index.
    steps: Vec<bool>,
    /// Whether the system logs each action, by index: a hidden one it doesn't.
    hidden: Vec<bool>,
    any_hidden: bool,
    /// The model's `log` action, by index: an event naming it is a line of the system's log.
    log: Option<u32>,
    max_states: usize,
    /// Each action's goal, by index, or [`NO_GOAL`]: empty when the check records none.
    goals: Vec<u32>,
    /// [`Options::goal`], compiled.
    goal: Option<Predicate>,
}

/// How far a session has got.
struct Progress {
    /// The line of the trace each event read starts at, and the line it reads as. The first
    /// `matched` are matched.
    events: Vec<u32>,
    lines: Vec<Line>,
    matched: usize,
    nodes: Nodes,
    /// The states the run could be in after the events matched.
    states: Vec<u32>,
    generated: u64,
    most: usize,
    hits: Hits,
}

/// Where goal actions held: by goal, the line whose states they are, and the arguments' words.
#[derive(Default)]
struct Hits {
    found: rustc_hash::FxHashMap<(u32, u32, Box<[Word]>), Found>,
    /// The states the run could be in after each line, hidden steps included.
    of: Vec<usize>,
}

struct Found {
    /// The states it holds in.
    states: usize,
    /// The last state counted, and the goal's site: a state its arguments decode in.
    last: u32,
    site: u32,
}

/// What events are matched with: a heap on the model's store, and machines for the steps and
/// for the checks on the states they reach.
struct Machines<'m> {
    heap: Heap<'m>,
    vm: Vm<'m, 'm>,
    checks: Vm<'m, 'm>,
}

impl<'m> Machines<'m> {
    fn new(model: &'m Model) -> Machines<'m> {
        let (code, vars) = (&model.compiled.code, model.compiled.vars);
        Machines {
            heap: Heap::new(model.store.writer(0)),
            vm: Vm::new(code, vars),
            checks: Vm::new(code, vars),
        }
    }
}

impl Model {
    /// The check of `lines`, read from the events starting at `events`, from the states in
    /// `nodes`.
    #[allow(clippy::too_many_arguments)]
    fn check<'a, 's: 'a>(
        &'s self,
        events: &'a [u32],
        lines: &'a [Line],
        nodes: &'a mut Nodes,
        hits: &'a mut Hits,
        generated: u64,
        most: usize,
    ) -> Check<'a, 's> {
        let m = Matcher {
            program: &self.program,
            compiled: &self.compiled,
            store: &self.store,
            events,
            lines,
            hidden: &self.hidden,
            any_hidden: self.any_hidden,
            steps: &self.steps,
            max_states: self.max_states,
            goals: &self.goals,
        };
        Check { m, nodes, hits, generated, most }
    }
}

impl Session {
    /// A session for `program`'s model, with no events yet, or why there can't be one: the
    /// model doesn't compile, its `hidden` lists an action that names no step, or an
    /// assumption doesn't hold.
    pub fn open(program: &Program, options: &Options) -> Result<Session, Outcome> {
        Session::open_on(program, options, Backend::default())
    }

    /// [`Session::open`], with the code run by `backend`.
    pub fn open_on(
        program: &Program,
        options: &Options,
        backend: Backend,
    ) -> Result<Session, Outcome> {
        let opened = threads::on_session_stack(|| Session::open_here(program, options, backend));
        let (model, progress) = opened.unwrap_or_else(|no| Err(no_stack(no, None)))?;
        Ok(Session { model, progress })
    }

    /// [`Session::open_on`]'s model and progress, on the caller's stack.
    fn open_here(
        program: &Program,
        options: &Options,
        backend: Backend,
    ) -> Result<(Model, Progress), Outcome> {
        let error = |message: String, span: Option<Span>| Outcome::Error {
            message,
            span,
            at: None,
            behavior: Vec::new(),
        };
        if program
            .probability_model()
            .map_err(|message| error(message, Some(program.model.span)))?
        {
            return Err(error(
                "trace checking does not support random models; run `spock check` instead".into(),
                Some(program.model.span),
            ));
        }
        // A system that keeps many sessions may have no memory left for a new one's store:
        // that is an error, as no stack is.
        let store = Store::try_new(FIRST_LOG2, 1).map_err(|no| error(no.to_string(), None))?;
        let lowered = properties::lower(program).map_err(|err| error(err.message, err.span))?;
        if !lowered.branch.formulas.is_empty() {
            return Err(error(
                "trace checking does not check branching properties; run `spock check` instead"
                    .into(),
                Some(program.model.span),
            ));
        }
        if lowered.past.plan.is_some() {
            return Err(error(
                "trace checking does not check past properties; run `spock check` instead".into(),
                Some(program.model.span),
            ));
        }
        let (program, mut initial) = (lowered.program.into_owned(), lowered.initial);
        let goal = match &options.goal {
            Some(name) => Some(goal_fn(&program, name).map_err(|message| error(message, None))?),
            None => None,
        };
        // The goal is compiled as one more check of initial states, the last, and taken out.
        initial.extend(goal);
        let mut heap = Heap::new(store.writer(0));
        let mut compiled = match compile(&program, &initial, &[], &mut heap, backend) {
            Ok(compiled) => compiled,
            Err(err) => return Err(error(err.message, err.span)),
        };
        let goal = goal.and_then(|_| compiled.initial.pop());
        // The actions that name a step: the innermost ones `next` reaches through calls on
        // `self` in tail position. An event, or `hidden`, naming another would match no step.
        let mut steps = vec![false; program.actions.len()];
        for site in &compiled.code.sites {
            steps[site.action as usize] = true;
        }
        let mut hidden = vec![false; program.actions.len()];
        for action in &program.model.hidden {
            if !steps[action.index()] {
                let name = &program.actions[action.index()].name;
                let message = format!("hidden lists {name}, which {NAMES_NO_STEP}");
                return Err(error(message, Some(program.model.span)));
            }
            hidden[action.index()] = true;
        }
        let mut vm = Vm::new(&compiled.code, compiled.vars);
        for assumption in &compiled.assumptions {
            // An assumption reads no state, so it runs in none.
            match vm.holds(&mut heap, &assumption.entry, &[], None) {
                Ok(true) => {}
                Ok(false) => {
                    let message = format!("the assumption {} doesn't hold", assumption.name);
                    return Err(error(message, None));
                }
                Err(err) => {
                    let message = format!("evaluating {}: {}", assumption.name, err.message);
                    return Err(error(message, err.span));
                }
            }
        }
        drop((vm, heap));
        let nodes =
            Nodes { vars: compiled.vars, slots: Vec::new(), args: Vec::new(), nodes: Vec::new() };
        let any_hidden = hidden.contains(&true);
        let max_states = options.max_states;
        let progress = Progress {
            events: Vec::new(),
            lines: Vec::new(),
            matched: 0,
            nodes,
            states: Vec::new(),
            generated: 0,
            most: 0,
            hits: Hits::default(),
        };
        let log = program.model.log.map(|id| id.0);
        let goals = Vec::new();
        let model = Model {
            program,
            store,
            compiled,
            steps,
            hidden,
            any_hidden,
            log,
            max_states,
            goals,
            goal,
        };
        Ok((model, progress))
    }

    /// Takes `event`, the trace's next, if some behavior of the model matches the events so
    /// far and it: then the number of states the run could be in after it. Otherwise the
    /// report of why not, its `at` the event's index, and the session is as it was before.
    // A refused event's report is as big as a whole trace's, which has room for a goal: a
    // few bytes past clippy's bound, on a path taken once per refusal.
    #[allow(clippy::result_large_err)]
    pub fn push(&mut self, event: &Event) -> Result<usize, Report> {
        let Session { model, progress } = self;
        let started = Instant::now();
        let pushed =
            threads::on_session_stack(|| progress.push(model, &mut Machines::new(model), event));
        pushed.unwrap_or_else(|no| {
            let outcome = no_stack(no, Some(progress.events.len()));
            Err(progress.report(started, outcome))
        })
    }

    /// Whether [`Options::goal`] holds in the states the run could be in after the events so
    /// far: None without a goal. It changes nothing. An error where the goal fails to evaluate,
    /// or there was no stack to evaluate it on.
    pub fn goal(&mut self) -> Result<Option<Goal>, Outcome> {
        let Session { model, progress } = self;
        let evaluated =
            threads::on_session_stack(|| progress.goal(model, &mut Machines::new(model)));
        evaluated.unwrap_or_else(|no| Err(no_stack(no, None)))
    }

    /// Whether `event` could be the trace's next in each state the run could be in: from how
    /// many a step, after any hidden steps, matches it. An event that names only an action
    /// and its arguments asks whether that input is enabled, as a driver's strict refusal
    /// does (RFD0016). It changes nothing. Before the first event, the run is in no state.
    /// An error, its `at` the event's index, where the event can't be read, the step from a
    /// state stops the check (an invariant or a property fails, the spec fails), or there
    /// was no stack.
    pub fn enabled(&mut self, event: &Event) -> Result<Enabled, Outcome> {
        let Session { model, progress } = self;
        let at = progress.events.len();
        let enabled =
            threads::on_session_stack(|| progress.enabled(model, &mut Machines::new(model), event));
        enabled.unwrap_or_else(|no| Err(no_stack(no, Some(at))))
    }

    /// How many events a behavior matches: every one pushed.
    pub fn matched(&self) -> usize {
        self.progress.matched
    }

    /// A behavior that matches the events so far, from its initial state to the state after
    /// the last, hidden steps included. Empty before the first event. An error only where
    /// there was no stack to find it on.
    pub fn behavior(&mut self) -> Result<Vec<Matched>, Outcome> {
        let Session { model, progress } = self;
        threads::on_session_stack(|| progress.behavior(model)).map_err(|no| no_stack(no, None))
    }
}

/// The error of a session's call that found no stack to run on, at the event `at` for a push.
fn no_stack(no: NoStack, at: Option<usize>) -> Outcome {
    Outcome::Error { message: no.to_string(), span: None, at, behavior: Vec::new() }
}

impl Progress {
    /// [`Session::push`].
    #[allow(clippy::result_large_err)]
    fn push<'m>(
        &mut self,
        model: &'m Model,
        machines: &mut Machines<'m>,
        event: &Event,
    ) -> Result<usize, Report> {
        let before = (self.events.len(), self.nodes.len(), self.generated, self.most);
        let at = before.0;
        if let Err(message) = self.read(model, &mut machines.heap, event) {
            let outcome =
                Outcome::Error { message, span: None, at: Some(at), behavior: Vec::new() };
            return Err(self.report(Instant::now(), outcome));
        }
        match self.advance(model, machines) {
            Ok(()) => Ok(self.states.len()),
            Err(outcome) => {
                let report = self.report(Instant::now(), outcome);
                let (events, nodes, generated, most) = before;
                self.events.truncate(events);
                self.lines.truncate(events);
                self.nodes.truncate(nodes);
                (self.generated, self.most) = (generated, most);
                Err(report)
            }
        }
    }

    /// Reads `event`, the next of the trace, interning the values it saw, or says why it
    /// can't.
    fn read(&mut self, model: &Model, heap: &mut Heap<'_>, event: &Event) -> Result<(), String> {
        let first = self.events.is_empty();
        self.read_as(model, heap, event, first)
    }

    /// [`Progress::read`], of an event that is a log's first when `first`.
    fn read_as(
        &mut self,
        model: &Model,
        heap: &mut Heap<'_>,
        event: &Event,
        first: bool,
    ) -> Result<(), String> {
        // The values the events saw are interned, and may be many.
        grow(&model.store);
        let (program, compiled, steps) = (&model.program, &model.compiled, &model.steps[..]);
        let mut reader = Reader { program, compiled, heap, steps, log: model.log };
        let line = reader
            .line(event, first)
            .map_err(|message| format!("line {}: {message}", event.line))?;
        self.lines.push(line);
        self.events.push(event.line);
        Ok(())
    }

    /// Matches the first event read and not matched yet: the states the run could be in
    /// after it, or why no behavior matches it.
    fn advance<'m>(
        &mut self,
        model: &'m Model,
        machines: &mut Machines<'m>,
    ) -> Result<(), Outcome> {
        let i = self.matched;
        let Machines { heap, vm, checks } = machines;
        let states = std::mem::take(&mut self.states);
        let (events, lines) = (&self.events[..], &self.lines[..]);
        let mut check =
            model.check(events, lines, &mut self.nodes, &mut self.hits, self.generated, self.most);
        let stepped = if i == 0 {
            match check.initial(heap, vm, checks) {
                Ok(states) if states.is_empty() => Err(check.diverges_initially(heap, vm)),
                Ok(states) => Ok(states),
                Err(stop) => Err(check.stopped(0, stop)),
            }
        } else {
            match check.step(heap, vm, checks, i, &states) {
                Ok(Stepped::Matched(after)) => Ok(after),
                Ok(Stepped::Missed(before)) => Err(check.diverges(heap, vm, i, &before)),
                Err(stop) => Err(check.stopped(i, stop)),
            }
        };
        (self.generated, self.most) = (check.generated, check.most);
        match stepped {
            Ok(after) => {
                self.states = after;
                self.matched = i + 1;
                Ok(())
            }
            Err(outcome) => {
                self.states = states;
                Err(outcome)
            }
        }
    }

    /// [`Session::enabled`].
    fn enabled<'m>(
        &mut self,
        model: &'m Model,
        machines: &mut Machines<'m>,
        event: &Event,
    ) -> Result<Enabled, Outcome> {
        let i = self.matched;
        if i == 0 {
            return Ok(Enabled { holds: Holds::None, enabled: 0, candidates: 0, closed: None });
        }
        let before = (self.events.len(), self.nodes.len(), self.generated, self.most);
        if let Err(message) = self.read(model, &mut machines.heap, event) {
            self.events.truncate(before.0);
            self.lines.truncate(before.0);
            return Err(Outcome::Error { message, span: None, at: Some(i), behavior: Vec::new() });
        }
        let Machines { heap, vm, checks } = machines;
        let (events, lines) = (&self.events[..], &self.lines[..]);
        let (nodes, hits) = (&mut self.nodes, &mut self.hits);
        let mut check = model.check(events, lines, nodes, hits, self.generated, self.most);
        // The input may come after hidden steps the run took since the last event, so it is
        // also judged in the states those reach, as a refusal is judged after internal steps
        // [Tretmans]. In each a state counts only if the event's own step is enabled there: one
        // where a further hidden step must come first is one where refusing is right. The
        // closure starts with the states right after the last event, counted on their own too.
        let mut enabled = Vec::new();
        let mut stopped = None;
        let closure = match check.hidden_closure(heap, vm, &self.states) {
            Ok(closure) => closure,
            Err(stop) => {
                stopped = Some(check.stopped(i - 1, stop));
                Vec::new()
            }
        };
        for &from in &closure {
            match check.step(heap, vm, checks, i, &[from]) {
                Ok(Stepped::Matched(after)) => {
                    enabled.push(after.iter().any(|&a| check.nodes.parent(a) == from));
                }
                Ok(Stepped::Missed(_)) => enabled.push(false),
                Err(stop) => {
                    stopped = Some(check.stopped(i, stop));
                    break;
                }
            }
        }
        // Leave the session as it was.
        let (events, nodes, generated, most) = before;
        self.events.truncate(events);
        self.lines.truncate(events);
        self.nodes.truncate(nodes);
        (self.generated, self.most) = (generated, most);
        if let Some(outcome) = stopped {
            return Err(outcome);
        }
        let candidates = self.states.len();
        let direct = enabled[..candidates].iter().filter(|&&e| e).count();
        let closed = model
            .any_hidden
            .then(|| Closed::of(enabled.iter().filter(|&&e| e).count(), closure.len()));
        Ok(Enabled { holds: Holds::of(direct, candidates), enabled: direct, candidates, closed })
    }

    /// [`Session::goal`].
    ///
    /// The run reached the goal if it held right after the last event, whatever hidden steps
    /// came since, so `holds` and its counts are over the states the run could be in then.
    /// `closed` counts over those closed under hidden steps too: where the goal holds in none
    /// right after the event but in some of the closure, a hidden step since may have reached it.
    fn goal<'m>(
        &mut self,
        model: &'m Model,
        machines: &mut Machines<'m>,
    ) -> Result<Option<Goal>, Outcome> {
        let Some(goal) = &model.goal else { return Ok(None) };
        let holding = self.goal_holding(model, machines, &self.states.clone())?;
        let candidates = self.states.len();
        let at = |closed| Goal {
            name: goal.name.clone(),
            holds: Holds::of(holding, candidates),
            holding,
            candidates,
            closed,
        };
        if !model.any_hidden {
            return Ok(Some(at(None)));
        }
        let before = (self.nodes.len(), self.generated, self.most);
        let Machines { heap, vm, .. } = machines;
        let (events, lines) = (&self.events[..], &self.lines[..]);
        let (nodes, hits) = (&mut self.nodes, &mut self.hits);
        let mut check = model.check(events, lines, nodes, hits, self.generated, self.most);
        let closure = check.hidden_closure(heap, vm, &self.states);
        let last = self.matched.saturating_sub(1);
        let closure = closure.map_err(|stop| check.stopped(last, stop));
        let counted = closure.and_then(|closure| {
            let holding = self.goal_holding(model, machines, &closure)?;
            Ok(Closed::of(holding, closure.len()))
        });
        // Leave the session as it was.
        let (nodes, generated, most) = before;
        self.nodes.truncate(nodes);
        (self.generated, self.most) = (generated, most);
        Ok(Some(at(Some(counted?))))
    }

    /// In how many of `states` the goal holds.
    fn goal_holding<'m>(
        &self,
        model: &'m Model,
        machines: &mut Machines<'m>,
        states: &[u32],
    ) -> Result<usize, Outcome> {
        let Some(goal) = &model.goal else { return Ok(0) };
        let Machines { heap, checks, .. } = machines;
        grow(&model.store);
        let mut holding = 0;
        for &id in states {
            // The goal is the negation of the function.
            match checks.holds(heap, &goal.entry, self.nodes.slots(id), None) {
                Ok(true) => {}
                Ok(false) => holding += 1,
                Err(err) => {
                    let message = format!("evaluating the goal {}: {}", goal.name, err.message);
                    let at = self.matched.checked_sub(1);
                    return Err(Outcome::Error {
                        message,
                        span: err.span,
                        at,
                        behavior: Vec::new(),
                    });
                }
            }
        }
        Ok(holding)
    }

    /// Checks the states hidden steps reach from those the run could be in after the last
    /// event: a behavior may go on past the last line, and every state a matching behavior
    /// can reach is checked (RFD0008).
    fn close<'m>(&mut self, model: &'m Model, machines: &mut Machines<'m>) -> Result<(), Outcome> {
        let Machines { heap, vm, checks } = machines;
        let last = self.matched.saturating_sub(1);
        let (events, lines) = (&self.events[..], &self.lines[..]);
        let (nodes, hits) = (&mut self.nodes, &mut self.hits);
        let mut check = model.check(events, lines, nodes, hits, self.generated, self.most);
        let closed = check.close(heap, vm, checks, last, &self.states);
        (self.generated, self.most) = (check.generated, check.most);
        closed
    }

    /// [`Session::behavior`].
    fn behavior(&mut self, model: &Model) -> Vec<Matched> {
        let Some(&last) = self.states.first() else { return Vec::new() };
        let (events, lines) = (&self.events[..], &self.lines[..]);
        let (nodes, hits) = (&mut self.nodes, &mut self.hits);
        model.check(events, lines, nodes, hits, self.generated, self.most).behavior(last)
    }

    /// Runs `next` once more from the states the run could be in after the last event, for
    /// the goals that hold there: as a step to a line naming no action, which none matches.
    fn finish<'m>(&mut self, model: &'m Model, machines: &mut Machines<'m>) {
        if model.goals.is_empty() {
            return;
        }
        let i = self.matched;
        self.lines.push(Line {
            action: Some((u32::MAX, Vec::new())),
            mapped: None,
            state: StatePat::default(),
        });
        self.events.push(0);
        let Machines { heap, vm, checks } = machines;
        let (events, lines) = (&self.events[..], &self.lines[..]);
        let (nodes, hits) = (&mut self.nodes, &mut self.hits);
        let mut check = model.check(events, lines, nodes, hits, self.generated, self.most);
        // A stop here (too many states, an error in the spec) leaves the last line's goals
        // unrecorded; the verdict is already the trace's.
        let _ = check.step(heap, vm, checks, i, &self.states);
        self.lines.pop();
        self.events.pop();
    }

    /// The goals recorded, decoded, by goal, line and arguments.
    fn hits(&mut self, model: &Model) -> Vec<GoalHit> {
        let (events, lines) = (&self.events[..], &self.lines[..]);
        let found = std::mem::take(&mut self.hits.found);
        let of = std::mem::take(&mut self.hits.of);
        let (nodes, hits) = (&mut self.nodes, &mut self.hits);
        let check = model.check(events, lines, nodes, hits, self.generated, self.most);
        let mut out: Vec<GoalHit> = found
            .into_iter()
            .map(|((goal, after, words), f)| {
                let slots = check.nodes.slots(f.last);
                GoalHit {
                    goal,
                    after: after as usize,
                    args: check.m.args(f.site, &words, slots, slots),
                    states: f.states,
                    of: of.get(after as usize).copied().unwrap_or(0),
                }
            })
            .collect();
        out.sort_by_cached_key(|h| (h.goal, h.after, format!("{:?}", h.args)));
        out
    }

    fn report(&self, started: Instant, outcome: Outcome) -> Report {
        Report {
            matched: self.matched,
            most: self.most,
            generated: self.generated,
            elapsed: started.elapsed(),
            outcome,
            goal: None,
        }
    }
}

/// The `fn(self: State) -> Bool` of `program` that `name` names, `State::f` or `f`, for
/// [`Options::goal`], or why there is none.
fn goal_fn(program: &Program, name: &str) -> Result<FnId, String> {
    let state = program.tys.iter().position(|t| *t == Type::Def(program.state));
    let boolean = program.tys.iter().position(|t| *t == Type::Bool);
    let suffix = format!("::{name}");
    let named: Vec<usize> = (0..program.fns.len())
        .filter(|&i| program.fns[i].name == name || program.fns[i].name.ends_with(&suffix))
        .collect();
    let [i] = named[..] else {
        return Err(if named.is_empty() {
            format!("the goal {name} names no function")
        } else {
            format!("the goal {name} names more than one function: give it as State::{name}")
        });
    };
    let f = &program.fns[i];
    let shaped =
        f.params == 1 && Some(f.locals[0].ty.index()) == state && Some(f.ret.index()) == boolean;
    if !shaped {
        return Err(format!("the goal {} must be fn(self: State) -> Bool", f.name));
    }
    Ok(FnId(i as u32))
}

/// What an event saw of a value, with the values it saw interned, to compare words with.
#[derive(Clone, Debug)]
enum Pat {
    Any,
    Is(Word),
    /// The parts of a struct or a tuple.
    Fields(Vec<Pat>),
    /// Keys the map has, with what their values match.
    Keys(Vec<(Word, Pat)>),
    /// Positions the sequence has, with what their elements match.
    Items(Vec<(u32, Pat)>),
}

/// What an event saw of a map field with a slot per key, by slot.
#[derive(Clone, Debug)]
enum SlotPat {
    /// The whole map: every slot, `Word::ABSENT` where the map lacks the key.
    Whole(Vec<Word>),
    /// Some keys, by the key's slot among the field's.
    Keys(Vec<(u32, Pat)>),
    /// A key outside the key type, which no state within its types has.
    Never,
}

/// What an event saw of a field of the state.
struct FieldPat {
    field: usize,
    /// What the field's value matches as one word: in the field's slot, or held whole by a
    /// state outside its types.
    value: Pat,
    /// For a map field with a slot per key: what its slots match.
    slots: Option<SlotPat>,
}

/// What an event saw of a state: the fields it saw something of.
#[derive(Default)]
struct StatePat {
    fields: Vec<FieldPat>,
}

/// What an event saw of an argument: what its value matches, and for an argument of the
/// state's type, what the state's slots match, for the current or the next state.
struct ArgPat {
    value: Pat,
    state: Option<StatePat>,
}

/// An event, ready to match.
struct Line {
    /// The action the event names, by index, and what it saw of the arguments after `self`.
    action: Option<(u32, Vec<ArgPat>)>,
    /// For a line of the system's own log: the line, interned, for the model's `log` action.
    mapped: Option<Word>,
    state: StatePat,
}

/// Reads events into lines, interning the values they saw.
struct Reader<'a, 'h, 's> {
    program: &'a Program,
    compiled: &'a Compiled,
    heap: &'h mut Heap<'s>,
    /// Whether each action names a step, by index.
    steps: &'a [bool],
    /// The model's `log` action, by index.
    log: Option<u32>,
}

impl Reader<'_, '_, '_> {
    fn line(&mut self, event: &Event, first: bool) -> Result<Line, String> {
        let state = self.state(&event.state)?;
        // The first event's action is the model's `init`, if it names one: every initial
        // state is a step of it.
        if let Some((id, args)) = &event.action
            && Some(id.0) == self.log
        {
            if first {
                return Err("a line of the system's log is a step, not the initial state".into());
            }
            let program = self.program;
            let ty = params(&program.actions[id.index()])[0].ty;
            let [Seen::Is(value)] = &args[..] else {
                return Err("a line of the system's log is one whole value".into());
            };
            let word = self.word(value, ty)?;
            return Ok(Line { action: None, mapped: Some(word), state });
        }
        let action = match &event.action {
            Some((id, args)) if !first => {
                let program = self.program;
                let action = program.actions.get(id.index()).ok_or("an action the spec lacks")?;
                if !self.steps[id.index()] {
                    return Err(format!("{} {NAMES_NO_STEP}", action.name));
                }
                let params = params(action);
                if params.len() != args.len() {
                    let (want, got) = (params.len(), args.len());
                    return Err(format!("{} takes {want} arguments, not {got}", action.name));
                }
                let args = args.iter().zip(params).map(|(seen, param)| self.arg(seen, param.ty));
                Some((id.0, args.collect::<Result<_, _>>()?))
            }
            _ => None,
        };
        Ok(Line { action, mapped: None, state })
    }

    fn arg(&mut self, seen: &Seen, ty: Ty) -> Result<ArgPat, String> {
        let value = self.pat(seen, ty)?;
        let state = match self.program.ty(ty) {
            Type::Def(id) if *id == self.program.state => Some(self.state(seen)?),
            _ => None,
        };
        Ok(ArgPat { value, state })
    }

    fn state(&mut self, seen: &Seen) -> Result<StatePat, String> {
        let (program, compiled) = (self.program, self.compiled);
        let fields = program.state_fields();
        let whole: Vec<Seen>;
        let parts = match seen {
            Seen::Unknown => return Ok(StatePat::default()),
            Seen::Fields(parts) => parts,
            Seen::Is(Value::Struct(_, values)) => {
                whole = values.iter().cloned().map(Seen::Is).collect();
                &whole
            }
            Seen::Is(_) | Seen::Keys(_) | Seen::Items(_) => {
                return Err("a state is a struct".into());
            }
        };
        if parts.len() != fields.len() {
            let (want, got) = (fields.len(), parts.len());
            return Err(format!("a state has {want} fields, not {got}"));
        }
        let mut state = StatePat::default();
        for (i, (part, field)) in parts.iter().zip(fields).enumerate() {
            let value = self.pat(part, field.ty)?;
            if matches!(value, Pat::Any) {
                continue;
            }
            let layout = &compiled.code.layout;
            let store = self.heap.store;
            let slots =
                layout.fields[i].keys.map(|d| slot_pat(&layout.domains[d as usize], store, &value));
            state.fields.push(FieldPat { field: i, value, slots });
        }
        Ok(state)
    }

    fn pat(&mut self, seen: &Seen, ty: Ty) -> Result<Pat, String> {
        let program = self.program;
        let pat = match seen {
            Seen::Unknown => Pat::Any,
            Seen::Is(value) => Pat::Is(self.word(value, ty)?),
            Seen::Fields(parts) => {
                let tys = parts_of(program, ty)
                    .ok_or_else(|| format!("a {} has no fields", program.show(ty)))?;
                if tys.len() != parts.len() {
                    let (want, got) = (tys.len(), parts.len());
                    return Err(format!("a {} has {want} parts, not {got}", program.show(ty)));
                }
                let parts = parts.iter().zip(tys).map(|(part, ty)| self.pat(part, ty));
                Pat::Fields(parts.collect::<Result<_, _>>()?)
            }
            Seen::Keys(keys) => {
                let &Type::Map(k, v) = program.ty(ty) else {
                    return Err(format!("a {} has no keys", program.show(ty)));
                };
                let mut out = Vec::with_capacity(keys.len());
                for (key, seen) in keys {
                    out.push((self.word(key, k)?, self.pat(seen, v)?));
                }
                Pat::Keys(out)
            }
            Seen::Items(items) => {
                let &Type::Seq(t) = program.ty(ty) else {
                    return Err(format!("a {} has no positions", program.show(ty)));
                };
                let mut out = Vec::with_capacity(items.len());
                for (i, seen) in items {
                    out.push((*i, self.pat(seen, t)?));
                }
                Pat::Items(out)
            }
        };
        Ok(match pat {
            Pat::Fields(parts) if parts.iter().all(|p| matches!(p, Pat::Any)) => Pat::Any,
            Pat::Keys(keys) if keys.is_empty() => Pat::Any,
            Pat::Items(items) if items.is_empty() => Pat::Any,
            pat => pat,
        })
    }
}

impl Reader<'_, '_, '_> {
    /// The word of `value`, which an event says is a value of type `ty`, if it is one.
    ///
    /// The engine reads a word by the type of the place it is in: it takes a field's word for
    /// an integer, a set or a variant because the field's type says so, and looks it up in
    /// the store accordingly. The front end only makes values of the type it reads them at,
    /// but an event is a public type that anyone can build, so the kind is checked here: a
    /// Bool where the state has a set would be read as whatever entry of the store its bits
    /// name (the audit's P1-AG).
    fn word(&mut self, value: &Value, ty: Ty) -> Result<Word, String> {
        if !fits(self.program, value, ty) {
            let (ty, found) = (self.program.show(ty), kind(value));
            return Err(format!("expected a value of {ty}, found {found}"));
        }
        encode(self.heap, value)
    }
}

/// Whether `value` is a value of type `ty` as the engine holds one: of the type's kind, and
/// its parts of theirs, all the way down, with every atom and constructor one the type has.
///
/// Not whether an integer is within its range, or a map's key within its key type: a state
/// with one that isn't is outside its types, which is the model's to say, and its word is
/// still an integer's.
fn fits(program: &Program, value: &Value, ty: Ty) -> bool {
    let all = |values: &[Value], fields: &[spock_ir::Field]| {
        values.len() == fields.len()
            && values.iter().zip(fields).all(|(v, f)| fits(program, v, f.ty))
    };
    match (value, program.ty(ty)) {
        (Value::Bool(_), Type::Bool) => true,
        (Value::Int(_), Type::Int | Type::Range { .. }) => true,
        (Value::BitVec(v), Type::BitVec(ty)) => v.ty() == *ty,
        (Value::Atom(of, i), Type::Def(id)) => {
            of == id
                && match &program.def(*id).kind {
                    TypeDefKind::Atoms(atoms) => (*i as usize) < atoms.len(),
                    TypeDefKind::Abstract => true,
                    TypeDefKind::Struct(_) | TypeDefKind::Variant(_) => false,
                }
        }
        (Value::Struct(of, values), Type::Def(id)) => {
            of == id
                && matches!(&program.def(*id).kind, TypeDefKind::Struct(fields) if all(values, fields))
        }
        (Value::Ctor(of, c, values), Type::Def(id)) => {
            of == id
                && matches!(
                    &program.def(*id).kind,
                    TypeDefKind::Variant(ctors)
                        if ctors.get(*c as usize).is_some_and(|ctor| all(values, &ctor.fields))
                )
        }
        (Value::Tuple(values), Type::Tuple(tys)) => {
            values.len() == tys.len() && values.iter().zip(tys).all(|(v, t)| fits(program, v, *t))
        }
        (Value::Set(items), Type::Set(t)) | (Value::Seq(items), Type::Seq(t)) => {
            items.iter().all(|v| fits(program, v, *t))
        }
        (Value::Map(pairs), Type::Map(k, v)) => {
            pairs.iter().all(|(key, value)| fits(program, key, *k) && fits(program, value, *v))
        }
        _ => false,
    }
}

/// What kind of value `value` is, for an error: itself if it is a Bool or an integer. A
/// value that fits no type can't be shown as one.
fn kind(value: &Value) -> String {
    match value {
        Value::Bool(b) => b.to_string(),
        Value::Int(n) => n.to_string(),
        Value::BitVec(v) => v.to_string(),
        Value::Atom(..) => "an atom".into(),
        Value::Struct(..) => "a struct".into(),
        Value::Ctor(..) => "a constructor".into(),
        Value::Tuple(_) => "a tuple".into(),
        Value::Set(_) => "a set".into(),
        Value::Seq(_) => "a sequence".into(),
        Value::Map(_) => "a map".into(),
    }
}

/// What the slots of a map field match, for a field whose value matches `value`.
fn slot_pat(domain: &Domain, store: &Store, value: &Pat) -> SlotPat {
    match value {
        Pat::Is(map) => {
            let mut slots = vec![Word::ABSENT; domain.keys.len()];
            if domain.spread(store, *map, &mut slots) {
                SlotPat::Whole(slots)
            } else {
                SlotPat::Never
            }
        }
        Pat::Keys(keys) => {
            let slot =
                |(key, pat): &(Word, Pat)| Some((domain.index(store, *key)? as u32, pat.clone()));
            keys.iter().map(slot).collect::<Option<Vec<_>>>().map_or(SlotPat::Never, SlotPat::Keys)
        }
        Pat::Any | Pat::Fields(_) | Pat::Items(_) => {
            unreachable!("a trace sees all of a map or some of its keys")
        }
    }
}

/// The word of `value`, interned in `heap`'s store as the engine makes it.
fn encode(heap: &mut Heap, value: &Value) -> Result<Word, String> {
    fn all(heap: &mut Heap, values: &[Value]) -> Result<Vec<Word>, String> {
        values.iter().map(|v| encode(heap, v)).collect()
    }
    Ok(match value {
        Value::Bool(b) => Word::bool(*b),
        Value::Int(n) => heap.int(*n),
        Value::BitVec(v) => heap.bitvec(*v),
        Value::Atom(ty, i) => Word::atom(ty.0, *i),
        Value::Ctor(ty, i, fields) if fields.is_empty() => Word::ctor(ty.0, *i),
        Value::Ctor(ty, i, fields) => {
            let fields = all(heap, fields)?;
            heap.data(Word::ctor(ty.0, *i), &fields)
        }
        Value::Struct(_, fields) | Value::Tuple(fields) => {
            let fields = all(heap, fields)?;
            heap.tuple(&fields)
        }
        Value::Set(items) => {
            let mut items = all(heap, items)?;
            heap.set(&mut items)
        }
        Value::Seq(items) => {
            let items = all(heap, items)?;
            heap.seq(&items)
        }
        Value::Map(pairs) => {
            let mut words = Vec::with_capacity(pairs.len());
            for (k, v) in pairs {
                words.push((encode(heap, k)?, encode(heap, v)?));
            }
            heap.map(&mut words).map_err(|err| err.message)?
        }
    })
}

/// The types of the parts of a struct or a tuple of type `ty`.
fn parts_of(program: &Program, ty: Ty) -> Option<Vec<Ty>> {
    match program.ty(ty) {
        Type::Tuple(tys) => Some(tys.clone()),
        Type::Def(id) => match &program.def(*id).kind {
            TypeDefKind::Struct(fields) => Some(fields.iter().map(|f| f.ty).collect()),
            TypeDefKind::Atoms(_) | TypeDefKind::Abstract | TypeDefKind::Variant(_) => None,
        },
        _ => None,
    }
}

/// An action's parameters after `self`.
fn params(action: &Action) -> &[Local] {
    let skip = usize::from(action.locals.first().is_some_and(|l| l.name == "self"));
    &action.locals[skip..action.params as usize]
}

/// The value at `key` in the map `map`.
fn lookup(store: &Store, map: Word, key: Word) -> Option<Word> {
    let pairs = store.words(map).as_chunks::<2>().0;
    pairs.binary_search_by(|[k, _]| cmp(store, *k, key)).ok().map(|i| pairs[i][1])
}

/// The words of the arguments at `site`: a register's, or `Word::ABSENT` for the current or
/// the next state.
fn args_of(site: &Site, regs: &[Word], out: &mut Vec<Word>) {
    out.clear();
    out.extend(site.args.iter().map(|arg| match arg {
        Arg::Reg(reg) => regs[*reg as usize],
        Arg::Cur | Arg::Next => Word::ABSENT,
    }));
}

/// The step a state is from the one before: the site that took it, and its arguments' words.
type Named = Option<(u32, Vec<Word>)>;

/// The steps of a chained line (RFD0008 slice 2, phase B): those the `log` action set aside,
/// then `succ`, the state it emitted.
fn chain_of(m: &Matcher, succ: &[Word], emitted: &Emitted) -> Vec<Noted> {
    let mut args = Vec::new();
    args_of(m.site(emitted.site), emitted.regs, &mut args);
    let mut chain = emitted.notes.to_vec();
    chain.push(Noted { site: emitted.site, slots: Box::from(succ), args: args.into() });
    chain
}

/// The step each of `chain`'s states is from the one before, the first from `from`: by the
/// call that made it where that names a step of next, otherwise as next takes it, and None
/// for a stutter the call doesn't name. `Err(k)` if the `k`th (from 1) is no step of next.
fn hops<'s>(
    m: &Matcher<'_, 's>,
    heap: &mut Heap<'s>,
    vm: &mut Vm<'_, 's>,
    generated: &mut u64,
    next_of: &mut FxHashMap<Box<[Word]>, Vec<Succ>>,
    from: &[Word],
    chain: &[Noted],
) -> Result<std::result::Result<Vec<Named>, u32>, Error> {
    let mut before = from;
    let mut names = Vec::with_capacity(chain.len());
    for (k, step) in chain.iter().enumerate() {
        let by_call =
            m.steps[m.site(step.site).action as usize].then(|| (step.site, step.args.to_vec()));
        if step.slots[..] != *before {
            if !next_of.contains_key(before) {
                let mut succs = Vec::new();
                grow(m.store);
                vm.run(heap, &m.compiled.next, before, &mut |_, succ, emitted| {
                    // A goal's step is a stutter, never a hop.
                    let action = m.site(emitted.site).action as usize;
                    if m.goals.get(action).is_some_and(|&g| g != NO_GOAL) {
                        return Ok(true);
                    }
                    *generated += 1;
                    if emitted.overflow.is_none() {
                        let mut args = Vec::new();
                        args_of(m.site(emitted.site), emitted.regs, &mut args);
                        succs.push(Succ { site: emitted.site, args, slots: succ.to_vec() });
                    }
                    Ok(true)
                })?;
                next_of.insert(Box::from(before), succs);
            }
            let Some(succ) = next_of[before].iter().find(|s| s.slots[..] == step.slots[..]) else {
                return Ok(Err(k as u32 + 1));
            };
            names.push(by_call.or_else(|| Some((succ.site, succ.args.clone()))));
        } else {
            names.push(by_call);
        }
        before = &step.slots;
    }
    Ok(Ok(names))
}

/// Grows the store's table while it is more than half full, as the search does.
fn grow(store: &Store) {
    while store.len() * 2 > store.capacity() {
        let log2 = store.capacity().trailing_zeros() + 1;
        // SAFETY: the check runs on one thread, which isn't using the store.
        unsafe { store.grow(log2, 1) };
    }
}

/// The lines, and how to match states with them.
struct Matcher<'a, 's> {
    program: &'a Program,
    compiled: &'a Compiled,
    store: &'s Store,
    /// The line of the trace each event starts at.
    events: &'a [u32],
    lines: &'a [Line],
    /// Whether the system logs each action, by index: a hidden one it doesn't.
    hidden: &'a [bool],
    any_hidden: bool,
    /// Whether each action names a step of `next`, by index.
    steps: &'a [bool],
    max_states: usize,
    /// Each action's goal, by index, or [`NO_GOAL`]: empty when the check records none.
    goals: &'a [u32],
}

impl Matcher<'_, '_> {
    fn site(&self, site: u32) -> &Site {
        &self.compiled.code.sites[site as usize]
    }

    /// Whether the state in `slots` matches `pat`. `overflow` holds the whole maps of a state
    /// outside its types.
    fn state_matches(
        &self,
        slots: &[Word],
        overflow: Option<&[Option<Word>]>,
        pat: &StatePat,
    ) -> bool {
        let layout = &self.compiled.code.layout;
        pat.fields.iter().all(|f| {
            if let Some(map) = overflow.and_then(|o| o[f.field]) {
                return word_matches(self.store, map, &f.value);
            }
            let at = layout.fields[f.field].slot as usize;
            match &f.slots {
                None => word_matches(self.store, slots[at], &f.value),
                Some(SlotPat::Whole(want)) => slots[at..at + want.len()] == want[..],
                Some(SlotPat::Keys(keys)) => keys.iter().all(|(i, pat)| {
                    let w = slots[at + *i as usize];
                    w != Word::ABSENT && word_matches(self.store, w, pat)
                }),
                Some(SlotPat::Never) => false,
            }
        })
    }

    /// Whether the arguments at `site`, `args` as [`args_of`] gives them, match `pats`, for
    /// the step from `cur` to `next`.
    fn args_match(
        &self,
        site: &Site,
        args: &[Word],
        cur: &[Word],
        next: &[Word],
        overflow: Option<&[Option<Word>]>,
        pats: &[ArgPat],
    ) -> bool {
        let state = |pat: &ArgPat, slots: &[Word], overflow: Option<&[Option<Word>]>| {
            pat.state.as_ref().is_none_or(|s| self.state_matches(slots, overflow, s))
        };
        site.args.iter().zip(args).zip(pats).all(|((arg, w), pat)| match arg {
            Arg::Reg(_) => word_matches(self.store, *w, &pat.value),
            Arg::Cur => state(pat, cur, None),
            Arg::Next => state(pat, next, overflow),
        })
    }

    fn fields(&self, slots: &[Word]) -> Vec<Value> {
        decode_fields(self.program, &self.compiled.code.layout, self.store, slots)
    }

    /// The arguments at `site`, from their words, of the step from `cur` to `next`.
    fn args(&self, site: u32, words: &[Word], cur: &[Word], next: &[Word]) -> Vec<Value> {
        let site = self.site(site);
        let params = params(&self.program.actions[site.action as usize]);
        let args = site.args.iter().zip(words).zip(params);
        args.map(|((arg, w), param)| match arg {
            Arg::Reg(_) => decode(self.program, self.store, *w, param.ty),
            Arg::Cur => Value::Struct(self.program.state, self.fields(cur)),
            Arg::Next => Value::Struct(self.program.state, self.fields(next)),
        })
        .collect()
    }

    /// Where the state in `slots` differs from `pat`.
    fn differences(&self, heap: &mut Heap, slots: &[Word], pat: &StatePat) -> Vec<Difference> {
        let layout = &self.compiled.code.layout;
        let fields = self.program.state_fields();
        let (mut out, mut path) = (Vec::new(), Vec::new());
        for f in &pat.fields {
            let at = layout.fields[f.field];
            let word = match at.keys {
                Some(d) => layout.domains[d as usize].map(heap, layout.slots(f.field, slots)),
                None => slots[at.slot as usize],
            };
            path.push(Select::Field(f.field as u32));
            self.diff(word, &f.value, fields[f.field].ty, &mut path, &mut out);
            path.pop();
        }
        out
    }

    /// Where the value `w`, of type `ty`, at `path`, differs from `pat`.
    fn diff(&self, w: Word, pat: &Pat, ty: Ty, path: &mut Vec<Select>, out: &mut Vec<Difference>) {
        let (program, store) = (self.program, self.store);
        let value = |w: Word, ty: Ty| decode(program, store, w, ty);
        // What the spec's value lacks: the event saw all of it there, or parts.
        let missing = |path: &[Select], pat: &Pat, ty: Ty| {
            let seen = match pat {
                Pat::Is(w) => Some(value(*w, ty)),
                _ => None,
            };
            Difference { path: path.to_vec(), seen, spec: None }
        };
        match pat {
            Pat::Any => {}
            Pat::Is(v) if w == *v => {}
            Pat::Is(v) => {
                let (seen, spec) = (Some(value(*v, ty)), Some(value(w, ty)));
                out.push(Difference { path: path.clone(), seen, spec });
            }
            Pat::Fields(parts) => {
                let tys = parts_of(program, ty).expect("parts of a struct or a tuple");
                for (i, ((w, pat), ty)) in store.words(w).iter().zip(parts).zip(tys).enumerate() {
                    path.push(Select::Field(i as u32));
                    self.diff(*w, pat, ty, path, out);
                    path.pop();
                }
            }
            Pat::Keys(keys) => {
                let &Type::Map(k, v) = program.ty(ty) else { unreachable!("keys of a map") };
                for (key, pat) in keys {
                    path.push(Select::Key(value(*key, k)));
                    match lookup(store, w, *key) {
                        Some(w) => self.diff(w, pat, v, path, out),
                        None => out.push(missing(path, pat, v)),
                    }
                    path.pop();
                }
            }
            Pat::Items(items) => {
                let &Type::Seq(t) = program.ty(ty) else { unreachable!("items of a sequence") };
                let elements = store.words(w);
                for (i, pat) in items {
                    path.push(Select::Item(*i));
                    match elements.get(*i as usize) {
                        Some(w) => self.diff(*w, pat, t, path, out),
                        None => out.push(missing(path, pat, t)),
                    }
                    path.pop();
                }
            }
        }
    }
}

/// Whether the value `w` matches `pat`.
fn word_matches(store: &Store, w: Word, pat: &Pat) -> bool {
    match pat {
        Pat::Any => true,
        Pat::Is(v) => w == *v,
        Pat::Fields(parts) => {
            store.words(w).iter().zip(parts).all(|(w, pat)| word_matches(store, *w, pat))
        }
        Pat::Keys(keys) => keys
            .iter()
            .all(|(k, pat)| lookup(store, w, *k).is_some_and(|v| word_matches(store, v, pat))),
        Pat::Items(items) => {
            let elements = store.words(w);
            items.iter().all(|(i, pat)| {
                elements.get(*i as usize).is_some_and(|v| word_matches(store, *v, pat))
            })
        }
    }
}

/// How a state the run could be in was reached.
#[derive(Clone, Copy)]
enum Step {
    /// It is initial, and matches the first event.
    Init,
    /// By a step taken at `site`, matching the event.
    Event { event: u32, site: u32 },
    /// By a step of an action the system doesn't log.
    Hidden { site: u32 },
    /// By a stutter matching the event.
    Stutter { event: u32 },
    /// By the step `k` (from 1) of the `of` the event's line maps to, taken at `site`, or a
    /// stutter when None. The last one matches the event.
    Part { event: u32, k: u32, of: u32, site: Option<u32> },
}

struct Node {
    parent: u32,
    step: Step,
    /// Where its step's arguments start in [`Nodes::args`].
    args: u32,
}

/// Every state a behavior that matches the trace was found to reach, with how.
struct Nodes {
    vars: usize,
    /// Each node's slots, `vars` words each.
    slots: Vec<Word>,
    /// The words of each node's step's arguments, as [`args_of`] gives them.
    args: Vec<Word>,
    nodes: Vec<Node>,
}

impl Nodes {
    fn push(&mut self, slots: &[Word], parent: u32, step: Step, args: &[Word]) -> u32 {
        let id = self.nodes.len() as u32;
        self.slots.extend_from_slice(slots);
        self.nodes.push(Node { parent, step, args: self.args.len() as u32 });
        self.args.extend_from_slice(args);
        id
    }

    fn slots(&self, id: u32) -> &[Word] {
        &self.slots[id as usize * self.vars..][..self.vars]
    }

    fn parent(&self, id: u32) -> u32 {
        self.nodes[id as usize].parent
    }

    fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Forgets the nodes from `n` on.
    fn truncate(&mut self, n: usize) {
        if let Some(node) = self.nodes.get(n) {
            self.args.truncate(node.args as usize);
            self.slots.truncate(n * self.vars);
            self.nodes.truncate(n);
        }
    }
}

/// Why the check stopped before it had an answer.
enum Stop {
    /// A state the run could be in violates an invariant: the node of that state.
    /// How many of the states the run could be in at the line violate it, if they were counted.
    Invariant { name: String, at: u32, census: Option<Census> },
    /// An initial state or step the run could take violates a property: the node of that state.
    Property { name: String, at: u32 },
    /// A state the run could be in is outside its types: the type named.
    Outside { name: String, from: Option<u32> },
    /// The run could be in more states than the options allow.
    TooMany { from: Option<u32> },
    /// The spec failed, running from `from`.
    Spec { error: Error, from: Option<u32> },
}

/// Where an event leaves the run.
enum Stepped {
    /// In these states.
    Matched(Vec<u32>),
    /// Nowhere: no state matches it. These are the states the run could be in before it.
    Missed(Vec<u32>),
}

/// A successor, kept to say why an event's step fails.
struct Succ {
    site: u32,
    args: Vec<Word>,
    slots: Vec<Word>,
}

struct Check<'a, 's> {
    m: Matcher<'a, 's>,
    nodes: &'a mut Nodes,
    hits: &'a mut Hits,
    generated: u64,
    most: usize,
}

impl<'s> Check<'_, 's> {
    /// The initial states that match the first event.
    fn initial(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        checks: &mut Vm<'_, 's>,
    ) -> Result<Vec<u32>, Stop> {
        self.initial_of(heap, vm, checks, &[0])
    }

    /// The initial states that match every one of the events `firsts`: the first of each log.
    fn initial_of(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        checks: &mut Vm<'_, 's>,
        firsts: &[usize],
    ) -> Result<Vec<u32>, Stop> {
        let m = &self.m;
        let (nodes, generated) = (&mut self.nodes, &mut self.generated);
        let (mut states, mut stop) = (Vec::new(), None);
        // The first invariant an initial state fails: the run goes on to gather the states, so
        // that the report can say how many of them fail it.
        let mut violation = None;
        let mut counted = true;
        let mut seen = FxHashSet::<Box<[Word]>>::default();
        grow(m.store);
        let run = vm.run(heap, &m.compiled.init, &[], &mut |heap, state, emitted| {
            *generated += 1;
            if !firsts.iter().all(|&i| m.state_matches(state, emitted.overflow, &m.lines[i].state))
            {
                return Ok(true);
            }
            if let Some(name) = outside(m, heap.store, state, None, emitted.overflow) {
                if violation.is_some() {
                    return Ok(true);
                }
                stop = Some(Stop::Outside { name, from: None });
                return Ok(false);
            }
            if !seen.contains(state) {
                let id = nodes.push(state, ROOT, Step::Init, &[]);
                if violation.is_none() {
                    match failing(checks, heap, &m.compiled.invariants, state, None, Fields::ALL) {
                        Ok(Some(name)) => violation = Some((name, id)),
                        Err(error) => {
                            stop = Some(Stop::Spec { error, from: Some(id) });
                            return Ok(false);
                        }
                        Ok(None) => {}
                    }
                }
                if violation.is_none() {
                    match failing(checks, heap, &m.compiled.initial, state, None, Fields::ALL) {
                        Ok(Some(name)) => {
                            stop = Some(Stop::Property { name, at: id });
                            return Ok(false);
                        }
                        Err(error) => {
                            stop = Some(Stop::Spec { error, from: Some(id) });
                            return Ok(false);
                        }
                        Ok(None) => {}
                    }
                }
                seen.insert(Box::<[Word]>::from(state));
                states.push(id);
            }
            if states.len() > m.max_states {
                match violation {
                    None => stop = Some(Stop::TooMany { from: None }),
                    // Cut short by --max-states: what was gathered is not all of them.
                    Some(_) => counted = false,
                }
                return Ok(false);
            }
            if violation.is_some() && states.len() > CENSUS_LIMIT {
                counted = false;
                return Ok(false);
            }
            Ok(true)
        });
        if let Err(error) = run {
            // Found while only counting: the violation found first still stands.
            if violation.is_none() {
                return Err(Stop::Spec { error, from: None });
            }
            counted = false;
        }
        if let Some(stop) = stop {
            return Err(stop);
        }
        if let Some((name, at)) = violation {
            return Err(self.census(heap, checks, name, at, &states, counted));
        }
        self.most = self.most.max(states.len());
        Ok(states)
    }

    /// Closes `states`, those the run could be in after the event `last`, under hidden steps,
    /// checking every state and step they reach as between two events. A behavior may go on
    /// past the last line (RFD0008), so a hidden step there that breaks an invariant is a
    /// violation at `last`.
    fn close(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        checks: &mut Vm<'_, 's>,
        last: usize,
        states: &[u32],
    ) -> Result<(), Outcome> {
        if !self.m.any_hidden {
            return Ok(());
        }
        // With no events, `step_many` takes only hidden steps.
        match self.step_many(heap, vm, checks, &[], states) {
            Ok(_) => Ok(()),
            Err(stop) => Err(self.stopped(last, stop)),
        }
    }

    /// The states the run could be in once hidden steps are taken from `states`, `states`
    /// first: the run may have taken any number of them since the last event. For queries
    /// that change nothing ([`Session::goal`], [`Session::enabled`]), so it checks no
    /// invariant: a state outside its types still stops it.
    fn hidden_closure(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        states: &[u32],
    ) -> Result<Vec<u32>, Stop> {
        let m = &self.m;
        let mut closure = states.to_vec();
        if !m.any_hidden {
            return Ok(closure);
        }
        let mut seen: FxHashSet<Box<[Word]>> =
            states.iter().map(|&id| Box::from(self.nodes.slots(id))).collect();
        let (mut cur, mut args) = (vec![Word::FALSE; m.compiled.vars], Vec::new());
        let mut next = 0;
        while next < closure.len() {
            let from = closure[next];
            next += 1;
            cur.copy_from_slice(self.nodes.slots(from));
            let (nodes, generated) = (&mut self.nodes, &mut self.generated);
            let mut stop = None;
            grow(m.store);
            let run = vm.run(heap, &m.compiled.next, &cur, &mut |heap, succ, emitted| {
                *generated += 1;
                let site = m.site(emitted.site);
                if !m.hidden[site.action as usize] || seen.contains(succ) {
                    return Ok(true);
                }
                if let Some(name) = outside(m, heap.store, succ, Some(&cur[..]), emitted.overflow) {
                    stop = Some(Stop::Outside { name, from: Some(from) });
                    return Ok(false);
                }
                args_of(site, emitted.regs, &mut args);
                seen.insert(Box::from(succ));
                closure.push(nodes.push(succ, from, Step::Hidden { site: emitted.site }, &args));
                if closure.len() > m.max_states {
                    stop = Some(Stop::TooMany { from: Some(from) });
                    return Ok(false);
                }
                Ok(true)
            });
            if let Err(error) = run {
                return Err(Stop::Spec { error, from: Some(from) });
            }
            if let Some(stop) = stop {
                return Err(stop);
            }
        }
        Ok(closure)
    }

    /// The states the run could be in after event `i`, from the states `before` it could be
    /// in after the event before it.
    fn step(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        checks: &mut Vm<'_, 's>,
        i: usize,
        before: &[u32],
    ) -> Result<Stepped, Stop> {
        let (closure, mut after) = self.step_many(heap, vm, checks, &[i], before)?;
        let after = after.pop().expect("one event, one set");
        Ok(if after.is_empty() { Stepped::Missed(closure) } else { Stepped::Matched(after) })
    }

    /// The states the run could be in after each of the events `heads`, any one of which may
    /// come next, from the states `before` it could be in: for each event, those after it,
    /// in order, and the states before any of them, hidden steps included. Each event's
    /// states are without duplicates; one state may follow several events.
    fn step_many(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        checks: &mut Vm<'_, 's>,
        heads: &[usize],
        before: &[u32],
    ) -> Result<(Vec<u32>, Vec<Vec<u32>>), Stop> {
        let m = &self.m;
        // Every state the run could be in before the event's step: those before it, and those
        // hidden steps reach from them.
        let mut closure = before.to_vec();
        let mut in_closure = FxHashSet::<Box<[Word]>>::default();
        if m.any_hidden {
            in_closure.extend(before.iter().map(|&id| Box::from(self.nodes.slots(id))));
        }
        let mut after: Vec<Vec<u32>> = vec![Vec::new(); heads.len()];
        let mut in_after: Vec<FxHashSet<Box<[Word]>>> = vec![FxHashSet::default(); heads.len()];
        // Whether some event takes a step of any action: then no step is skipped by its
        // action before it is matched.
        let any_action = heads.iter().any(|&i| m.lines[i].action.is_none());
        let (mut cur, mut args) = (vec![Word::FALSE; m.compiled.vars], Vec::new());
        let mut matched = vec![false; heads.len()];
        // The first invariant a state fails, and the node of that state. The step goes on to
        // gather the states, so that the report can say how many of them fail it.
        let mut violation: Option<(String, u32)> = None;
        let mut counted = true;
        // For each event that is a line of the system's log: the states the model's `log`
        // action maps it to from the state the run is in. Of them, the event's steps are those
        // `next` takes too, and the state itself, a stutter.
        // Each with the step the log action named it by, where that names a step of `next`
        // (#45): the call it made, and the call's arguments.
        let mut mapped_to: Vec<FxHashMap<Box<[Word]>, Named>> =
            vec![FxHashMap::default(); heads.len()];
        // The lines it maps to several steps instead (phase B): each chain's steps, in order.
        let mut chains: Vec<Vec<Vec<Noted>>> = vec![Vec::new(); heads.len()];
        // The steps of next from the states a chain goes through, as worked out.
        let mut next_of = FxHashMap::<Box<[Word]>, Vec<Succ>>::default();
        // The line whose states these are, where goals are recorded: with one event next, the
        // line before it. Merged logs (several events that may come next) record none.
        let recording = match heads {
            [i] if !m.goals.is_empty() && *i > 0 => Some(*i as u32 - 1),
            _ => None,
        };
        let mut next = 0;
        'states: while next < closure.len() && counted {
            let from = closure[next];
            next += 1;
            cur.copy_from_slice(self.nodes.slots(from));
            for (h, &i) in heads.iter().enumerate() {
                let Some(word) = m.lines[i].mapped else { continue };
                let to = &mut mapped_to[h];
                to.clear();
                let chained = &mut chains[h];
                chained.clear();
                let log = m.compiled.log.as_ref().expect("a model with a log action compiles it");
                grow(m.store);
                let generated = &mut self.generated;
                let run = vm.run_with(heap, log, &[word], &cur, &mut |_, succ, emitted| {
                    *generated += 1;
                    if !emitted.notes.is_empty() {
                        let chain = chain_of(m, succ, &emitted);
                        if !chained.contains(&chain) {
                            chained.push(chain);
                        }
                    } else if !to.contains_key(succ) {
                        let site = m.site(emitted.site);
                        let named = m.steps[site.action as usize].then(|| {
                            let mut args = Vec::new();
                            args_of(site, emitted.regs, &mut args);
                            (emitted.site, args)
                        });
                        to.insert(Box::from(succ), named);
                    }
                    Ok(true)
                });
                if let Err(error) = run {
                    // Found while only counting, after a violation: that verdict stands.
                    if violation.is_some() {
                        counted = false;
                        break 'states;
                    }
                    return Err(Stop::Spec { error, from: Some(from) });
                }
            }
            let mapped = |h: usize, slots: &[Word]| {
                m.lines[heads[h]].mapped.is_none() || mapped_to[h].contains_key(slots)
            };
            for (h, &i) in heads.iter().enumerate() {
                let line = &m.lines[i];
                if line.action.is_none()
                    && mapped(h, &cur)
                    && m.state_matches(&cur, None, &line.state)
                    && !in_after[h].contains(&cur[..])
                {
                    in_after[h].insert(Box::from(&cur[..]));
                    let event = i as u32;
                    after[h].push(self.nodes.push(&cur, from, Step::Stutter { event }, &[]));
                }
            }
            let (nodes, generated) = (&mut self.nodes, &mut self.generated);
            let hits = &mut *self.hits;
            let mut stop = None;
            let violated = &mut violation;
            let counting = &mut counted;
            grow(m.store);
            let run = vm.run(heap, &m.compiled.next, &cur, &mut |heap, succ, emitted| {
                let site = m.site(emitted.site);
                // A goal's step is a stutter that matches no event: it only says the goal
                // holds in `from`, with these arguments.
                if let Some(&goal) = m.goals.get(site.action as usize)
                    && goal != NO_GOAL
                {
                    let Some(at) = recording else { return Ok(true) };
                    args_of(site, emitted.regs, &mut args);
                    let key = (goal, at, Box::from(&args[..]));
                    let found = hits.found.entry(key).or_insert(Found {
                        states: 0,
                        last: u32::MAX,
                        site: emitted.site,
                    });
                    if found.last != from {
                        found.states += 1;
                        found.last = from;
                    }
                    return Ok(true);
                }
                *generated += 1;
                let hidden = m.hidden[site.action as usize];
                if !hidden
                    && !any_action
                    && heads.iter().all(|&i| {
                        m.lines[i].action.as_ref().is_some_and(|(a, _)| *a != site.action)
                    })
                {
                    return Ok(true);
                }
                args_of(site, emitted.regs, &mut args);
                let overflow = emitted.overflow;
                let mut first = None;
                for (h, &i) in heads.iter().enumerate() {
                    let line = &m.lines[i];
                    let named = line.action.as_ref();
                    matched[h] = named.is_none_or(|(action, pats)| {
                        *action == site.action
                            && m.args_match(site, &args, &cur, succ, overflow, pats)
                    }) && mapped(h, succ)
                        && m.state_matches(succ, overflow, &line.state);
                    if matched[h] && first.is_none() {
                        first = Some(i as u32);
                    }
                }
                if !hidden && first.is_none() {
                    return Ok(true);
                }
                if let Some(name) = outside(m, heap.store, succ, Some(&cur[..]), overflow) {
                    if violated.is_some() {
                        return Ok(true);
                    }
                    stop = Some(Stop::Outside { name, from: Some(from) });
                    return Ok(false);
                }
                let seen_state =
                    in_closure.contains(succ) || in_after.iter().any(|seen| seen.contains(succ));
                let violating_step = match first {
                    Some(event) => Step::Event { event, site: emitted.site },
                    None => Step::Hidden { site: emitted.site },
                };
                // Every state already in `closure` or `after` passed the invariants. For a
                // new state, `cur` already passed them too, so only invariants reading a
                // changed field can fail.
                if !seen_state && violated.is_none() && !m.compiled.invariants.is_empty() {
                    let changed = m.compiled.code.layout.changed(&cur, succ);
                    match failing(checks, heap, &m.compiled.invariants, succ, None, changed) {
                        Ok(Some(name)) => {
                            let id = nodes.push(succ, from, violating_step, &args);
                            *violated = Some((name, id));
                        }
                        Err(error) => {
                            let id = nodes.push(succ, from, violating_step, &args);
                            stop = Some(Stop::Spec { error, from: Some(id) });
                            return Ok(false);
                        }
                        Ok(None) => {}
                    }
                }
                // A step that doesn't change the state satisfies every step property (RFD0001).
                if violated.is_none() && !m.compiled.step_properties.is_empty() && succ != &cur[..]
                {
                    match failing(
                        checks,
                        heap,
                        &m.compiled.step_properties,
                        &cur,
                        Some(succ),
                        Fields::ALL,
                    ) {
                        Ok(Some(name)) => {
                            let id = nodes.push(succ, from, violating_step, &args);
                            stop = Some(Stop::Property { name, at: id });
                            return Ok(false);
                        }
                        Err(error) => {
                            let id = nodes.push(succ, from, violating_step, &args);
                            stop = Some(Stop::Spec { error, from: Some(id) });
                            return Ok(false);
                        }
                        Ok(None) => {}
                    }
                }
                if hidden && !in_closure.contains(succ) {
                    in_closure.insert(Box::from(succ));
                    closure.push(nodes.push(
                        succ,
                        from,
                        Step::Hidden { site: emitted.site },
                        &args,
                    ));
                }
                for (h, &i) in heads.iter().enumerate() {
                    if matched[h] && !in_after[h].contains(succ) {
                        in_after[h].insert(Box::from(succ));
                        // A line of the system's log: the step the log action named.
                        let named = mapped_to[h].get(succ).and_then(Option::as_ref);
                        let (site, args) =
                            named.map_or((emitted.site, &args[..]), |(s, a)| (*s, a));
                        let step = Step::Event { event: i as u32, site };
                        after[h].push(nodes.push(succ, from, step, args));
                    }
                }
                if violated.is_some()
                    && closure.len() + after.iter().map(Vec::len).sum::<usize>() > CENSUS_LIMIT
                {
                    *counting = false;
                    return Ok(false);
                }
                if closure.len() > m.max_states || after.iter().any(|a| a.len() > m.max_states) {
                    match violated {
                        None => stop = Some(Stop::TooMany { from: Some(from) }),
                        // Cut short by --max-states: what was gathered is not all of them.
                        Some(_) => *counting = false,
                    }
                    return Ok(false);
                }
                Ok(true)
            });
            if let Err(error) = run {
                if violation.is_some() {
                    counted = false;
                    break 'states;
                }
                return Err(Stop::Spec { error, from: Some(from) });
            }
            if let Some(stop) = stop {
                return Err(stop);
            }
            // The lines mapped to several steps: each step must be one of next's from the one
            // before, every state between passes the invariants, and the last matches the line.
            for (h, &i) in heads.iter().enumerate() {
                'chains: for chain in std::mem::take(&mut chains[h]) {
                    let line = &m.lines[i];
                    let last = chain.last().expect("a chain has steps");
                    if in_after[h].contains(&last.slots)
                        || !m.state_matches(&last.slots, None, &line.state)
                    {
                        continue;
                    }
                    let hopped = hops(m, heap, vm, &mut self.generated, &mut next_of, &cur, &chain);
                    let names = match hopped {
                        Ok(Ok(names)) => names,
                        Ok(Err(_)) => continue,
                        Err(_) if violation.is_some() => {
                            counted = false;
                            break 'states;
                        }
                        Err(error) => return Err(Stop::Spec { error, from: Some(from) }),
                    };
                    let of = chain.len() as u32;
                    let (mut parent, mut before) = (from, &cur[..]);
                    for (k, (step, name)) in chain.iter().zip(&names).enumerate() {
                        let (site, args) = match name {
                            Some((site, args)) => (Some(*site), &args[..]),
                            None => (None, &[][..]),
                        };
                        let kind = Step::Part { event: i as u32, k: k as u32 + 1, of, site };
                        let id = self.nodes.push(&step.slots, parent, kind, args);
                        if step.slots[..] != *before {
                            let checks_of = [
                                (&m.compiled.invariants, None),
                                (&m.compiled.step_properties, Some(before)),
                            ];
                            for (n, (preds, prior)) in checks_of.into_iter().enumerate() {
                                if violation.is_some() {
                                    break;
                                }
                                let (state, next) = match prior {
                                    Some(prior) => (prior, Some(&step.slots[..])),
                                    None => (&step.slots[..], None),
                                };
                                match failing(checks, heap, preds, state, next, Fields::ALL) {
                                    // The run stopped at this state between the line's steps:
                                    // it stands in this chain's last state in the census.
                                    Ok(Some(name)) if n == 0 => {
                                        violation = Some((name, id));
                                        continue 'chains;
                                    }
                                    Ok(Some(name)) => return Err(Stop::Property { name, at: id }),
                                    Err(error) => {
                                        return Err(Stop::Spec { error, from: Some(id) });
                                    }
                                    Ok(None) => {}
                                }
                            }
                        }
                        (parent, before) = (id, &step.slots);
                    }
                    in_after[h].insert(last.slots.clone());
                    after[h].push(parent);
                }
            }
        }
        if let Some((name, at)) = violation {
            let hidden = closure[before.len()..].iter().copied();
            let ids: Vec<u32> = after.iter().flatten().copied().chain(hidden).collect();
            return Err(self.census(heap, checks, name, at, &ids, counted));
        }
        if let Some(at) = recording {
            let of = &mut self.hits.of;
            if of.len() <= at as usize {
                of.resize(at as usize + 1, 0);
            }
            of[at as usize] = closure.len();
        }
        let widest = after.iter().map(Vec::len).max().unwrap_or(0);
        self.most = self.most.max(closure.len()).max(widest);
        Ok((closure, after))
    }

    /// The stop for the invariant `name`, failed by the state at node `at`: how many of the
    /// distinct states among `ids`, and that state, fail it. `at` is among `ids` but for a
    /// violation between a chain's steps, where it takes the place of the chain's last state.
    /// Left uncounted when `counted` is false or an invariant fails to evaluate.
    fn census(
        &self,
        heap: &mut Heap<'s>,
        checks: &mut Vm<'_, 's>,
        name: String,
        at: u32,
        ids: &[u32],
        counted: bool,
    ) -> Stop {
        let invariant = self.m.compiled.invariants.iter().find(|p| p.name == name);
        let Some(invariant) = invariant.filter(|_| counted) else {
            return Stop::Invariant { name, at, census: None };
        };
        let mut seen = FxHashSet::<&[Word]>::default();
        let mut states = 0;
        for &id in ids.iter().chain([&at]) {
            let slots = self.nodes.slots(id);
            if !seen.insert(slots) {
                continue;
            }
            match failing(checks, heap, std::slice::from_ref(invariant), slots, None, Fields::ALL) {
                Ok(Some(_)) => states += 1,
                Ok(None) => {}
                // The invariant fails to evaluate in a state counted after it was found violated:
                // the verdict stands, uncounted.
                Err(_) => return Stop::Invariant { name, at, census: None },
            }
        }
        Stop::Invariant { name, at, census: Some(Census { states, of: seen.len() }) }
    }

    /// The divergence at the first event: no initial state matches it.
    fn diverges_initially(&mut self, heap: &mut Heap<'s>, vm: &mut Vm<'_, 's>) -> Outcome {
        self.diverges_at_start(heap, vm, 0)
    }

    /// The divergence at `first`, a log's first event: no initial state matches it.
    fn diverges_at_start(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        first: usize,
    ) -> Outcome {
        let m = &self.m;
        let mut states = Vec::new();
        grow(m.store);
        let run = vm.run(heap, &m.compiled.init, &[], &mut |_, state, emitted| {
            if emitted.overflow.is_none() {
                states.push(state.to_vec());
            }
            Ok(states.len() < CANDIDATES)
        });
        if let Err(error) = run {
            return self.stopped(0, Stop::Spec { error, from: None });
        }
        let line = &m.lines[first];
        let closest = states
            .iter()
            .map(|state| (state, m.differences(heap, state, &line.state)))
            .min_by_key(|(_, differences)| differences.len());
        let why = match closest {
            None => Why::NotEnabled,
            Some((state, differences)) => {
                let step = State { action: None, args: Vec::new(), fields: m.fields(state) };
                Why::Differs { step: Some(step), differences }
            }
        };
        Outcome::Diverges { at: 0, behavior: Vec::new(), misses: vec![Miss { from: None, why }] }
    }

    /// The divergence at event `i`, with the states `before` the run could be in before it.
    fn diverges(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        i: usize,
        before: &[u32],
    ) -> Outcome {
        let behavior = self.behavior(before[0]);
        let mut misses = Vec::new();
        for &from in before.iter().take(MISSES) {
            match self.why(heap, vm, i, from) {
                Ok(why) => misses.push(Miss { from: Some(self.matched_at(from).state), why }),
                Err(stop) => return self.stopped(i, stop),
            }
        }
        Outcome::Diverges { at: i, behavior, misses }
    }

    /// Why event `i`'s step fails from the state `from`.
    fn why(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        i: usize,
        from: u32,
    ) -> Result<Why, Stop> {
        let m = &self.m;
        let cur = self.nodes.slots(from).to_vec();
        let mut succs = Vec::new();
        grow(m.store);
        let run = vm.run(heap, &m.compiled.next, &cur, &mut |_, succ, emitted| {
            let action = m.site(emitted.site).action as usize;
            let goal = m.goals.get(action).is_some_and(|&g| g != NO_GOAL);
            if emitted.overflow.is_none() && !goal {
                let mut args = Vec::new();
                args_of(m.site(emitted.site), emitted.regs, &mut args);
                succs.push(Succ { site: emitted.site, args, slots: succ.to_vec() });
            }
            Ok(succs.len() < CANDIDATES)
        });
        if let Err(error) = run {
            return Err(Stop::Spec { error, from: Some(from) });
        }
        let line = &m.lines[i];
        if let Some(word) = line.mapped {
            return self.why_mapped(heap, vm, i, word, from, &cur, &succs);
        }
        let step = |succ: &Succ| State {
            action: Some(ActionId(m.site(succ.site).action)),
            args: m.args(succ.site, &succ.args, &cur, &succ.slots),
            fields: m.fields(&succ.slots),
        };
        let Some((action, pats)) = &line.action else {
            // Any step, or the stutter, which comes last among the candidates.
            let mut closest: Option<(Option<&Succ>, Vec<Difference>)> = None;
            for candidate in succs.iter().map(Some).chain([None]) {
                let slots = candidate.map_or(&cur[..], |s| &s.slots[..]);
                let differences = m.differences(heap, slots, &line.state);
                if closest.as_ref().is_none_or(|(_, best)| differences.len() < best.len()) {
                    closest = Some((candidate, differences));
                }
            }
            let (candidate, differences) = closest.expect("the stutter is a candidate");
            return Ok(Why::Differs { step: candidate.map(step), differences });
        };
        let of_action: Vec<&Succ> =
            succs.iter().filter(|s| m.site(s.site).action == *action).collect();
        if of_action.is_empty() {
            return Ok(Why::NotEnabled);
        }
        let with_args: Vec<&Succ> = of_action
            .iter()
            .copied()
            .filter(|s| m.args_match(m.site(s.site), &s.args, &cur, &s.slots, None, pats))
            .collect();
        if with_args.is_empty() {
            let mut args: Vec<Vec<Value>> = Vec::new();
            for s in &of_action {
                let these = m.args(s.site, &s.args, &cur, &s.slots);
                if !args.contains(&these) {
                    args.push(these);
                }
                if args.len() == ARGUMENTS {
                    break;
                }
            }
            return Ok(Why::Arguments(args));
        }
        let (succ, differences) = with_args
            .into_iter()
            .map(|s| (s, m.differences(heap, &s.slots, &line.state)))
            .min_by_key(|(_, differences)| differences.len())
            .expect("a step with the event's arguments");
        Ok(Why::Differs { step: Some(step(succ)), differences })
    }

    #[allow(clippy::too_many_arguments)]
    /// Why a line of the system's log fails from the state `cur`, node `from`, whose steps of
    /// `next` are `succs`: the `log` action maps it to nothing there, or only to states no
    /// step reaches, or to steps whose states differ from what the line saw.
    fn why_mapped(
        &mut self,
        heap: &mut Heap<'s>,
        vm: &mut Vm<'_, 's>,
        i: usize,
        word: Word,
        from: u32,
        cur: &[Word],
        succs: &[Succ],
    ) -> Result<Why, Stop> {
        let m = &self.m;
        let log = m.compiled.log.as_ref().expect("a model with a log action compiles it");
        let mut mapped: Vec<Vec<Word>> = Vec::new();
        let mut chains: Vec<Vec<Noted>> = Vec::new();
        grow(m.store);
        let run = vm.run_with(heap, log, &[word], cur, &mut |_, succ, emitted| {
            if !emitted.notes.is_empty() {
                let chain = chain_of(m, succ, &emitted);
                if !chains.contains(&chain) {
                    chains.push(chain);
                }
            } else if !mapped.iter().any(|s| s[..] == *succ) {
                mapped.push(succ.to_vec());
            }
            Ok(mapped.len() + chains.len() < CANDIDATES)
        });
        if let Err(error) = run {
            return Err(Stop::Spec { error, from: Some(from) });
        }
        if mapped.is_empty() && chains.is_empty() {
            return Ok(Why::NotEnabled);
        }
        let line = &m.lines[i];
        // The candidates: the stutter, if the line maps to it, the steps of next it maps to,
        // and the last states of the chains of steps of next it maps to.
        let mut candidates: Vec<(&[Word], Option<State>)> = Vec::new();
        for succ in succs.iter().filter(|s| mapped.contains(&s.slots)) {
            let step = State {
                action: Some(ActionId(m.site(succ.site).action)),
                args: m.args(succ.site, &succ.args, cur, &succ.slots),
                fields: m.fields(&succ.slots),
            };
            candidates.push((&succ.slots, Some(step)));
        }
        if mapped.iter().any(|s| s[..] == *cur) {
            candidates.push((cur, None));
        }
        let mut broken = None;
        let mut next_of = FxHashMap::default();
        let mut generated = 0;
        for chain in &chains {
            let hopped = hops(m, heap, vm, &mut generated, &mut next_of, cur, chain);
            match hopped.map_err(|error| Stop::Spec { error, from: Some(from) })? {
                Ok(names) => {
                    let (last, name) = (chain.len() - 1, names.last().expect("a step"));
                    let before = if last == 0 { cur } else { &chain[last - 1].slots[..] };
                    let slots = &chain[last].slots;
                    let (action, args) = match name {
                        Some((site, args)) => (
                            Some(ActionId(m.site(*site).action)),
                            m.args(*site, args, before, slots),
                        ),
                        None => (None, Vec::new()),
                    };
                    candidates.push((slots, Some(State { action, args, fields: m.fields(slots) })));
                }
                Err(k) if broken.is_none() => {
                    let step = &chain[k as usize - 1];
                    let before = if k == 1 { cur } else { &chain[k as usize - 2].slots[..] };
                    let site = step.site;
                    broken = Some(Why::StepNotNext {
                        k,
                        of: chain.len() as u32,
                        step: State {
                            action: Some(ActionId(m.site(site).action)),
                            args: m.args(site, &step.args, before, &step.slots),
                            fields: m.fields(&step.slots),
                        },
                    });
                }
                Err(_) => {}
            }
        }
        self.generated += generated;
        let closest = candidates
            .into_iter()
            .map(|(slots, step)| (step, m.differences(heap, slots, &line.state)))
            .min_by_key(|(_, differences)| differences.len());
        Ok(match (closest, broken, mapped.first()) {
            (Some((step, differences)), _, _) => Why::Differs { step, differences },
            (None, _, Some(first)) => Why::NotNext {
                step: State { action: None, args: Vec::new(), fields: m.fields(first) },
            },
            (None, Some(broken), None) => broken,
            (None, None, None) => unreachable!("a chain that breaks nowhere is a candidate"),
        })
    }

    fn stopped(&self, i: usize, stop: Stop) -> Outcome {
        let line = self.m.events[i];
        let (message, span, from) = match stop {
            Stop::Invariant { name, at, census } => {
                let behavior = self.behavior(at);
                return Outcome::InvariantViolated { name, at: i, census, behavior };
            }
            Stop::Property { name, at } => {
                return Outcome::PropertyViolated { name, at: i, behavior: self.behavior(at) };
            }
            Stop::Outside { name, from } => {
                let message = format!(
                    "a state the run could be in at line {line} is outside its type {name}"
                );
                (message, None, from)
            }
            Stop::TooMany { from } => {
                let message = format!(
                    "the run could be in more than {} states at line {line}: log more of the \
                     state, or the step's action and its arguments",
                    self.m.max_states
                );
                (message, None, from)
            }
            Stop::Spec { error, from } => (error.message, error.span, from),
        };
        let behavior = from.map(|id| self.behavior(id)).unwrap_or_default();
        Outcome::Error { message, span, at: Some(i), behavior }
    }

    /// The behavior that reaches the state `id`, from an initial state.
    fn behavior(&self, mut id: u32) -> Vec<Matched> {
        let mut behavior = vec![self.matched_at(id)];
        while self.nodes.nodes[id as usize].parent != ROOT {
            id = self.nodes.nodes[id as usize].parent;
            behavior.push(self.matched_at(id));
        }
        behavior.reverse();
        behavior
    }

    /// The state `id`, with the step to it.
    fn matched_at(&self, id: u32) -> Matched {
        let (m, node) = (&self.m, &self.nodes.nodes[id as usize]);
        let slots = self.nodes.slots(id);
        let mut part = None;
        let (event, site) = match node.step {
            Step::Init => (Some(0), None),
            Step::Stutter { event } => (Some(event as usize), None),
            Step::Event { event, site } => (Some(event as usize), Some(site)),
            Step::Hidden { site } => (None, Some(site)),
            Step::Part { event, k, of, site } => {
                part = Some(Part { event: event as usize, k, of });
                ((k == of).then_some(event as usize), site)
            }
        };
        let (action, args) = match site {
            None => (None, Vec::new()),
            Some(site) => {
                let n = m.site(site).args.len();
                let words = &self.nodes.args[node.args as usize..][..n];
                let parent = self.nodes.slots(node.parent);
                (Some(ActionId(m.site(site).action)), m.args(site, words, parent, slots))
            }
        };
        Matched { event, state: State { action, args, fields: m.fields(slots) }, part }
    }
}

/// The type named, if the state in `slots` is outside its types. `parent` is the state it
/// is a step from, within its types.
fn outside(
    m: &Matcher,
    store: &Store,
    slots: &[Word],
    parent: Option<&[Word]>,
    overflow: Option<&[Option<Word>]>,
) -> Option<String> {
    let types = &m.compiled.types;
    match overflow {
        // A map field holds a key outside its key type.
        Some(overflow) => Some(types.overflowing(store, slots, overflow).unwrap_or("").to_owned()),
        None => types.failing(store, slots, parent).map(str::to_owned),
    }
}

#[cfg(test)]
mod tests {
    use super::{Options, Outcome, Session};
    use crate::store::{FIRST_LOG2, tests::NO_MEMORY};
    use crate::threads::tests::{KEPT_STACK, MAPPED, NO_STACK};
    use spock_ir::{ActionId, Event, Program, Seen, Value};
    use std::sync::{PoisonError, atomic::Ordering::Relaxed};

    /// A counter, with its tick.
    fn counter() -> (Program, ActionId) {
        let source = "struct State { x: Int }
impl State {
    action init() -> State { State { x: 0 } }
    action tick(self) -> State { Self { x: self.x + 1 } }
}
model m { init = State::init; next = State::tick; deadlock = false; }
";
        let program = spock_types::load("counter.spock", source, Some("m")).expect("the spec");
        let found = program.actions.iter().position(|a| a.name == "State::tick");
        (program, ActionId(found.expect("State::tick") as u32))
    }

    /// The counter's `i`th event: its initial state, or a tick to `i`.
    fn event(tick: ActionId, i: u32) -> Event {
        Event {
            action: (i > 0).then(|| (tick, Vec::new())),
            state: Seen::Fields(vec![Seen::Is(Value::Int(i64::from(i)))]),
            line: i + 1,
        }
    }

    fn says_no_stack(outcome: &Outcome, at: Option<usize>) -> bool {
        let prefix = "can't map the 256 MiB stack a trace session's calls run on: ";
        matches!(outcome, Outcome::Error { message, at: a, .. } if message.starts_with(prefix) && *a == at)
    }

    #[test]
    fn sessions_open_at_once_take_one_stack_between_them() {
        let _kept = KEPT_STACK.lock().unwrap_or_else(PoisonError::into_inner);
        let (program, tick) = counter();
        let mapped = MAPPED.load(Relaxed);
        let mut sessions: Vec<Session> = (0..100)
            .map(|_| Session::open(&program, &Options::default()).expect("a session"))
            .collect();
        for i in 0..3 {
            for session in &mut sessions {
                assert_eq!(session.push(&event(tick, i)), Ok(1));
            }
        }
        // The first call maps one, if none was kept.
        assert!(MAPPED.load(Relaxed) - mapped <= 1, "the sessions mapped more than a stack");
    }

    #[test]
    fn a_call_without_a_stack_is_an_error_that_leaves_the_session_as_it_was() {
        let _kept = KEPT_STACK.lock().unwrap_or_else(PoisonError::into_inner);
        let (program, tick) = counter();
        let options = Options::default();
        NO_STACK.set(true);
        let opened = Session::open(&program, &options);
        NO_STACK.set(false);
        assert!(says_no_stack(&opened.err().expect("no session"), None));

        let mut session = Session::open(&program, &options).expect("a session");
        assert_eq!(session.push(&event(tick, 0)), Ok(1));
        NO_STACK.set(true);
        let (pushed, behavior) = (session.push(&event(tick, 1)), session.behavior());
        NO_STACK.set(false);
        let report = pushed.expect_err("no stack for the push");
        assert!(says_no_stack(&report.outcome, Some(1)));
        assert_eq!(report.matched, 1);
        assert!(says_no_stack(&behavior.expect_err("no stack for the behavior"), None));

        // As it was before the push: it takes the same event now.
        assert_eq!(session.matched(), 1);
        assert_eq!(session.push(&event(tick, 1)), Ok(1));
        assert_eq!(session.behavior().expect("a stack").len(), 2);
    }

    #[test]
    fn an_open_with_no_memory_for_the_store_is_an_error() {
        let (program, tick) = counter();
        let options = Options::default();
        NO_MEMORY.set(Some("slots"));
        let opened = Session::open(&program, &options);
        NO_MEMORY.set(None);
        let slots = format!("out of memory for a table of {} slots", 1u64 << FIRST_LOG2);
        let Some(Outcome::Error { message, at: None, .. }) = opened.err() else {
            panic!("the open isn't an error");
        };
        assert_eq!(message, slots);
        let mut session = Session::open(&program, &options).expect("a session");
        assert_eq!(session.push(&event(tick, 0)), Ok(1));
    }
}

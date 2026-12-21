//! Bounded, local proof UI. The prover supplies facts; this module only renders them.

use indicatif::{MultiProgress, ProgressBar, ProgressDrawTarget, ProgressStyle};
use spock_smt::{ProveEvent, ProvePhase, TriageEvent};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{self, IsTerminal, Write},
    sync::mpsc,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

const TEMPLATE: &str = "{spinner} {prefix}: {wide_msg} [{elapsed_precise}]";
const LOG_INTERVAL: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Silent,
    Terminal,
    Plain,
}

pub(crate) struct Progress {
    mode: Mode,
    display: MultiProgress,
    active: Mutex<BTreeMap<usize, Active>>,
    output: Mutex<()>,
    last_log: Mutex<Instant>,
}

struct Active {
    label: String,
    started: Instant,
    handle: Handle,
}

/// A handle belongs to one model. Counters never mix obligations of different models.
#[derive(Clone)]
pub(crate) struct Handle {
    state: Arc<Mutex<Snapshot>>,
    bar: Option<ProgressBar>,
}

struct Snapshot {
    phase: String,
    total: Option<usize>,
    already_finished: usize,
    unit: Unit,
    finished: BTreeSet<usize>,
    running: BTreeMap<usize, String>,
}

#[derive(Clone, Copy)]
enum Unit {
    Obligations,
    Counterexamples,
}

impl Unit {
    fn label(self) -> &'static str {
        match self {
            Self::Obligations => "obligations",
            Self::Counterexamples => "counterexamples",
        }
    }
}

fn notice(message: &str) {
    // Progress is best-effort; a closed stderr must not turn a proof into a failure.
    let _ = writeln!(io::stderr().lock(), "{message}");
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    // UI state has no checker authority; a poisoned display must not lose a proof result.
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

fn safe_label(label: &str) -> String {
    label
        .chars()
        .flat_map(|c| if c.is_control() { c.escape_default().collect::<Vec<_>>() } else { vec![c] })
        .collect()
}

impl Snapshot {
    fn message(&self) -> String {
        // Show actual in-flight work, not whichever obligation most recently started.
        let phase = match self.unit {
            Unit::Obligations => self
                .running
                .first_key_value()
                .map(|(_, label)| label.as_str())
                .unwrap_or(&self.phase),
            Unit::Counterexamples => &self.phase,
        };
        match self.total {
            Some(total) => format!(
                "{} · {}/{} {} finished · {} running",
                phase,
                self.already_finished + self.finished.len(),
                total,
                self.unit.label(),
                self.running.len()
            ),
            None => phase.to_owned(),
        }
    }
}

impl Progress {
    pub(crate) fn new(enabled: bool) -> Self {
        let mode = if !enabled {
            Mode::Silent
        } else if io::stderr().is_terminal() && std::env::var_os("TERM").is_none_or(|v| v != "dumb")
        {
            Mode::Terminal
        } else {
            Mode::Plain
        };
        let target = if mode == Mode::Terminal {
            ProgressDrawTarget::stderr_with_hz(10)
        } else {
            ProgressDrawTarget::hidden()
        };
        Self {
            mode,
            display: MultiProgress::with_draw_target(target),
            active: Mutex::new(BTreeMap::new()),
            output: Mutex::new(()),
            last_log: Mutex::new(Instant::now()),
        }
    }

    pub(crate) fn begin(&self, id: usize, label: &str) -> Handle {
        let label = safe_label(label);
        let bar = if self.mode == Mode::Terminal {
            let bar = self.display.add(ProgressBar::new_spinner());
            // Static constructor invariant, covered by the template regression below.
            bar.set_style(
                ProgressStyle::with_template(TEMPLATE)
                    .expect("static proof progress template is valid"),
            );
            bar.set_prefix(label.clone());
            Some(bar)
        } else {
            None
        };
        let handle = Handle {
            state: Arc::new(Mutex::new(Snapshot {
                phase: "preparing".to_owned(),
                total: None,
                already_finished: 0,
                unit: Unit::Obligations,
                finished: BTreeSet::new(),
                running: BTreeMap::new(),
            })),
            bar,
        };
        lock(&self.active).insert(
            id,
            Active { label: label.clone(), started: Instant::now(), handle: handle.clone() },
        );
        handle.refresh();
        if let Some(bar) = &handle.bar {
            bar.tick();
        }
        if self.mode == Mode::Plain {
            self.suspend(|| notice(&format!("proving {label}: preparing")));
        }
        handle
    }

    /// One UI heartbeat for the whole suite, never an extra solver worker per model.
    pub(crate) fn watch<R>(&self, run: impl FnOnce() -> R) -> R {
        if self.mode == Mode::Silent {
            return run();
        }
        let interval =
            if self.mode == Mode::Terminal { Duration::from_millis(100) } else { LOG_INTERVAL };
        std::thread::scope(|scope| {
            let (stop, receive) = mpsc::channel::<()>();
            let ticker = std::thread::Builder::new()
                .name("spock-proof-progress".into())
                .spawn_scoped(scope, move || {
                    while matches!(
                        receive.recv_timeout(interval),
                        Err(mpsc::RecvTimeoutError::Timeout)
                    ) {
                        self.heartbeat();
                    }
                });
            let result = run();
            drop(stop);
            // UI thread failure cannot invalidate a completed proof.
            if let Ok(ticker) = ticker {
                let _ = ticker.join();
            }
            result
        })
    }

    fn handle(&self, id: usize, label: &str) -> Handle {
        if let Some(handle) = lock(&self.active).get(&id).map(|a| a.handle.clone()) {
            return handle;
        }
        self.begin(id, label)
    }

    pub(crate) fn prove_event(&self, id: usize, label: &str, event: ProveEvent) {
        if self.mode != Mode::Silent {
            self.handle(id, label).prove_event(event);
        }
    }

    pub(crate) fn triage_event(&self, id: usize, label: &str, event: TriageEvent) {
        if self.mode != Mode::Silent {
            self.handle(id, label).triage_event(event);
        }
    }

    /// Called periodically by the suite UI, not by a solver's inner loop.
    pub(crate) fn heartbeat(&self) {
        if self.mode == Mode::Terminal {
            // Membership stays locked until ticking finishes: a completion cannot clear a
            // bar and then have a stale cloned ticker redraw it over the final report.
            for active in lock(&self.active).values() {
                if let Some(bar) = &active.handle.bar {
                    bar.tick();
                }
            }
            return;
        }
        if self.mode == Mode::Silent {
            return;
        }
        let mut last = lock(&self.last_log);
        if last.elapsed() < LOG_INTERVAL {
            return;
        }
        *last = Instant::now();
        drop(last);
        let lines: Vec<String> = lock(&self.active)
            .values()
            .map(|active| {
                format!(
                    "proving {}: {} · {:.1}s",
                    active.label,
                    lock(&active.handle.state).message(),
                    active.started.elapsed().as_secs_f64()
                )
            })
            .collect();
        if !lines.is_empty() {
            self.suspend(|| {
                for line in lines {
                    notice(&line);
                }
            });
        }
    }

    pub(crate) fn finish(&self, id: usize) {
        let active = lock(&self.active).remove(&id);
        if let Some(active) = active
            && let Some(bar) = active.handle.bar
        {
            bar.finish_and_clear();
            self.display.remove(&bar);
        }
    }

    /// Never call bar methods inside the output closure: MultiProgress holds its draw lock.
    pub(crate) fn suspend<R>(&self, output: impl FnOnce() -> R) -> R {
        let _guard = lock(&self.output);
        self.display.suspend(output)
    }
}

impl Handle {
    fn refresh(&self) {
        if let Some(bar) = &self.bar {
            let message = lock(&self.state).message();
            bar.set_message(message);
            bar.tick();
        }
    }

    pub(crate) fn phase(&self, phase: &str) {
        lock(&self.state).phase = safe_label(phase);
        self.refresh();
    }

    fn plan(&self, total: usize, already_finished: usize, unit: Unit) {
        let mut state = lock(&self.state);
        state.total = Some(total);
        state.already_finished = already_finished;
        state.unit = unit;
        state.finished.clear();
        state.running.clear();
        drop(state);
        self.refresh();
    }

    fn started(&self, id: usize, description: &str) {
        let mut state = lock(&self.state);
        if !state.finished.contains(&id) {
            state.running.entry(id).or_insert_with(|| safe_label(description));
        }
        drop(state);
        self.refresh();
    }

    fn decoding(&self, id: usize) {
        let mut state = lock(&self.state);
        if let Some(description) = state.running.get_mut(&id) {
            *description = format!("decoding CTI for obligation {}", id + 1);
        }
        drop(state);
        self.refresh();
    }

    pub(crate) fn finished(&self, id: usize) {
        let mut state = lock(&self.state);
        state.running.remove(&id);
        state.finished.insert(id);
        drop(state);
        self.refresh();
    }
}

impl Handle {
    fn prove_event(&self, event: ProveEvent) {
        match event {
            ProveEvent::Phase(phase) => self.phase(prove_phase(phase)),
            ProveEvent::EprProved { obligations } => {
                self.plan(obligations, obligations, Unit::Obligations);
                self.phase("completed in-process (EPR)");
            }
            ProveEvent::Planned(plan) => {
                self.plan(plan.obligations(), plan.statically_proved, Unit::Obligations)
            }
            ProveEvent::ObligationStarted { id, label, .. } => {
                // Started includes cache lookup; it does not imply an external solver ran.
                self.phase("checking proof obligations");
                self.started(id.index(), &format!("checking {label}"));
            }
            ProveEvent::DecodingCti { id } => self.decoding(id.index()),
            ProveEvent::ObligationFinished { id, .. } => self.finished(id.index()),
        }
    }

    fn triage_event(&self, event: TriageEvent) {
        match event {
            TriageEvent::Planned { failures } => {
                self.plan(failures, 0, Unit::Counterexamples);
                self.phase("checking CTI reachability");
            }
            TriageEvent::CtiStarted { failure, label, .. } => {
                self.started(failure, &format!("checking reachability: {label}"));
                self.phase(&format!("checking reachability: {label}"));
            }
            TriageEvent::DepthStarted { failure, depth, max_depth } => {
                self.phase(&format!("CTI {} reachability depth {depth}/{max_depth}", failure + 1))
            }
            TriageEvent::CtiFinished { failure, .. } => self.finished(failure),
        }
    }
}

fn prove_phase(phase: ProvePhase) -> &'static str {
    match phase {
        ProvePhase::Epr => "trying in-process EPR proof",
        ProvePhase::Encoding => "encoding proof obligations",
        ProvePhase::ConstantChecks => "checking constants",
        ProvePhase::Vacuity => "checking assumptions",
        ProvePhase::CacheLoad => "opening proof cache",
        ProvePhase::TotalMaps => "proving map totality",
        ProvePhase::Planning => "building proof obligations",
        ProvePhase::Solving => "checking proof obligations",
        ProvePhase::CacheCommit => "writing proof cache",
    }
}

impl Drop for Progress {
    fn drop(&mut self) {
        for active in lock(&self.active).values() {
            if let Some(bar) = &active.handle.bar {
                bar.finish_and_clear();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_template_is_valid_and_control_characters_are_not_executed() {
        ProgressStyle::with_template(TEMPLATE).unwrap();
        assert_eq!(safe_label("spec/a\nb\u{1b}"), "spec/a\\nb\\u{1b}");
    }

    #[test]
    fn counts_are_model_local_monotone_and_cache_completions_do_not_steal_running_work() {
        let ui = Progress::new(false);
        let a = ui.begin(0, "a");
        let b = ui.begin(1, "b");
        a.plan(3, 0, Unit::Obligations);
        a.started(0, "checking A");
        a.started(1, "checking B");
        a.finished(2);
        assert_eq!(lock(&a.state).running.len(), 2);
        a.finished(0);
        a.finished(0);
        assert_eq!(lock(&a.state).finished.len(), 2);
        assert_eq!(lock(&a.state).running.len(), 1);
        assert_eq!(lock(&b.state).total, None);
        assert!(lock(&b.state).finished.is_empty());
        ui.finish(0);
        ui.finish(1);
        assert!(lock(&ui.active).is_empty());
    }

    #[test]
    fn static_and_epr_proofs_are_counted_without_inventing_solver_activity() {
        let ui = Progress::new(false);
        let handle = ui.begin(0, "model");
        handle.prove_event(ProveEvent::Planned(spock_smt::ObligationPlan {
            statically_proved: 3,
            queued: 2,
        }));
        handle.finished(0);
        assert!(lock(&handle.state).message().contains("4/5 obligations"));
        handle.prove_event(ProveEvent::EprProved { obligations: 7 });
        assert!(lock(&handle.state).message().contains("7/7 obligations"));
        assert!(lock(&handle.state).message().starts_with("completed in-process"));
        handle.triage_event(TriageEvent::Planned { failures: 2 });
        assert!(lock(&handle.state).message().contains("0/2 counterexamples"));
    }

    #[test]
    fn completed_or_cached_work_never_stays_the_running_label() {
        let ui = Progress::new(false);
        let handle = ui.begin(0, "model");
        handle.plan(2, 0, Unit::Obligations);
        handle.phase(prove_phase(ProvePhase::Solving));
        handle.started(0, "checking A");
        handle.started(1, "checking B");
        handle.finished(1); // B may have been answered by the cache while A still runs.
        let message = lock(&handle.state).message();
        assert!(message.contains("checking A") && !message.contains("B"));
        assert!(!message.contains("solving"));
        handle.decoding(0);
        assert!(lock(&handle.state).message().contains("decoding CTI for obligation 1"));
        handle.finished(0);
        let message = lock(&handle.state).message();
        assert!(message.starts_with("checking proof obligations"));
        assert!(!message.contains("checking A") && !message.contains("decoding CTI"));
    }

    #[test]
    fn unplanned_work_has_no_fake_total() {
        let ui = Progress::new(false);
        let handle = ui.begin(0, "model");
        handle.phase("building proof obligations");
        let message = lock(&handle.state).message();
        assert_eq!(message, "building proof obligations");
        assert!(!message.contains('%') && !message.contains("0/"));
    }
}

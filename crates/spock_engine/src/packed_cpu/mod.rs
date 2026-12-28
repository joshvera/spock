//! Experimental one-worker CPU tier for closed, single-word safety models.
mod diagram;
mod native;
mod search;
#[cfg(test)]
mod tests;
mod validate;

use crate::packed_cpu::{native::Kernel, search::Finish, validate::Plan};
use crate::{Backend, Options, Outcome, Report, memory::Budget};
use spock_ir::{Program, Value};
use std::time::{Duration, Instant};

pub struct Run {
    pub report: Report,
    pub detail: String,
}

pub fn failure(message: String) -> Report {
    empty_report(Outcome::Error {
        message,
        span: None,
        trace: vec![],
        kind: crate::rt::ErrorKind::Internal,
    })
}

fn empty_report(outcome: Outcome) -> Report {
    Report {
        outcome,
        elapsed: Duration::ZERO,
        distinct: 0,
        generated: 0,
        depth: 0,
        distinct_by_depth: vec![],
        unchecked: vec![],
        witnesses: vec![],
        search: None,
    }
}

/// Experimental policy for a one-worker exact CPU check.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Wait for evidence of work before spending time on compilation.
    Auto,
    /// Attempt promotion at Init, continuing ordinary search on a decline.
    Try,
    /// Attempt promotion at Init and expose a decline as an error.
    Require,
}

pub(crate) struct Path {
    pub(crate) anchor: usize,
    pub(crate) suffix: Vec<u64>,
    pub(crate) deadlock: bool,
    pub(crate) layout: crate::packed::layout::StateLayout,
}

pub(crate) struct Request {
    pub(crate) path: Option<Box<Path>>,
    mode: Mode,
    attempted: bool,
    replay: bool,
    decline: Option<String>,
    detail: String,
}

/// Err means not admitted. Resource exhaustion must not trigger a retry.
pub fn check(program: &Program, options: &Options, mode: Mode) -> Result<Run, String> {
    let model = &program.model;
    if options.workers != 1
        || options.coi
        || options.por
        || options.auto_symmetry
        || !options.rewrites
        || options.max_distinct.is_some()
        || options.max_generated.is_some()
        || options.max_duration.is_some()
        || options.progress
        || Backend::default() != Backend::MachineCode
        // RFD0028 counts skipped successors too. Full enumeration preserves
        // reports, but respect an explicit request to force sleep sets from Init.
        || (options.sleep && options.sleep_after == 0)
    {
        return Err("requires one native exact worker without reductions or state limits".into());
    }
    // Fairness constrains temporal paths only. No property (including
    // branching and temporal extensions) may cross this boundary.
    if !(model.properties.is_empty()
        && model.constraints.is_empty()
        && model.step_constraints.is_empty()
        && model.step_properties.is_empty()
        && (model.symmetry.is_empty() || mode == Mode::Auto)
        && model.view.is_none()
        && model.terminal.is_none()
        && model.hidden.is_empty()
        && program.opaque_fields.is_empty())
    {
        return Err("unsupported model obligations".into());
    }
    if let Err(e) = Budget::from_max(options.max_memory_bytes).check(0) {
        return Ok(Run { report: failure(e.into()), detail: "stopped".into() });
    }
    crate::search::check_packed(
        program,
        options,
        Request {
            mode,
            path: None,
            attempted: false,
            replay: false,
            decline: None,
            detail: "stayed on ordinary CPU".into(),
        },
    )
}

impl Request {
    pub(crate) fn automatic(&self) -> bool {
        self.mode == Mode::Auto
    }
    pub(crate) fn product(&mut self, n: u64, compile: Duration, total: Duration) {
        self.detail = format!(
            "streamed Init {n} states, compile {:.2} ms, stream {:.2} ms",
            compile.as_secs_f64() * 1000.,
            (total - compile).as_secs_f64() * 1000.
        );
    }

    pub(crate) fn ready(&mut self, frontier: usize, generated: u64) -> bool {
        if self.attempted || (self.mode == Mode::Auto && frontier < 256 && generated < 4096) {
            return false;
        }
        self.attempted = true;
        true
    }

    pub(crate) fn decline(&mut self, reason: String) -> Option<Report> {
        if self.mode == Mode::Require {
            self.decline = Some(reason.clone());
            return Some(failure(reason));
        }
        self.detail = format!("declined ({reason}), using ordinary CPU");
        None
    }

    pub(crate) fn finish(self, report: Report) -> Result<Run, String> {
        if let Some(reason) = self.decline {
            return Err(reason);
        }
        if self.replay && report.outcome == Outcome::Ok {
            return Ok(Run {
                report: failure("the engine failed: packed CPU disagreement on replay".into()),
                detail: self.detail,
            });
        }
        Ok(Run { report, detail: self.detail })
    }

    pub(crate) fn can_block(&self) -> bool {
        self.automatic() && !self.replay
    }
    pub(crate) fn block_result(
        &mut self,
        width: usize,
        n: usize,
        transfer: Duration,
        native: Duration,
        total: Duration,
    ) {
        self.detail = format!(
            "block, {width} slots, prefix {n} states, transfer {:.2} ms, native {:.2} ms, bfs {:.2} ms",
            transfer.as_secs_f64() * 1000.,
            native.as_secs_f64() * 1000.,
            (total - transfer - native).as_secs_f64() * 1000.
        );
    }
    pub(crate) fn block_declined(&mut self) {
        self.detail.push_str(", block declined");
    }
    pub(crate) fn orbit(&mut self, n: usize, setup: Duration, search: Duration, recover: Duration) {
        self.detail = format!(
            "orbit, {n} representatives, transfer+compile {:.2} ms, bfs {:.2} ms, recovery {:.2} ms",
            setup.as_secs_f64() * 1000.,
            search.as_secs_f64() * 1000.,
            recover.as_secs_f64() * 1000.
        );
    }

    pub(crate) fn confirmed(&mut self) {
        self.detail.push_str(", confirmed path on ordinary CPU");
    }

    pub(crate) fn replay(&mut self) {
        self.detail.push_str(", replayed on ordinary CPU");
        self.replay = true;
    }

    pub(crate) fn attempt(
        &mut self,
        program: &Program,
        consts: &[Value],
        states: impl Iterator<Item = Vec<Value>>,
        depths: &[u64],
        generated: u64,
        budget: &Budget,
    ) -> Option<Report> {
        let start = Instant::now();
        let mut report = empty_report(Outcome::Ok);
        report.generated = generated;
        report.distinct_by_depth = depths.to_vec();
        report.depth = depths.len() as u32;
        let result = (|| -> Result<_, String> {
            // Packed lowering only consumes model.invariants. Give it the
            // same ordered obligations as the ordinary CPU compiler.
            let mut effective;
            let program = if program.model.inductive.is_empty() {
                program
            } else {
                effective = program.clone();
                effective.model.invariants = crate::compile::invariant_ids(&program.model);
                &effective
            };
            let model = &program.model;
            let mut states = states;
            let init: Vec<_> =
                states.by_ref().take(depths.first().copied().unwrap_or(0) as usize).collect();
            let mut p = crate::packed::lower::lower(program, consts, &init, 8, 3, false)
                .map_err(|e| e.reason)?;
            if p.deadlock != model.deadlock
                || !p
                    .invariants
                    .iter()
                    .map(|(name, _)| name)
                    .eq(model.invariants.iter().map(|fid| &program.fns[fid.index()].name))
            {
                return Err("lowering changed model obligations".into());
            }
            validate::fold_ground_writes(&mut p);
            let plan = Plan::verify(&p);
            if !(1..=63).contains(&p.layout.total_bits) {
                return Err("unsupported packed plan".into());
            }
            let mut keys = Vec::new();
            for state in init.into_iter().chain(states) {
                let words = p.layout.pack_state(&state).map_err(|e| format!("{e:?}"))?;
                if p.layout.unpack_state(&words) != state {
                    return Err("noncanonical state".into());
                }
                let key = words.iter().rev().fold(0u64, |n, w| (n << 32) | u64::from(*w));
                if key >> p.layout.total_bits != 0 {
                    return Err("nonzero padding".into());
                }
                keys.push(key);
            }
            if keys.is_empty() || Some(&(keys.len() as u64)) != depths.last() {
                return Err("incomplete search prefix".into());
            }
            if let Err(message) = budget.check(0) {
                return Ok(Err(message));
            }
            let build = Instant::now();
            let result = if plan.is_none() || self.mode == Mode::Auto {
                match diagram::attempt(
                    &p,
                    &keys,
                    &report,
                    validate::ordered_choices(program),
                    budget,
                ) {
                    Err(message) => return Ok(Err(message)),
                    Ok(Some(done)) => {
                        self.detail = format!(
                            "{} bits, {} actions, prefix {} states, transfer+lower {:.2} ms, diagram {} nodes, compile {:.2} ms, bfs {:.2} ms",
                            p.layout.total_bits,
                            p.actions.len(),
                            keys.len(),
                            (build - start).as_secs_f64() * 1000.,
                            done.nodes,
                            done.compiled.as_secs_f64() * 1000.,
                            (build.elapsed() - done.compiled).as_secs_f64() * 1000.
                        );
                        report = done.report;
                        Some(done.finish)
                    }
                    Ok(None) => None,
                }
            } else {
                None
            };
            let result = if let Some(finish) = result {
                Ok(finish)
            } else {
                let plan = plan.ok_or("unsupported packed plan")?;
                let jit = Instant::now();
                let kernel = Kernel::compile(&plan)?;
                let bfs = Instant::now();
                let result = search::search(
                    &kernel,
                    &keys,
                    &p,
                    validate::ordered_sets(program, &p.layout),
                    budget,
                    &mut report,
                );
                self.detail = format!(
                    "{} bits, {} actions, prefix {} states, transfer+lower {:.2} ms, jit {:.2} ms, bfs {:.2} ms",
                    p.layout.total_bits,
                    p.actions.len(),
                    keys.len(),
                    (jit - start).as_secs_f64() * 1000.,
                    (bfs - jit).as_secs_f64() * 1000.,
                    bfs.elapsed().as_secs_f64() * 1000.
                );
                result
            };
            Ok(result.map(|finish| match finish {
                Finish::Path { anchor, suffix, deadlock } => {
                    self.path = Some(Box::new(Path { anchor, suffix, deadlock, layout: p.layout }));
                    Finish::Complete
                }
                other => other,
            }))
        })();
        match result {
            Err(reason) => self.decline(reason),
            Ok(Err(message)) => Some(failure(message.into())),
            Ok(Ok(Finish::Complete)) => Some(report),
            Ok(Ok(_)) => {
                self.replay();
                None
            }
        }
    }
}

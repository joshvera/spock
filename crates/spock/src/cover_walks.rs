//! `spock check --cover F --walk-seed S`, `--walk-seeds A..B` and `--walk-plans FILE`: the
//! goals random walks reach instead of the search's ([`spock_engine::cover::cover_by_walks`]).
//!
//! Many walks share one generation of the families' goals and one compilation of their
//! program, which is most of a single walk's cost, so fitting walk weights over thousands of
//! walks costs a run per batch, not per walk. Each walk's report is the one `--walk-seed`
//! gives for it alone, `seconds` aside, so a batch and a run per seed print the same goals.
//! Each JSON report adds `walk`: the walk's seed, step limit and weights, how it stopped,
//! and for each step the actions the pick chose among, with their moves, and the one taken.

use std::io::{BufRead as _, Write as _};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::Instant;

use spock_engine::Options;
use spock_engine::cover::{Covered, Family};
use spock_engine::walk::{Walk, Walked};
use spock_ir::Program;
use spock_report::Sources;

use crate::{SPEC_ERROR, cover_text, cover_value, in_color};

/// The walk options of `spock check --cover`.
pub struct Plan {
    pub seed: Option<u64>,
    pub seeds: Option<Seeds>,
    pub plans: Option<PathBuf>,
    pub steps: u32,
    pub weights: Vec<String>,
}

/// The walks to take, in order.
pub struct Walks {
    pub walks: Vec<Walk>,
}

impl Plan {
    /// The walks to take, in order, or `None` for a search.
    pub fn walks(&self, program: &Program) -> Result<Option<Walks>, String> {
        let weights = crate::walk_cmd::parse_weights(program, &self.weights)?;
        let walk = |seed, steps, weights| Walk { seed, steps, weights, ..Default::default() };
        if let Some(seed) = self.seed {
            let walks = vec![walk(seed, self.steps, weights)];
            return Ok(Some(Walks { walks }));
        }
        if let Some(Seeds(seeds)) = &self.seeds {
            let walks = seeds.iter().map(|&s| walk(s, self.steps, weights.clone())).collect();
            return Ok(Some(Walks { walks }));
        }
        let Some(path) = &self.plans else { return Ok(None) };
        let lines: Vec<String> = if path.as_os_str() == "-" {
            std::io::stdin().lock().lines().collect::<Result<_, _>>()
        } else {
            std::fs::read_to_string(path).map(|s| s.lines().map(str::to_owned).collect())
        }
        .map_err(|e| format!("--walk-plans {}: {e}", path.display()))?;
        let mut walks = Vec::new();
        for (i, line) in lines.iter().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
            let at = || format!("--walk-plans {} line {}", path.display(), i + 1);
            let v: serde_json::Value =
                serde_json::from_str(line).map_err(|e| format!("{}: {e}", at()))?;
            // A misspelled key would leave its walk at the defaults without a word.
            let keys = v.as_object().ok_or_else(|| format!("{}: a plan is an object", at()))?;
            if let Some(key) = keys.keys().find(|k| !PLAN_KEYS.contains(&k.as_str())) {
                return Err(format!("{}: unknown key {key:?} (a plan has {PLAN_KEYS:?})", at()));
            }
            let seed = v["seed"].as_u64().ok_or_else(|| format!("{}: no seed", at()))?;
            let steps = match &v["steps"] {
                serde_json::Value::Null => self.steps,
                n => n
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| format!("{}: steps {n} is not a step count", at()))?,
            };
            let weights = match &v["weights"] {
                serde_json::Value::Null => weights.clone(),
                serde_json::Value::Object(map) => {
                    let mut listed = Vec::new();
                    for (name, n) in map {
                        let n = n
                            .as_u64()
                            .ok_or_else(|| format!("{}: weight {name}: {n} isn't whole", at()))?;
                        listed.push(format!("{name}={n}"));
                    }
                    crate::walk_cmd::parse_weights(program, &listed)
                        .map_err(|e| format!("{}: {e}", at()))?
                }
                w => return Err(format!("{}: weights {w} is not an object", at())),
            };
            walks.push(walk(seed, steps, weights));
        }
        Ok(Some(Walks { walks }))
    }
}

/// The keys of a `--walk-plans` line.
const PLAN_KEYS: [&str; 3] = ["seed", "steps", "weights"];

/// `--walk-seeds`' value: the seeds, in order.
#[derive(Clone, Debug)]
pub struct Seeds(pub Vec<u64>);

/// `--walk-seeds`' value: `A..B` (B left out) or `A..=B`.
pub fn parse_seeds(s: &str) -> Result<Seeds, String> {
    let bad = || format!("seeds are A..B or A..=B, got {s}");
    let (a, b, inclusive) = match s.split_once("..=") {
        Some((a, b)) => (a, b, true),
        None => s.split_once("..").map(|(a, b)| (a, b, false)).ok_or_else(bad)?,
    };
    let (a, b): (u64, u64) = (a.parse().map_err(|_| bad())?, b.parse().map_err(|_| bad())?);
    let seeds: Vec<u64> = if inclusive { (a..=b).collect() } else { (a..b).collect() };
    if seeds.is_empty() {
        return Err(format!("{s} has no seed"));
    }
    Ok(Seeds(seeds))
}

/// The walk's part of its JSON report.
fn walk_json(program: &Program, walk: &Walk, walked: &Walked) -> serde_json::Value {
    let name = |id: spock_ir::ActionId| program.actions[id.index()].name.clone();
    let weights: serde_json::Map<String, serde_json::Value> =
        walk.weights.iter().map(|(id, n)| (name(*id), (*n).into())).collect();
    let steps: Vec<serde_json::Value> = walked
        .offered
        .iter()
        .zip(walked.trace.iter().skip(1))
        .map(|(offered, state)| {
            let offered: Vec<serde_json::Value> = offered
                .iter()
                .map(|(id, moves)| serde_json::json!({"action": name(*id), "moves": moves}))
                .collect();
            serde_json::json!({
                "offered": offered,
                "taken": state.action.map(name),
            })
        })
        .collect();
    serde_json::json!({
        "seed": walk.seed,
        "max_steps": walk.steps,
        "weights": weights,
        "taken": walked.trace.len().saturating_sub(1),
        "stopped": walked.stopped.name(),
        "steps": steps,
    })
}

/// How each walk's report is printed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Out {
    /// For a terminal.
    Text,
    /// The report `--json` gives, with `walk`.
    Json,
    /// Its outcome, the ids of the goals it reached, and `walk` (`--walk-brief`).
    Brief,
}

/// The ids of the goals a coverage report gives as reached, in its order: every action it
/// lists (a walk's are the ones it took), then each guard and write whose
/// status is `reached`.
fn reached(coverage: &serde_json::Value) -> Vec<serde_json::Value> {
    let entries = |key: &str| coverage[key].as_array().cloned().unwrap_or_default();
    let mut ids: Vec<serde_json::Value> =
        entries("actions").iter().map(|a| a["id"].clone()).collect();
    let is_reached = |g: &&serde_json::Value| g["status"] == "reached";
    ids.extend(entries("guards").iter().filter(is_reached).map(|g| g["id"].clone()));
    ids.extend(entries("writes").iter().filter(is_reached).map(|g| g["id"].clone()));
    ids
}

/// `covered` with each witness cut to its last state: `--walk-brief` prints no witness,
/// and a goal's status and id don't depend on its witness's length.
fn without_witnesses(covered: &mut Covered) {
    let last = |trace: &mut Vec<spock_engine::State>| {
        let keep = trace.len().saturating_sub(1);
        trace.drain(..keep);
    };
    covered.actions.witnesses.iter_mut().for_each(|(_, trace)| last(trace));
    let goals = covered.guards.iter_mut().flatten().map(|g| &mut g.witness);
    let goals = goals.chain(covered.writes.iter_mut().flatten().map(|g| &mut g.witness));
    goals.flatten().for_each(|(prefix, _)| last(prefix));
}

/// Takes the walks, printing each one's report as it ends.
pub fn run(
    spec: &str,
    source: &str,
    program: &Program,
    options: &Options,
    families: &[Family],
    walks: &Walks,
    out: Out,
) -> ExitCode {
    let color = out == Out::Text && in_color(&std::io::stdout());
    let sources = Sources { spec, source, program, files: &spock_report::Disk, color };
    // The first walk's exit code that isn't 0, else 0; and when the last walk ended.
    let code: Mutex<Option<u8>> = Mutex::new(None);
    let last = Mutex::new(Instant::now());
    let emitted = Mutex::new(0usize);
    let print = |report: &spock_engine::Report, covered: Option<&Covered>, walk| {
        let seconds = {
            let mut last = last.lock().expect("the clock");
            let seconds = last.elapsed().as_secs_f64();
            *last = Instant::now();
            seconds
        };
        let exit = u8::try_from(report.outcome.exit_code()).unwrap_or(SPEC_ERROR);
        let text = if out == Out::Text {
            cover_text(&sources, report, covered)
        } else {
            match cover_value(&sources, report, covered, seconds) {
                Ok(mut value) if out == Out::Json => {
                    value["walk"] = walk;
                    serde_json::to_string(&value).expect("a report is JSON") + "\n"
                }
                Ok(value) => {
                    let brief = serde_json::json!({
                        "seed": walk["seed"],
                        "outcome": value["outcome"],
                        "reached": reached(&value["coverage"]),
                        "walk": walk,
                    });
                    serde_json::to_string(&brief).expect("a report is JSON") + "\n"
                }
                Err(message) => {
                    eprintln!("error: {message}");
                    code.lock().expect("the code").get_or_insert(SPEC_ERROR);
                    return;
                }
            }
        };
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
        if exit != 0 {
            code.lock().expect("the code").get_or_insert(exit);
        }
        *emitted.lock().expect("the count") += 1;
    };
    // The walks run on the engine's thread; their reports are printed here, in order, as
    // each ends (`Sources` stays on this thread).
    let (send, receive) = std::sync::mpsc::channel();
    let report = std::thread::scope(|s| {
        let walking = s.spawn(|| {
            let send = Mutex::new(send);
            spock_engine::cover::cover_by_walks(
                program,
                options,
                families,
                out != Out::Brief,
                &walks.walks,
                &|i, report, mut covered, walked| {
                    if out == Out::Brief {
                        covered.iter_mut().for_each(without_witnesses);
                    }
                    let walk = walk_json(program, &walks.walks[i], walked);
                    let _ = send.lock().expect("the channel").send((report, covered, walk));
                },
            )
        });
        for (report, covered, walk) in receive {
            print(&report, covered.as_ref(), walk);
        }
        walking.join().expect("the walks")
    });
    let emitted = *emitted.lock().expect("the count");
    if emitted == 0 {
        // Nothing was walked (the initial states failed, or the goals' program did): each
        // walk alone reports that, with no coverage.
        for i in 0..walks.walks.len() {
            print(&report, None, walk_json(program, &walks.walks[i], &Walked::default()));
        }
    } else if emitted < walks.walks.len() {
        // A walk stopped the run (a panic): the walks after it weren't taken.
        eprintln!(
            "spock check: {} of {} walks taken: {}",
            emitted,
            walks.walks.len(),
            spock_report::check(&sources, &report).trim_end()
        );
        code.lock().expect("the code").get_or_insert(SPEC_ERROR);
    }
    match code.into_inner().expect("the code") {
        Some(code) => ExitCode::from(code),
        None => ExitCode::SUCCESS,
    }
}

//! The oracle (RFD0003): runs `spock check --json` on each port in a pairs file, and TLC and
//! everystate on the TLA+ spec it was ported from, and checks that spock's answers are
//! equivalent to TLC's.
//!
//! ```text
//! spock_oracle --examples <tlaplus/Examples checkout> [--pairs specs/pairs.json]
//!     [--spock target/release/spock] [--tlc tla2tools.jar] [--java java]
//!     [--class-path DIR_OR_JAR]... [--everystate PATH] [--no-everystate]
//!     [--workers N] [--filter TEXT] [--tlc-only] [--no-cache]
//! spock_oracle --examples DIR --record FILE [--filter TEXT]
//! spock_oracle --answers FILE [--spock PATH] [--filter TEXT] [--min-compared N]
//! spock_oracle --baseline <another spock> [--pairs ..] [--spock ..] [--workers N] [--filter ..]
//! ```
//!
//! everystate is a second TLA+ checker, invoked as an external binary (`--everystate` or on
//! `PATH`). Its answer is shown beside TLC's, and held to TLC's by the same rule. Where TLC
//! gives no answer, because it failed or because the pair says it takes too long, spock is
//! held to everystate's instead.
//!
//! With `--baseline`, it checks spock against another build of spock instead of TLC, on every
//! pair's model, so that a change shows it changes no answer before it merges.
//!
//! TLC's jar and class path default to where tlaplus/Examples' CI puts them, under
//! `~/.cache/spock/tlc-deps`, so the oracle checks the ports against the TLC that checks the
//! Examples.
//!
//! It links no spock crate: spock is a command it runs, like TLC and everystate. What TLC and
//! everystate print is cached by the contents of the spec's directory, the config and the
//! checker's files, in `target/spock-oracle/tlc.json` and `everystate.json`, since they are
//! the slow side.

mod answer;
mod everystate;
mod parity;
mod raw;
mod recorded;
mod smt;
mod tla;
mod tlc;

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use answer::Answer;
use everystate::Everystate;
use parity::{Named, Verdict};

#[derive(serde::Deserialize, Clone)]
struct Pair {
    spock: String,
    model: String,
    tla: String,
    cfg: String,
    /// Properties of the config that the port doesn't check.
    #[serde(default)]
    unported: Vec<String>,
    /// False when the port leaves out the config's symmetry, which the engine doesn't apply
    /// yet. TLC then runs without it, and both check the whole state graph.
    #[serde(default = "keep")]
    symmetry: bool,
    /// True when the config uses TLA+'s action composition, `\cdot`, which TLC checks only
    /// with an experimental flag that Examples' CI sets for such models.
    #[serde(default)]
    action_composition: bool,
    /// False when one-worker TLC takes too long or too much disk on the model. The oracle
    /// then holds spock to everystate's answer.
    #[serde(default = "keep")]
    tlc: bool,
    /// The spec to check instead of the config's, for a model the config documents but
    /// leaves out, such as a spec its comments list.
    specification: Option<String>,
    /// The properties to check instead of the config's, such as those its comments list as
    /// wrong, to show that TLC finds what violates them.
    properties: Option<Vec<String>>,
}

fn keep() -> bool {
    true
}

/// How the checkers' config differs from the pair's: ", with SPECIFICATION Spec".
fn edits(pair: &Pair) -> String {
    let mut how = String::new();
    if let Some(spec) = &pair.specification {
        how += &format!(", with SPECIFICATION {spec}");
    }
    if let Some(properties) = &pair.properties {
        how += &format!(", with PROPERTIES {}", properties.join(" "));
    }
    if !pair.symmetry {
        how += ", without SYMMETRY";
    }
    how
}

struct Options {
    pairs: PathBuf,
    spock: PathBuf,
    workers: usize,
    filter: Option<String>,
    smt: Option<smt::SmtConfig>,
    min_compared: usize,
    against: Against,
}

/// What the oracle checks spock's answers against.
enum Against {
    /// TLC and everystate, on the TLA+ spec each port was ported from.
    Tla {
        examples: PathBuf,
        tlc: tlc::Tlc,
        everystate: Option<Everystate>,
        /// The directory of TLC's and everystate's caches.
        cache: Option<PathBuf>,
        /// Print TLC's answers, filling its cache, and check nothing.
        only: bool,
    },
    /// TLC's answers as `--record` wrote them, which need no TLC.
    Recorded(recorded::Recorded),
    /// Run TLC on every pair, even one it takes long on, and write its answers to the file.
    Record { examples: PathBuf, tlc: tlc::Tlc, file: PathBuf, cache: Option<PathBuf> },
    /// Another build of spock, on the same port.
    Baseline(PathBuf),
}

/// Checks that spock's answers are TLC's, on the ports in a pairs file (RFD0003).
#[derive(clap::Parser)]
#[command(name = "spock_oracle")]
struct Cli {
    /// A checkout of tlaplus/Examples, which the pairs' TLA+ paths are relative to.
    #[arg(long, value_name = "DIR", required_unless_present_any = ["baseline", "answers"])]
    examples: Option<PathBuf>,
    /// Check spock against TLC's answers as `--record` wrote them, without running TLC.
    #[arg(
        long,
        value_name = "FILE",
        conflicts_with_all = ["examples", "tlc", "java", "class_path", "everystate", "no_everystate", "tlc_only", "no_cache", "cache_dir", "baseline", "record"]
    )]
    answers: Option<PathBuf>,
    /// Run TLC on every selected pair, also those whose pair says it takes too long, and write
    /// its answers, with its version and the Examples commit, to FILE for `--answers`.
    #[arg(
        long,
        value_name = "FILE",
        requires = "examples",
        conflicts_with_all = ["everystate", "tlc_only", "smt", "smt_only", "min_compared", "baseline"]
    )]
    record: Option<PathBuf>,
    /// The pairs file.
    #[arg(long, value_name = "FILE", default_value = "specs/pairs.json")]
    pairs: PathBuf,
    /// The spock to check.
    #[arg(long, value_name = "SPOCK", default_value = "target/release/spock")]
    spock: PathBuf,
    /// TLC's tla2tools.jar [default: ~/.cache/spock/tlc-deps/tools/tla2tools.jar].
    #[arg(long, value_name = "JAR")]
    tlc: Option<PathBuf>,
    /// The JVM [default: $JAVA_HOME/bin/java, else Homebrew's OpenJDK, else java].
    #[arg(long, value_name = "JAVA")]
    java: Option<PathBuf>,
    /// Where TLC finds modules it doesn't ship, after its jar [default: the community
    /// modules' jar and tlapm's library, under ~/.cache/spock/tlc-deps].
    #[arg(long, value_name = "PATH")]
    class_path: Vec<PathBuf>,
    /// everystate's binary [default: `everystate` on PATH].
    #[arg(long, value_name = "EVERYSTATE")]
    everystate: Option<PathBuf>,
    /// Run TLC alone, without everystate.
    #[arg(long, conflicts_with = "everystate")]
    no_everystate: bool,
    /// spock's workers. TLC and everystate run with one.
    #[arg(long, value_name = "N", default_value_t = 4, value_parser = clap::value_parser!(u64).range(1..))]
    workers: u64,
    /// Check the pairs whose paths, or spec and model, contain TEXT.
    #[arg(long, value_name = "TEXT")]
    filter: Option<String>,
    /// Require at least N explicit pairs to pass or partly pass, or N distinct models to
    /// agree with --baseline. Skipped pairs do not count. Use 0 to permit an empty run.
    #[arg(long, value_name = "N", default_value_t = 1, conflicts_with_all = ["tlc_only", "smt_only"])]
    min_compared: usize,
    /// Print TLC's answers, filling its cache, and check nothing.
    #[arg(long)]
    tlc_only: bool,
    /// Run TLC and everystate again, rather than read what they printed before.
    #[arg(long)]
    no_cache: bool,
    /// Directory for TLC and everystate caches [default: target/spock-oracle].
    #[arg(long, value_name = "DIR")]
    cache_dir: Option<PathBuf>,
    /// Also cross-check `spock prove` and `spock check --symbolic` against TLC / everystate.
    #[arg(long)]
    smt: bool,
    /// Cross-check ONLY `spock prove` and `spock check --symbolic` against TLC / everystate
    /// (skips explicit `spock check`).
    #[arg(long)]
    smt_only: bool,
    /// Compare native SMT reports with the built wasm package via Node.
    /// Requires --smt or --smt-only and the native solver.
    #[arg(long, value_name = "PKG_DIR", conflicts_with_all = ["tlc_only", "baseline"])]
    smt_wasm: Option<PathBuf>,
    /// SMT solver for `--smt` / `--smt-only` (`native`, `z3`, or `cvc5`).
    #[arg(long, value_name = "SOLVER", default_value = "native")]
    smt_solver: String,
    /// Bounded symbolic depth for `--smt` / `--smt-only`.
    #[arg(long, value_name = "N", default_value_t = 6)]
    smt_depth: usize,
    /// Per-query solver timeout in seconds for `--smt` / `--smt-only`.
    #[arg(long, value_name = "SECS", default_value_t = 10)]
    smt_timeout: u64,
    /// Per-command wall-clock timeout in seconds for `--smt` / `--smt-only`.
    #[arg(long, value_name = "SECS", default_value_t = 20)]
    smt_wall_timeout: u64,
    /// Check spock against another build of spock instead of TLC, on each pair's model once,
    /// so that a change shows it changes no answer.
    #[arg(
        long,
        value_name = "SPOCK",
        conflicts_with_all = ["examples", "tlc", "java", "class_path", "everystate", "no_everystate", "tlc_only", "smt", "smt_only"]
    )]
    baseline: Option<PathBuf>,
}

fn main() -> ExitCode {
    let options = match options(clap::Parser::parse()) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    let pairs: Vec<Pair> = match std::fs::read_to_string(&options.pairs)
        .map_err(|e| e.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|e| e.to_string()))
    {
        Ok(pairs) => pairs,
        Err(err) => {
            eprintln!("{}: {err}", options.pairs.display());
            return ExitCode::from(2);
        }
    };
    let selected: Vec<&Pair> = pairs
        .iter()
        .filter(|p| {
            options.filter.as_ref().is_none_or(|f| {
                format!("{} {}", p.spock, p.model).contains(f.as_str())
                    || p.tla.contains(f.as_str())
            })
        })
        .collect();
    match &options.against {
        Against::Tla { examples, tlc, everystate, cache, only } => {
            let checkers = Checkers { tlc, everystate: everystate.as_ref() };
            against_tla(&options, &selected, examples, checkers, cache.as_deref(), *only)
        }
        Against::Recorded(recording) => {
            let mut answers = match recording.index() {
                Ok(answers) => answers,
                Err(why) => {
                    eprintln!("{why}");
                    return ExitCode::FAILURE;
                }
            };
            // Consume each answer once, so a repeated pair cannot inflate --min-compared.
            check_against(&options, &selected, false, false, |pair| {
                answers
                    .remove(&recorded::Key::new(pair))
                    .map(|answer| (answer.clone(), None))
                    .ok_or_else(|| {
                        format!(
                            "no recorded TLC answer for {}{} (missing or repeated pair)",
                            pair.cfg,
                            edits(pair)
                        )
                    })
            })
        }
        Against::Record { examples, tlc, file, cache } => {
            match recorded::record(&selected, examples, tlc, file, cache.as_deref()) {
                Ok(()) => ExitCode::SUCCESS,
                Err(why) => {
                    eprintln!("{why}");
                    ExitCode::FAILURE
                }
            }
        }
        Against::Baseline(baseline) => against_baseline(&options, &selected, baseline),
    }
}

/// The TLA+ model that `pair` was ported from.
fn model(examples: &Path, pair: &Pair) -> tla::Model {
    tla::Model {
        tla: examples.join(&pair.tla),
        cfg: examples.join(&pair.cfg),
        symmetry: pair.symmetry,
        action_composition: pair.action_composition,
        specification: pair.specification.clone(),
        properties: pair.properties.clone(),
    }
}

/// The TLA+ checkers the oracle runs.
#[derive(Clone, Copy)]
struct Checkers<'a> {
    tlc: &'a tlc::Tlc,
    everystate: Option<&'a Everystate>,
}

fn against_tla(
    options: &Options,
    selected: &[&Pair],
    examples: &Path,
    checkers: Checkers,
    cache_dir: Option<&Path>,
    only: bool,
) -> ExitCode {
    let tlc_cache = cache_dir.map(|dir| dir.join("tlc.json"));
    let everystate_cache = cache_dir.map(|dir| dir.join("everystate.json"));
    let mut tlc_runs = tlc_cache.as_deref().map(tla::Cache::load).unwrap_or_default();
    let mut everystate_runs = everystate_cache.as_deref().map(tla::Cache::load).unwrap_or_default();
    let with_everystate = !only && checkers.everystate.is_some();
    check_against(options, selected, only, with_everystate, |pair| {
        let model = model(examples, pair);
        let tlc = if pair.tlc {
            tlc_runs.answer(checkers.tlc, &model, tlc_cache.as_deref())
        } else {
            Answer::not_run("the pair runs no TLC, which takes too long on it".to_owned())
        };
        let everystate = checkers.everystate.filter(|_| !only).map(|everystate| {
            everystate_runs.answer(everystate, &model, everystate_cache.as_deref())
        });
        Ok((tlc, everystate))
    })
}

fn check_against(
    options: &Options,
    selected: &[&Pair],
    only: bool,
    with_everystate: bool,
    mut references: impl FnMut(&Pair) -> Result<(Answer, Option<Answer>), String>,
) -> ExitCode {
    let mut tally = [0usize; 4];
    let (mut stood_in, mut disagreed) = (0, 0);
    let mut prove_tally = [0usize; 3]; // [pass, fail, skip]
    let mut sym_tally = [0usize; 3]; // [pass, fail, skip]
    let mut wasm_tally = [0usize; 2];
    let smt_only = options.smt.as_ref().is_some_and(|s| s.only);
    for pair in selected {
        let label = format!("{} {}", pair.spock, pair.model);
        let how = edits(pair);
        let (tlc, everystate) = match references(pair) {
            Ok(answers) => answers,
            Err(why) => {
                eprintln!("FAIL {label}: {why}");
                return ExitCode::FAILURE;
            }
        };
        if only {
            println!("TLC  {label}: {}{how}", tlc.describe());
            continue;
        }
        let reference = parity::reference(&tlc, everystate.as_ref());
        if !smt_only {
            let spock = run_spock(&options.spock, options.workers, pair);
            let checked = Named { checker: "spock", answer: &spock };
            let verdict = parity::compare(checked, reference, &pair.unported);
            let (index, word) = match verdict {
                Verdict::Pass(_) => (0, "PASS"),
                Verdict::Partial(_) => (1, "PART"),
                Verdict::Fail(_) => (2, "FAIL"),
                Verdict::Skip(_) => (3, "SKIP"),
            };
            tally[index] += 1;
            let by = if reference.checker == "TLC" {
                ""
            } else {
                stood_in += 1;
                "; held to everystate's answer, as TLC gave none"
            };
            println!("{word} {label}: {}{by}", verdict.why());
            println!("       spock:      {}", spock.describe());
            println!("       TLC:        {}{how}", tlc.describe());
            if let Some(everystate) = &everystate {
                println!("       everystate: {}{how}", everystate.describe());
                let everystate = Named { checker: "everystate", answer: everystate };
                let tlc = Named { checker: "TLC", answer: &tlc };
                if let Verdict::Fail(why) = parity::compare(everystate, tlc, &[]) {
                    disagreed += 1;
                    println!("       everystate disagrees with TLC: {why}");
                }
            }
        }
        if let Some(smt_cfg) = &options.smt {
            let prove_out = match smt::run_prove(&options.spock, options.workers, smt_cfg, pair) {
                Ok(report) => report,
                Err(why) => {
                    eprintln!("PRV  FAIL {label}: {why}");
                    return ExitCode::FAILURE;
                }
            };
            let pv = smt::compare_prove(&prove_out.outcome, reference, &pair.unported);
            let (pi, pw) = match pv {
                Verdict::Pass(_) | Verdict::Partial(_) => (0, "PASS"),
                Verdict::Fail(_) => (1, "FAIL"),
                Verdict::Skip(_) => (2, "SKIP"),
            };
            prove_tally[pi] += 1;
            println!("PRV  {pw} {label}: {}", pv.why());
            if pi == 1 {
                println!("       prove:      {}", prove_out.outcome.describe());
                println!("       {}: {}", reference.checker, reference.answer.describe());
            }

            // For buggy models within `smt_depth`, check at the exact depth TLC found;
            // for safe models, check up to `smt_depth`.
            let sym_depth = match reference.answer.kind {
                answer::Kind::Assumption => 0,
                answer::Kind::Invariant | answer::Kind::StepProperty => reference
                    .answer
                    .trace
                    .map(|l| (l.saturating_sub(1) as usize).min(smt_cfg.depth))
                    .unwrap_or(smt_cfg.depth),
                _ => smt_cfg.depth,
            };
            let sym_out = match smt::run_symbolic(&options.spock, smt_cfg, sym_depth, pair) {
                Ok(report) => report,
                Err(why) => {
                    eprintln!("SYM  FAIL {label}: {why}");
                    return ExitCode::FAILURE;
                }
            };
            if let Some(pkg) = &smt_cfg.wasm {
                match smt::compare_wasm(
                    pkg,
                    smt_cfg.wall_timeout,
                    pair,
                    sym_depth,
                    &prove_out,
                    &sym_out,
                ) {
                    Ok(()) => {
                        wasm_tally[0] += 1;
                        println!("WASM PASS {label}: proof and symbolic outcomes agree");
                    }
                    Err(why) => {
                        wasm_tally[1] += 1;
                        println!("WASM FAIL {label}: {why}");
                    }
                }
            }
            let sv = smt::compare_symbolic(&sym_out.outcome, reference, sym_depth, &pair.unported);
            let (si, sw) = match sv {
                Verdict::Pass(_) | Verdict::Partial(_) => (0, "PASS"),
                Verdict::Fail(_) => (1, "FAIL"),
                Verdict::Skip(_) => (2, "SKIP"),
            };
            sym_tally[si] += 1;
            println!("SYM  {sw} {label}: {}", sv.why());
            if si == 1 {
                println!("       symbolic:   {}", sym_out.outcome.describe());
                println!("       {}: {}", reference.checker, reference.answer.describe());
            }
            let _ = std::io::Write::flush(&mut std::io::stdout());
        }
    }
    if !only {
        if !smt_only {
            let mut summary = format!(
                "{} pairs: {} pass, {} partial, {} fail, {} skipped",
                selected.len(),
                tally[0],
                tally[1],
                tally[2],
                tally[3]
            );
            if with_everystate {
                summary.push_str(&format!(
                    "; {stood_in} held to everystate, as TLC gave no answer; everystate disagrees \
                     with TLC on {disagreed}"
                ));
            }
            println!("{summary}");
        }
        if options.smt.is_some() {
            println!(
                "SMT prove:    {} pass, {} fail, {} skipped",
                prove_tally[0], prove_tally[1], prove_tally[2]
            );
            println!(
                "SMT symbolic: {} pass, {} fail, {} skipped",
                sym_tally[0], sym_tally[1], sym_tally[2]
            );
        }
    }
    if options.smt.as_ref().is_some_and(|s| s.wasm.is_some()) {
        println!("SMT wasm:     {} pass, {} fail", wasm_tally[0], wasm_tally[1]);
    }
    let too_few = !only && !smt_only && below_minimum(tally[0] + tally[1], options.min_compared);
    if too_few || tally[2] > 0 || prove_tally[1] > 0 || sym_tally[1] > 0 || wasm_tally[1] > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

/// Checks each model of the pairs, once, with spock and the baseline.
fn against_baseline(options: &Options, selected: &[&Pair], baseline: &Path) -> ExitCode {
    let mut seen = std::collections::HashSet::new();
    let mut different = 0;
    for pair in selected {
        if !seen.insert((&pair.spock, &pair.model)) {
            continue;
        }
        let label = format!("{} {}", pair.spock, pair.model);
        let new = run_spock(&options.spock, options.workers, pair);
        let old = run_spock(baseline, options.workers, pair);
        let differences = parity::differences(&new, &old);
        if differences.is_empty() {
            println!("SAME {label}: {}", new.describe());
        } else {
            different += 1;
            println!("DIFF {label}: {}", differences.join("; "));
            println!("       spock:    {}", new.describe());
            println!("       baseline: {}", old.describe());
        }
    }
    println!("{} models: {} the same, {different} different", seen.len(), seen.len() - different);
    if below_minimum(seen.len() - different, options.min_compared) || different > 0 {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn below_minimum(compared: usize, minimum: usize) -> bool {
    if compared < minimum {
        eprintln!("FAIL: {compared} compared, below --min-compared {minimum}");
        return true;
    }
    false
}

/// What to check against what, from the command line, with the defaults that clap can't give:
/// TLC's files, which may be missing, and absolute paths.
fn options(cli: Cli) -> Result<Options, String> {
    let Cli { pairs, spock, filter, min_compared, .. } = cli;
    let workers = cli.workers as usize;
    if cli.smt_wasm.is_some() && (!(cli.smt || cli.smt_only) || cli.smt_solver != "native") {
        return Err("--smt-wasm requires --smt or --smt-only with --smt-solver native".into());
    }
    let smt = (cli.smt || cli.smt_only).then_some(smt::SmtConfig {
        wasm: cli.smt_wasm,
        solver: cli.smt_solver,
        depth: cli.smt_depth,
        timeout: cli.smt_timeout,
        wall_timeout: cli.smt_wall_timeout,
        only: cli.smt_only,
    });
    if let Some(baseline) = cli.baseline {
        let against = Against::Baseline(baseline);
        return Ok(Options { pairs, spock, workers, filter, min_compared, smt: None, against });
    }
    if let Some(file) = cli.answers {
        let against = Against::Recorded(recorded::Recorded::load(&file)?);
        return Ok(Options { pairs, spock, workers, filter, min_compared, smt, against });
    }
    let examples = cli.examples.ok_or("--examples names a checkout of tlaplus/Examples")?;
    let jar = cli.tlc.or_else(|| home(TLC_JAR)).ok_or(format!(
        "--tlc names tla2tools.jar; the default, ~/{TLC_JAR}, is missing: \
         wget -P ~/.cache/spock/tlc-deps/tools {TLC_ROLLING}"
    ))?;
    let class_path = if cli.class_path.is_empty() { default_class_path()? } else { cli.class_path };
    // TLC and everystate run in a scratch directory, so the paths they're given are absolute.
    let examples = absolute(examples)?;
    let jar = absolute(jar)?;
    let class_path = class_path.into_iter().map(absolute).collect::<Result<_, _>>()?;
    let tlc = tlc::Tlc { jar, java: cli.java.unwrap_or_else(find_java), class_path };
    let cache = (!cli.no_cache)
        .then(|| cli.cache_dir.unwrap_or_else(|| PathBuf::from("target/spock-oracle")));
    if let Some(file) = cli.record {
        let against = Against::Record { examples, tlc, file, cache };
        return Ok(Options { pairs, spock, workers, filter, min_compared, smt: None, against });
    }
    let everystate = if cli.no_everystate {
        None
    } else if let Some(path) = cli.everystate {
        let binary = absolute(path)?;
        if !binary.exists() {
            return Err(format!(
                "--everystate names everystate's binary, and {} is missing",
                binary.display()
            ));
        }
        Some(Everystate { binary })
    } else if let Some(binary) = find_on_path("everystate") {
        Some(Everystate { binary })
    } else {
        return Err("--everystate names everystate's binary, and `everystate` isn't on PATH \
             (install it from https://github.com/mattzcarey/everystate, pass --everystate PATH, \
             or pass --no-everystate)"
            .into());
    };
    let against = Against::Tla { examples, tlc, everystate, cache, only: cli.tlc_only };
    Ok(Options { pairs, spock, workers, filter, min_compared, smt, against })
}

/// TLC's default jar, relative to the home directory: the rolling build that tlaplus/Examples'
/// CI downloads, where `bench/` finds it too, so both compare spock with one TLC.
const TLC_JAR: &str = ".cache/spock/tlc-deps/tools/tla2tools.jar";

const TLC_ROLLING: &str =
    "https://github.com/tlaplus/tlaplus/releases/download/rolling/tla2tools.jar";

/// TLC's default class path, relative to the home directory, with the command that fetches
/// each entry: the community modules' jar, whose Java overrides some specs need (YoYoAllGraphs
/// calls UndirectedGraphs' IsStronglyConnected), and tlapm's library, which has `TLAPS`.
const CLASS_PATH: [(&str, &str); 2] = [
    (
        ".cache/spock/tlc-deps/community/modules.jar",
        "curl -L --create-dirs -o ~/.cache/spock/tlc-deps/community/modules.jar \
         https://github.com/tlaplus/CommunityModules/releases/latest/download/CommunityModules-deps.jar",
    ),
    (
        ".cache/spock/tlc-deps/tlapm/library",
        "git clone --depth 1 https://github.com/tlaplus/tlapm ~/.cache/spock/tlc-deps/tlapm",
    ),
];

fn default_class_path() -> Result<Vec<PathBuf>, String> {
    CLASS_PATH
        .iter()
        .map(|(path, fetch)| {
            home(path).ok_or(format!(
                "--class-path adds where TLC finds modules; the default, ~/{path}, is missing: \
                 {fetch}"
            ))
        })
        .collect()
}

/// The path from the current directory.
fn absolute(path: PathBuf) -> Result<PathBuf, String> {
    std::path::absolute(&path).map_err(|err| format!("{}: {err}", path.display()))
}

fn home(relative: &str) -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("HOME")?).join(relative);
    path.exists().then_some(path)
}

/// `$JAVA_HOME/bin/java`, Homebrew's OpenJDK, or `java` on the path.
fn find_java() -> PathBuf {
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        return Path::new(&home).join("bin/java");
    }
    let brew = Path::new("/opt/homebrew/opt/openjdk/bin/java");
    if brew.exists() { brew.to_path_buf() } else { PathBuf::from("java") }
}

/// Searches `PATH` for an executable named `name`.
fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|dir| dir.join(name)).find(|p| p.is_file())
}

fn run_spock(spock: &Path, workers: usize, pair: &Pair) -> Answer {
    let output = std::process::Command::new(spock)
        .arg("check")
        .args(raw::args(spock))
        .arg(&pair.spock)
        .args(["--model", &pair.model, "--json", "--workers"])
        .arg(workers.to_string())
        .output();
    match output {
        Err(err) => Answer::not_run(format!("running {} failed: {err}", spock.display())),
        Ok(output) => answer::from_spock_json(&String::from_utf8_lossy(&output.stdout))
            .unwrap_or_else(|why| {
                let stderr = String::from_utf8_lossy(&output.stderr);
                let last = stderr.lines().last().unwrap_or("").trim();
                Answer::not_run(format!(
                    "no report ({why}){}",
                    if last.is_empty() { String::new() } else { format!(": {last}") }
                ))
            }),
    }
}

//! One suite core for `check`, `prove`, `test` and bare `spock` (RFD0021).

pub(crate) mod assess;
pub(crate) mod budget;
mod load;
pub(crate) mod report;
pub(crate) mod run;
pub(crate) mod select;

use std::{
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
    time::Instant,
};

use assess::{Grading, Verdict};
use budget::WorkerBudget;
use report::{Output, Presentation, Reporter};
use run::{CacheSettings, CaseRun, Engine, RunConfig};

/// Selection, grading, parallelism and presentation are the same for all suite commands.
#[derive(clap::Args)]
pub(crate) struct SuiteArgs {
    /// `.spock` files or directories to search recursively [default: ./spec].
    pub(crate) paths: Vec<PathBuf>,
    /// Run only models with exactly this name, across all selected files.
    #[arg(long, value_name = "NAME")]
    pub(crate) model: Option<String>,
    /// Run only models whose `FILE MODEL` contains SUBSTR.
    #[arg(long, value_name = "SUBSTR")]
    pub(crate) filter: Option<String>,
    /// Total search/solver worker budget across all models [default: $SPOCK_WORKERS, else one per core].
    #[arg(long, value_name = "N", value_parser = clap::value_parser!(u64).range(1..))]
    pub(crate) workers: Option<u64>,
    /// Print machine-readable reports (test: version-1 aggregate; check/prove: JSON lines).
    #[arg(long, conflicts_with = "quiet")]
    pub(crate) json: bool,
    /// Print completion dots/E, then unexpected details and the summary. Does not change grading.
    #[arg(long)]
    pub(crate) quiet: bool,
    /// Grade actual outcomes, ignoring `expect` for pass/fail and exit codes (for debuggers/oracles).
    #[arg(long)]
    pub(crate) ignore_expect: bool,
    /// Check without the cache.
    #[arg(long)]
    pub(crate) no_cache: bool,
    /// Keep the cache in DIR [default: $SPOCK_CACHE_DIR, else the user's cache directory].
    #[arg(long, value_name = "DIR")]
    pub(crate) cache_dir: Option<PathBuf>,
    /// Resolve every `use` from DIR (also select DIR when no paths are given).
    /// Otherwise use the containing spec root, else entry directory.
    #[arg(long, value_name = "DIR")]
    pub(crate) root: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum CommandKind {
    Check,
    Prove,
    Test,
}

/// Discover, run, assess and report the selected suite, regardless of the command spelling.
pub(crate) fn execute(args: SuiteArgs, engine: Engine, command: CommandKind) -> ExitCode {
    let start = Instant::now();
    let paths = selection_paths(args.paths, args.root.as_deref());
    let selection = select::Selection { paths, model: args.model, filter: args.filter };
    let cases = match select::select(&selection, crate::in_color(&io::stdout())) {
        Ok(cases) => cases,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "error: {error}");
            return ExitCode::from(crate::SPEC_ERROR);
        }
    };
    let grading = if args.ignore_expect { Grading::ActualOutcomes } else { Grading::Expectations };
    let output = match (args.json, args.quiet, command) {
        (true, _, CommandKind::Test) => Output::TestJson,
        (true, _, _) => Output::JsonLines,
        (_, true, _) => Output::Quiet,
        _ => Output::Full,
    };
    let reporter =
        Reporter::new(Presentation { output, grading, proof: command == CommandKind::Prove });
    let budget = match WorkerBudget::from_flag(args.workers) {
        Ok(budget) => budget,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "error: {error}");
            return ExitCode::from(crate::SPEC_ERROR);
        }
    };
    let config = RunConfig {
        engine,
        cache: CacheSettings { enabled: !args.no_cache, dir: args.cache_dir },
        budget,
        color: crate::in_color(&io::stdout()),
        // The suite's model-scoped observer owns progress; engine stdout/stderr mustn't
        // interleave with a completion block or quiet line.
        engine_progress: false,
        root: args.root,
    };
    let result = reporter.watch(|| run::run(&cases, &config, &reporter));
    let runs = &result.runs;
    for error in &result.infrastructure_errors {
        let _ = writeln!(io::stderr().lock(), "error: {error}");
    }
    if let Err(error) = reporter.finish(&cases, runs, start.elapsed().as_secs_f64()) {
        let _ = writeln!(io::stderr().lock(), "error: couldn't write suite report: {error}");
        return ExitCode::from(crate::SPEC_ERROR);
    }
    if result.infrastructure_errors.is_empty() {
        ExitCode::from(exit_code(runs, grading, command))
    } else {
        ExitCode::from(crate::SPEC_ERROR)
    }
}

/// Default check/prove: source/checker errors first, unexpected semantic answers next, then
/// unknown/incomplete work. Test keeps its aggregate 0/all matched, 1/failed case contract.
/// Raw mode uses actual exits: 150 first, otherwise first failure in discovery order.
fn exit_code(runs: &[CaseRun], grading: Grading, command: CommandKind) -> u8 {
    let grades: Vec<_> = runs.iter().map(|run| run.actual.assess()).collect();
    if grading == Grading::ActualOutcomes {
        if grades.iter().any(|grade| grade.raw_exit == crate::SPEC_ERROR) {
            return crate::SPEC_ERROR;
        }
        return grades.iter().find(|grade| grade.raw_exit != 0).map_or(0, |grade| grade.raw_exit);
    }
    if command == CommandKind::Test {
        return u8::from(grades.iter().any(|grade| grade.verdict != Verdict::Matched));
    }
    if grades.iter().any(|grade| grade.verdict == Verdict::Error) {
        return crate::SPEC_ERROR;
    }
    if grades.iter().any(|grade| grade.verdict == Verdict::Mismatch) {
        return 1;
    }
    if grades.iter().any(|grade| grade.verdict == Verdict::Incomplete) {
        return 15;
    }
    0
}

/// An explicit root without paths is itself the suite directory; there is no search fallback.
fn selection_paths(paths: Vec<PathBuf>, root: Option<&std::path::Path>) -> Vec<PathBuf> {
    if paths.is_empty() {
        root.map(|root| vec![root.to_path_buf()]).unwrap_or_default()
    } else {
        paths
    }
}

/// `--ir` is inspection, not a check: select the same suite and lower it without executing.
pub(crate) fn inspect(args: SuiteArgs, allow_abstract: bool) -> ExitCode {
    let paths = selection_paths(args.paths, args.root.as_deref());
    let selection = select::Selection { paths, model: args.model, filter: args.filter };
    let cases = match select::select(&selection, crate::in_color(&io::stderr())) {
        Ok(cases) => cases,
        Err(error) => {
            let _ = writeln!(io::stderr().lock(), "error: {error}");
            return ExitCode::from(crate::SPEC_ERROR);
        }
    };
    let binding =
        if allow_abstract { load::Binding::AllowAbstract } else { load::Binding::Concrete };
    let mut failed = false;
    for case in &cases {
        let result = match &case.subject {
            select::Subject::File(problem) => Err(problem.clone()),
            select::Subject::Model(model) => load::load(
                case,
                model,
                binding,
                args.root.as_deref(),
                crate::in_color(&io::stderr()),
            ),
        };
        let write = match result {
            Ok(loaded) => writeln!(io::stdout().lock(), "{:#?}", loaded.program),
            Err(problem) => {
                failed = true;
                write!(io::stderr().lock(), "{}", problem.detail)
            }
        };
        if write.is_err() {
            failed = true;
        }
    }
    if failed { ExitCode::from(crate::SPEC_ERROR) } else { ExitCode::SUCCESS }
}

//! `spock lint [PATHS...] [--model NAME] [--filter SUBSTR] [--measure N] [--json]`:
//! static and state-space lints for Spock models (powered by [`spock_lint`], adapted from
//! Josh Vera's `joshvera/vrai`).
//!
//! Uses the same recursive `./spec` discovery and `--model` / `--filter` / `--root` selection as
//! `spock check` and `spock prove`.

use std::{path::PathBuf, process::ExitCode, time::Instant};

use spock_lint::{Lint, LintOptions};
use spock_types::Expect;

use crate::{
    SPEC_ERROR, in_color,
    suite::{
        load::{self, Binding},
        select::{self, Selection, Subject},
    },
};

#[derive(clap::Args)]
pub struct LintArgs {
    /// `.spock` files or directories to search recursively [default: ./spec].
    paths: Vec<PathBuf>,
    /// Lint only models with exactly this name, across all selected files.
    #[arg(long, value_name = "NAME")]
    model: Option<String>,
    /// Lint only models whose `FILE MODEL` contains SUBSTR.
    #[arg(long, value_name = "SUBSTR")]
    filter: Option<String>,
    /// Resolve every `use` from DIR (also select DIR when no paths are given).
    /// Otherwise use the containing spec root, else entry directory.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,
    /// Measure each suggested symmetry: check the model with and without it, each stopped
    /// at N distinct states, and compare the states found and the answers.
    #[arg(long, value_name = "N")]
    measure: Option<u64>,
    /// Stop the coverage searches for `dead-action`, `redundant-guard` and `dead-arm` at N
    /// distinct states.
    #[arg(long, value_name = "N", default_value_t = 1_000_000)]
    max_distinct: u64,
    /// Skip the state-space searches: report only static IR findings.
    #[arg(long)]
    no_search: bool,
    /// Show only models with lints or errors, plus the summary.
    #[arg(short, long, conflicts_with = "json")]
    quiet: bool,
    /// Show `verify` and `breaks` details for every finding.
    #[arg(short, long, conflicts_with = "json")]
    verbose: bool,
    /// Print one machine-readable report per model as JSON (JSON lines when multiple models run).
    #[arg(long)]
    json: bool,
}

#[derive(Clone, Copy)]
struct Palette {
    color: bool,
}

impl Palette {
    fn paint(self, code: &str, text: &str) -> String {
        if self.color { format!("\x1b[{code}m{text}\x1b[0m") } else { text.to_owned() }
    }
    fn green(self, text: &str) -> String {
        self.paint("32", text)
    }
    fn yellow(self, text: &str) -> String {
        self.paint("33", text)
    }
    fn cyan(self, text: &str) -> String {
        self.paint("36", text)
    }
    fn red(self, text: &str) -> String {
        self.paint("31", text)
    }
    fn bold(self, text: &str) -> String {
        self.paint("1", text)
    }
    fn dim(self, text: &str) -> String {
        self.paint("2", text)
    }
}

pub fn run(args: LintArgs) -> ExitCode {
    let start = Instant::now();
    let paths =
        if args.paths.is_empty() { args.root.iter().cloned().collect() } else { args.paths };
    let selection =
        Selection { paths, root: args.root.clone(), model: args.model, filter: args.filter };
    let color = !args.json && in_color(&std::io::stdout());
    let err_color = !args.json && in_color(&std::io::stderr());
    let pal = Palette { color };

    let cases = match select::select(&selection, err_color) {
        Ok(cases) => cases,
        Err(error) => {
            eprintln!("error: {error}");
            return ExitCode::from(SPEC_ERROR);
        }
    };

    let mut clean_models = 0usize;
    let mut total_warnings = 0usize;
    let mut total_notes = 0usize;
    let mut failed_models = 0usize;

    for case in &cases {
        match &case.subject {
            Subject::File(problem) => {
                failed_models += 1;
                if args.json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "spec": case.spec,
                            "error": problem.message,
                        })
                    );
                } else {
                    println!("{}  {}", pal.red("FAIL"), case.label());
                    eprint!("{}", problem.detail);
                }
            }
            Subject::Model(model_name) => {
                let (loaded, unbounded) = match load::load(
                    case,
                    model_name,
                    Binding::Concrete,
                    args.root.as_deref(),
                    err_color,
                ) {
                    Ok(loaded) => (loaded, false),
                    Err(concrete_err) => match load::load(
                        case,
                        model_name,
                        Binding::AllowAbstract,
                        args.root.as_deref(),
                        err_color,
                    ) {
                        Ok(loaded) => (loaded, true),
                        Err(_) => {
                            failed_models += 1;
                            if args.json {
                                println!(
                                    "{}",
                                    serde_json::json!({
                                        "spec": case.spec,
                                        "model": model_name,
                                        "error": concrete_err.message,
                                    })
                                );
                            } else {
                                println!("{}  {}", pal.red("FAIL"), case.label());
                                eprint!("{}", concrete_err.detail);
                            }
                            continue;
                        }
                    },
                };

                let is_negative_test = loaded.expect != Expect::Ok;
                let static_only = unbounded || is_negative_test || !loaded.check;
                let options = LintOptions {
                    measure: if static_only { None } else { args.measure },
                    max_distinct: args.max_distinct,
                    no_search: args.no_search || static_only,
                    root: args.root.clone(),
                };
                let mut report =
                    spock_lint::lint(&case.spec, &case.source, &loaded.program, &options);
                // Negative-test, trace-only and unbounded proof-only models
                // don't run explicit-state search, so symmetry
                // optimization suggestions are noise there, while soundness (`symmetry-choose`)
                // and inert symmetry declarations remain useful.
                if static_only {
                    report.lints.retain(|l| l.code != "symmetry-undeclared");
                }

                let warnings = report.lints.iter().filter(|l| l.severity == "warning").count();
                let notes = report.lints.len() - warnings;
                total_warnings += warnings;
                total_notes += notes;
                if report.lints.is_empty() {
                    clean_models += 1;
                }

                if args.json {
                    println!("{}", spock_lint::to_json(&report));
                    continue;
                }

                if report.lints.is_empty() {
                    if !args.quiet {
                        let tag = if !loaded.check {
                            format!(" {}", pal.dim("(check = false, static only)"))
                        } else if unbounded {
                            format!(" {}", pal.dim("(unbounded, static only)"))
                        } else if is_negative_test {
                            format!(" {}", pal.dim(&format!("(expect {})", loaded.expect)))
                        } else {
                            String::new()
                        };
                        println!("{}    {}{tag}", pal.green("ok"), case.label());
                    }
                    continue;
                }

                let counts = format_counts(warnings, notes);
                let badge = if warnings > 0 { pal.yellow("warn") } else { pal.cyan("note") };
                println!(
                    "{badge}  {} {}",
                    pal.bold(&case.label()),
                    pal.dim(&format!("({counts})"))
                );
                for lint in &report.lints {
                    print_finding(lint, pal, args.verbose);
                }
            }
        }
    }

    if !args.json {
        let elapsed = start.elapsed().as_secs_f64();
        let total = cases.len();
        let noun = if total == 1 { "model" } else { "models" };
        let mark = if total_warnings == 0 && failed_models == 0 { "🖖 " } else { "" };
        let mut parts = vec![
            format!("{clean_models} clean"),
            format!("{total_warnings} {}", plural(total_warnings, "warning", "warnings")),
            format!("{total_notes} {}", plural(total_notes, "note", "notes")),
        ];
        if failed_models > 0 {
            parts.push(format!("{failed_models} failed"));
        }
        println!("{mark}{total} {noun}: {} ({elapsed:.2} s)", parts.join(", "));
    }

    if failed_models > 0 { ExitCode::from(SPEC_ERROR) } else { ExitCode::SUCCESS }
}

fn print_finding(lint: &Lint, pal: Palette, verbose: bool) {
    let sev = if lint.severity == "warning" { pal.yellow("warning") } else { pal.cyan("note") };
    let code = pal.bold(&format!("[{}]", lint.code));
    let loc = match &lint.location {
        Some(l) => format!(" {}", pal.dim(&format!("{}:{}:{}", l.file, l.line, l.column))),
        None => String::new(),
    };
    println!("  {sev}{code}{loc}");
    println!("    {}", lint.message);
    if !lint.fix.is_empty() {
        println!("    {} {}", pal.dim("fix:"), pal.dim(&lint.fix));
    }
    if let Some(m) = &lint.measured
        && let Some(s) = format_measured(m)
    {
        println!("    {} {s}", pal.dim("measured:"));
    }
    if verbose {
        if !lint.verify.is_empty() {
            println!("    {} {}", pal.dim("verify:"), pal.dim(&lint.verify));
        }
        for b in &lint.breaks {
            println!("    {} {}", pal.dim("breaks:"), pal.dim(b));
        }
    }
}

fn format_measured(m: &serde_json::Value) -> Option<String> {
    if let Some(err) = m.get("error").and_then(|v| v.as_str()) {
        return Some(format!("rejected by check: {err}"));
    }
    let without = m.get("without_symmetry")?.as_u64()?;
    let with = m.get("with_symmetry")?.as_u64()?;
    let mut s = format!("{without} -> {with} states");
    if let Some(depth) = m.get("at_depth").and_then(|v| v.as_u64()) {
        s.push_str(&format!(" (at depth {depth})"));
    }
    if let Some(factor) = m.get("factor").and_then(|v| v.as_f64()) {
        s.push_str(&format!(", {factor:.2}x"));
    }
    if m.get("same_answer").and_then(|v| v.as_bool()) == Some(false) {
        s.push_str(" (answers differ)");
    }
    Some(s)
}

fn format_counts(warnings: usize, notes: usize) -> String {
    match (warnings, notes) {
        (w, 0) => format!("{w} {}", plural(w, "warning", "warnings")),
        (0, n) => format!("{n} {}", plural(n, "note", "notes")),
        (w, n) => {
            format!("{w} {}, {n} {}", plural(w, "warning", "warnings"), plural(n, "note", "notes"))
        }
    }
}

fn plural(n: usize, singular: &'static str, plural: &'static str) -> &'static str {
    if n == 1 { singular } else { plural }
}

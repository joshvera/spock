//! Discovery-first implementation-test inputs over Josh Vera's coverage transforms (RFD0016).
//! Inventory is structural, selection searches. Inputs never contain predicted state.
use std::{collections::BTreeMap, process::ExitCode};

#[path = "generate_sources.rs"]
mod sources;
use sources::load_snapshot;

use serde::Serialize;
use serde_json::{Value, json};
use spock_engine::{
    Coverage, Options, State, Status,
    cover::{Covered, Family, Truncated},
};
use spock_ir::{ActionId, Program, Span};

#[derive(clap::Args)]
pub struct Args {
    spec: String,
    #[arg(long)]
    model: Option<String>,
    /// Resolve every `use` from DIR instead of the entry's inferred source root.
    #[arg(long, value_name = "DIR")]
    root: Option<std::path::PathBuf>,
    /// Model coverage criteria; actions are always included. Conditions/values are unsupported.
    #[arg(long, value_enum, value_delimiter = ',', default_value = "guards,writes")]
    criteria: Vec<Criterion>,
    /// Search the listed opportunities, retaining ones the budget cannot reach.
    #[arg(long)]
    search: bool,
    /// Select a stable, source-snapshot-scoped ID and search for its replay facts.
    #[arg(long)]
    test: Option<String>,
    #[arg(long, default_value_t = 10_000)]
    max_distinct: u64,
    #[arg(long)]
    json: bool,
}

#[derive(clap::ValueEnum, Clone, Copy)]
enum Criterion {
    Actions,
    Guards,
    Writes,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Action,
    Guard,
    Write,
}

#[derive(Clone, Serialize)]
struct Input {
    action: String,
    args: Vec<Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Expectation {
    Allowed,
    Refused,
}

#[derive(Serialize)]
struct Replay {
    /// Every prefix input must be taken, even when it leaves state unchanged.
    prefix: Vec<Input>,
    trigger: Input,
    expected: Expectation,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Search {
    NotSearched,
    Reached {
        replay: Replay,
    },
    Unreachable,
    UnreachableWithinConstraints,
    BudgetExhausted {
        searched_depth: usize,
    },
    Undefined,
    /// Some undefined mutations are guarded out by the transform; do not call them
    /// globally unreachable merely because no defined distinction was found.
    NoDefinedWitness {
        within_constraints: bool,
    },
    #[serde(rename = "search_failed")]
    Failed,
    Unsupported {
        reason: &'static str,
    },
}

impl Search {
    /// The `status` its JSON carries.
    fn status(&self) -> &'static str {
        match self {
            Search::NotSearched => "not_searched",
            Search::Reached { .. } => "reached",
            Search::Unreachable => "unreachable",
            Search::UnreachableWithinConstraints => "unreachable_within_constraints",
            Search::BudgetExhausted { .. } => "budget_exhausted",
            Search::Undefined => "undefined",
            Search::NoDefinedWitness { .. } => "no_defined_witness",
            Search::Failed => "search_failed",
            Search::Unsupported { .. } => "unsupported",
        }
    }
}

/// What `spock generate` reports: the JSON, the same for people, and whether a search failed.
struct Generated {
    json: Value,
    text: String,
    failed: bool,
}

/// The listing for a terminal: one row per opportunity, then the truncated candidates.
fn text(model: &str, inventory: &[Candidate], truncated: &[Value]) -> String {
    let mut out = crate::source::Source::default();
    writeln!(out, "{model} — model-derived test opportunities");
    for c in inventory {
        writeln!(out, "{:<38} {:<16} {}:{}", c.id, c.search.status(), c.source.file, c.source.line);
    }
    writeln!(out, "criteria: actions, selected guards/writes; conditions and values unsupported");
    for t in truncated {
        writeln!(out, "truncated: {} omitted {} write candidates", t["action"], t["omitted"]);
    }
    writeln!(out, "select: spock generate FILE --model MODEL --test ID --json");
    out.into_string()
}

#[derive(Serialize)]
struct SourceSlice {
    file: String,
    start_byte: u32,
    end_byte: u32,
    line: usize,
    column: usize,
    text: String,
}

#[derive(Serialize)]
struct Candidate {
    id: String,
    kind: Kind,
    action: String,
    source: SourceSlice,
    facts: Value,
    #[serde(flatten)]
    search: Search,
}

struct Context<'a> {
    program: &'a Program,
    /// Snapshot once, then use the same bytes for spans, identity and snippets.
    sources: BTreeMap<String, String>,
}

impl Context<'_> {
    fn source(&self, span: Span) -> SourceSlice {
        let file = &self.program.files[span.file as usize];
        let text = &self.sources[file];
        let (line, column) = spock_syntax::line_col(text, span.lo);
        SourceSlice {
            file: file.clone(),
            start_byte: span.lo,
            end_byte: span.hi,
            line,
            column,
            text: text[span.lo as usize..span.hi as usize].to_string(),
        }
    }

    fn candidate(
        &self,
        action: ActionId,
        kind: Kind,
        suffix: &str,
        span: Span,
        facts: Value,
        search: Search,
    ) -> Candidate {
        let name = &self.program.actions[action.index()].name;
        let source = self.source(span);
        let identity = spock_cache::Digest::of(&(
            "generate-goal-v1",
            &self.program.model.name,
            name,
            suffix,
            &source.text,
            &facts["operator"],
            &facts["replacement"],
        ))
        .to_string();
        Candidate {
            id: format!("{name}.{suffix}.{}", &identity[..12]),
            kind,
            action: name.clone(),
            source,
            facts,
            search,
        }
    }
}

fn missed(coverage: &Coverage) -> Search {
    match Status::of(false, coverage.complete, coverage.constrained, coverage.depth) {
        Status::Unreachable => Search::Unreachable,
        Status::UnreachableWithinConstraints => Search::UnreachableWithinConstraints,
        Status::BudgetExhausted { depth } => Search::BudgetExhausted { searched_depth: depth },
        Status::Reached => unreachable!("a missing goal was not reached"),
    }
}

fn input(program: &Program, state: &State) -> Option<Input> {
    let id = state.action?; // Init is configuration, never an implementation input.
    Some(Input {
        action: program.actions[id.index()].name.clone(),
        args: state.args.iter().map(|v| spock_report::json::value_json(program, v)).collect(),
    })
}

fn replay(
    program: &Program,
    trace: &[State],
    trigger: Option<&State>,
    expected: Expectation,
) -> Search {
    let mut prefix: Vec<Input> = trace.iter().filter_map(|s| input(program, s)).collect();
    let trigger = trigger
        .and_then(|s| input(program, s))
        .or_else(|| prefix.pop())
        .expect("a reached action has a concrete input");
    Search::Reached { replay: Replay { prefix, trigger, expected } }
}

fn candidates(context: &Context<'_>, covered: &Covered, searched: bool) -> Vec<Candidate> {
    let program = context.program;
    let mut out = Vec::new();
    for id in &covered.actions.unreachable {
        let a = &program.actions[id.index()];
        out.push(context.candidate(
            *id,
            Kind::Action,
            "action",
            a.span,
            json!({}),
            if searched { missed(&covered.actions) } else { Search::NotSearched },
        ));
    }
    for (id, trace) in &covered.actions.witnesses {
        let a = &program.actions[id.index()];
        out.push(context.candidate(
            *id,
            Kind::Action,
            "action",
            a.span,
            json!({}),
            replay(program, trace, None, Expectation::Allowed),
        ));
    }
    for g in covered.guards.iter().flatten() {
        let suffix =
            format!("guard{}{}", g.index, g.part.map(|p| format!(".part{p}")).unwrap_or_default());
        let search = if !searched {
            Search::NotSearched
        } else if let Some((trace, probe)) = &g.witness {
            replay(program, trace, Some(probe), Expectation::Refused)
        } else if g.undefined && g.complete {
            Search::Undefined
        } else {
            missed(&Coverage {
                complete: g.complete,
                constrained: g.constrained,
                depth: g.depth,
                ..Coverage::default()
            })
        };
        out.push(context.candidate(
            g.action,
            Kind::Guard,
            &suffix,
            g.span,
            json!({"require": g.index, "part": g.part, "form": match g.form {
                spock_engine::requires::Form::UniqueCause => "unique_cause",
                spock_engine::requires::Form::ShortCircuit => "short_circuit",
            }}),
            search,
        ));
    }
    for g in covered.writes.iter().flatten() {
        let search = if !searched {
            Search::NotSearched
        } else if g.undefined {
            Search::Undefined
        } else if let Some((trace, trigger)) = &g.witness {
            replay(program, trace, Some(trigger), Expectation::Allowed)
        } else if g.complete {
            Search::NoDefinedWitness { within_constraints: g.constrained }
        } else {
            Search::BudgetExhausted { searched_depth: g.depth }
        };
        out.push(context.candidate(
            g.action,
            Kind::Write,
            &format!("write{}", g.index),
            g.span,
            json!({"index": g.index, "operator": g.op.name(), "replacement": g.with}),
            search,
        ));
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

struct Searched {
    model_check: Value,
    failures: Vec<Value>,
    failed: bool,
}

fn model_report(spec: &str, program: &Program, report: &spock_engine::Report) -> Value {
    let mut value: Value =
        serde_json::from_str(&spock_report::json::report(spec, program, report, None))
            .expect("the report serializer emits JSON");
    value.as_object_mut().expect("report is an object").remove("seconds");
    value
}

fn search_inventory(
    context: &Context<'_>,
    args: &Args,
    families: &[Family],
    inventory: &mut [Candidate],
) -> Result<Searched, String> {
    let program = context.program;
    let mut model_check = Value::Null;
    let mut failures = Vec::new();
    let mut failed = false;
    if args.search || args.test.is_some() {
        let options = Options {
            workers: 1,
            progress: false,
            max_distinct: Some(args.max_distinct),
            expected_distinct: None,
        };
        // As upstream: probes aren't searched under step constraints. `check --cover` searches
        // guard goals there (F0005), which stays fork-only until proposed upstream.
        let stepped = !program.model.step_constraints.is_empty();
        let searched: &[Family] = if stepped { &[Family::Actions] } else { families };
        let (report, covered) = spock_engine::cover::cover(program, &options, searched);
        model_check = model_report(&args.spec, program, &report);
        failed = covered.is_none();
        if let Some(covered) = covered {
            // Synthetic stuttering probes cannot honor arbitrary step constraints.
            let unsupported: Vec<Family> = if stepped {
                families.iter().copied().filter(|f| *f != Family::Actions).collect()
            } else {
                covered.unsupported.iter().map(|(f, _)| *f).collect()
            };
            let failed_families: Vec<Family> = if covered.failure.is_some() {
                families.iter().copied().filter(|f| *f != Family::Actions).collect()
            } else {
                Vec::new()
            };
            failed = covered.failure.is_some();
            failures = covered
                .failure
                .iter()
                .flat_map(|report| {
                    failed_families.iter().map(move |f| {
                        json!({"criterion": format!("{f:?}").to_lowercase(),
                        "report": model_report(&args.spec, program, report)})
                    })
                })
                .collect();
            let mut found: BTreeMap<String, Candidate> = candidates(context, &covered, true)
                .into_iter()
                .map(|c| (c.id.clone(), c))
                .collect();
            for candidate in inventory.iter_mut() {
                if let Some(searched) = found.remove(&candidate.id) {
                    *candidate = searched;
                } else {
                    let family = match candidate.kind {
                        Kind::Action => Family::Actions,
                        Kind::Guard => Family::Guards,
                        Kind::Write => Family::Writes,
                    };
                    candidate.search = if unsupported.contains(&family) {
                        Search::Unsupported { reason: "step_constraints_for_probes" }
                    } else if failed_families.contains(&family) {
                        Search::Failed
                    } else {
                        return Err("search omitted a planned opportunity".into());
                    };
                }
            }
            if !found.is_empty() {
                return Err("search introduced unplanned opportunities".into());
            }
        } else {
            for candidate in inventory.iter_mut() {
                candidate.search = Search::Failed;
            }
        }
    }

    Ok(Searched { model_check, failures, failed })
}

fn generate(args: &Args) -> Result<Generated, String> {
    let root = match args.root.as_deref() {
        Some(root) => spock_syntax::SourceRoot::new(root),
        None => spock_syntax::SourceRoot::infer_on_disk(&args.spec).map_err(|e| e.to_string())?,
    };
    let (program, sources) = load_snapshot(&args.spec, &root, args.model.as_deref())?;
    if program.probability_model()? {
        return Err("generate does not support random models: no driver chooses a draw".into());
    }
    // Hidden steps remain opportunities, though they are not drivable. Ordinary state-space
    // checking ignores visibility; only trace capture uses it.
    let mut visible = program.clone();
    visible.model.hidden.clear();
    let context = Context { program: &visible, sources };
    let mut families: Vec<Family> = args
        .criteria
        .iter()
        .map(|c| match c {
            Criterion::Actions => Family::Actions,
            Criterion::Guards => Family::Guards,
            Criterion::Writes => Family::Writes,
        })
        .collect();
    families.push(Family::Actions);
    families.sort();
    families.dedup();
    let plan = spock_engine::cover::plan(&visible, &families);
    let probed = spock_engine::cover::probed(&visible);
    let unsupported_actions: Vec<&String> = plan
        .actions
        .unreachable
        .iter()
        .filter(|id| !probed.contains(id))
        .map(|id| &program.actions[id.index()].name)
        .collect();
    let mut inventory = candidates(&context, &plan, false);
    if let Some(id) = &args.test
        && !inventory.iter().any(|c| c.id == *id)
    {
        return Err(format!("unknown test ID: {id}"));
    }
    let Searched { model_check, failures, failed } =
        search_inventory(&context, args, &families, &mut inventory)?;
    for candidate in &mut inventory {
        let hidden_prefix = match &candidate.search {
            Search::Reached { replay } => replay.prefix.iter().any(|input| {
                program
                    .model
                    .hidden
                    .iter()
                    .any(|id| program.actions[id.index()].name == input.action)
            }),
            _ => false,
        };
        if program
            .model
            .hidden
            .iter()
            .any(|id| program.actions[id.index()].name == candidate.action)
        {
            candidate.search = Search::Unsupported { reason: "hidden_action" };
            candidate.facts["drivable"] = false.into();
        } else if hidden_prefix {
            candidate.search = Search::Unsupported { reason: "hidden_prefix" };
            candidate.facts["drivable"] = false.into();
        }
    }
    let actions: Vec<_> = program
        .actions
        .iter()
        .filter(|a| spock_engine::trace::step_actions(&program).contains(&a.name))
        .map(|a| {
            json!({"action": a.name, "parameters": a.locals.iter().take(a.params as usize)
            .filter(|p| p.name != "self").map(|p| json!({"name": p.name,
            "type": program.show(p.ty)})).collect::<Vec<_>>()})
        })
        .collect();
    let observations: Vec<_> = program
        .state_fields()
        .iter()
        .map(|f| json!({"name": f.name, "type": program.show(f.ty)}))
        .collect();
    let files: Vec<_> = context
        .sources
        .iter()
        .map(|(path, text)| {
            json!({"file": path,
        "blake3": spock_cache::Digest::of_bytes(text.as_bytes()).to_string()})
        })
        .collect();
    let scope = spock_cache::Digest::of(&(
        "generate-v1",
        &program.model.name,
        &files,
        &program.types,
        &program.consts,
    ))
    .to_string();
    if let Some(id) = &args.test {
        inventory.retain(|c| c.id == *id);
    }
    let truncated: Vec<Value> = plan
        .truncated
        .iter()
        .filter_map(|t| match t {
            Truncated::Writes { action, left_out, .. } => Some(json!({
                "action": program.actions[action.index()].name, "criterion": "writes",
                "omitted": left_out})),
            Truncated::Rows { .. } => None,
        })
        .collect();
    let text = text(&program.model.name, &inventory, &truncated);
    let json = json!({
        "schema_version": 1, "scope": scope,
        "spec": args.spec, "model": program.model.name, "sources": files,
        "criteria": families.iter().map(|f| format!("{f:?}").to_lowercase()).collect::<Vec<_>>(),
        "unsupported_criteria": ["conditions", "values"],
        "limits": {"write_candidates_per_action": spock_engine::writes::MAX_PER_ACTION},
        "truncated": truncated,
        "search": {"performed": args.search || args.test.is_some(), "workers": 1,
            "max_distinct_per_search": args.max_distinct, "scope": "selected_criteria",
            "model_check": model_check, "failures": failures},
        "replay_semantics": "existential_model_witness",
        "probe_scope": "self_method_bindings_in_next",
        "unsupported_probe_actions": unsupported_actions,
        "hidden_actions": program.model.hidden.iter().map(|a| &program.actions[a.index()].name).collect::<Vec<_>>(),
        "strict_refusal": if program.model.hidden.is_empty() {"requires_complete_observations_and_unique_model_state"}
            else {"unsupported_hidden_actions"},
        "actions": actions, "observation_fields": observations,
        "constants": program.consts.iter().map(|c| json!({"name": c.name,
            "type": program.show(c.ty), "definition": c.value})).collect::<Vec<_>>(),
        "type_definitions": program.types.iter().map(|t| json!({"name": t.name,
            "definition": t.kind})).collect::<Vec<_>>(),
        "type_table": program.tys,
        "opportunities": inventory,
        "instructions": if args.test.is_some() { vec![
            "Use model constants and types to configure a fresh implementation, not predicted state.",
            "Map actions and arguments to the real API. Execute prefix inputs in order, then the trigger.",
            "Observe real replies and every state field immediately, including unchanged peers.",
            "Refusal must not change state. Assert allowed/refused responses only with a unique observed model state and exact enabledness; nondeterministic prefixes may reach another state.",
            "Check the observed run with spock trace. Do not copy model predictions into observations.",
            "These facts are model coverage, not proof of all implementation behaviors.",
        ] } else { vec![] },
    });
    Ok(Generated { json, text, failed })
}

pub fn run(args: Args) -> ExitCode {
    match generate(&args) {
        Ok(generated) => {
            if args.json || args.test.is_some() {
                println!("{}", generated.json);
            } else {
                print!("{}", generated.text);
            }
            if generated.failed { ExitCode::from(crate::SPEC_ERROR) } else { ExitCode::SUCCESS }
        }
        Err(why) => {
            eprintln!("error: {why}");
            ExitCode::from(crate::SPEC_ERROR)
        }
    }
}

//! Migrate TLA+ (`.tla` and `.cfg`) specifications into idiomatic, statically typed Spock
//! (`.spock`) files with static type inference and semantics-preserving optimizations.

pub mod action;
pub mod ast;
pub mod cfg;
pub mod emit;
pub mod export;
pub mod infer;
mod membership;
pub mod parse;
pub mod quint;

use std::collections::BTreeSet;
use std::path::Path;

pub use cfg::TlcConfig;
pub use emit::{EmitOptions as MigrateOptions, EmitOutput as MigrateResult};
pub use export::{
    ExportOptions, ExportResult, ExportTarget, export_program, export_spock_file, export_spock_str,
};
pub use infer::{Diagnostic, TypeEnv};
pub use quint::{migrate_quint_file, migrate_quint_str};

/// Migrate a single in-memory TLA+ source string and optional `.cfg` string into idiomatic Spock.
/// Only embedded and standard modules are available. Unresolved imports return an error.
pub fn migrate_str(
    tla_src: &str,
    cfg_src: Option<&str>,
    opts: &MigrateOptions,
) -> Result<MigrateResult, String> {
    let mut module = parse::resolve_source(tla_src)?;
    let cfg = match cfg_src {
        Some(s) => cfg::parse_cfg(s)?,
        None => TlcConfig::default(),
    };
    validate_cfg(&module, &cfg)?;
    parse::inline_primed_arg_calls(&mut module, &cfg);
    membership::expand_record_membership(&mut module, &cfg);
    Ok(infer_and_emit(&module, &cfg, opts))
}

/// Emits `module` with the shapes its unchecked type invariants give variables, but for those that
/// are wrong: nothing checks them, so that one can say `x \in BOOLEAN` of an integer. Typechecking
/// tells which, as the types inferred without a shape that is needed are no guide.
fn infer_and_emit(
    module: &ast::TlaModule,
    cfg: &TlcConfig,
    opts: &MigrateOptions,
) -> MigrateResult {
    let nominal = try_inference(module, cfg, opts, false);
    if nominal.typecheck_errors.is_empty() {
        return nominal;
    }
    // A string in a finite set may also be stored alongside arbitrary strings.
    // Retry with explicit domains instead of adding constructors to the set.
    let literal = try_inference(module, cfg, opts, true);
    if literal.typecheck_errors.is_empty() && !literal.code.contains("/* TODO") {
        literal
    } else {
        nominal
    }
}

fn try_inference(
    module: &ast::TlaModule,
    cfg: &TlcConfig,
    opts: &MigrateOptions,
    literal_strings: bool,
) -> MigrateResult {
    let emit = |ignored: &BTreeSet<usize>| {
        let env = infer::infer_with_strings(module, cfg, ignored, literal_strings);
        (emit::emit_spock(module, cfg, &env, opts), env.hints)
    };
    let (all, hints) = emit(&BTreeSet::new());
    if all.typecheck_errors.is_empty() || hints == 0 {
        return all;
    }
    // Ignores a hint, or stops ignoring it, wherever that leaves fewer errors.
    let improve = |mut ignored: BTreeSet<usize>, mut best: MigrateResult| {
        for hint in 0..hints {
            if best.typecheck_errors.is_empty() {
                break;
            }
            let mut candidate = ignored.clone();
            if !candidate.remove(&hint) {
                candidate.insert(hint);
            }
            let (result, _) = emit(&candidate);
            if result.typecheck_errors.len() < best.typecheck_errors.len() {
                (ignored, best) = (candidate, result);
            }
        }
        best
    };
    let from_all = improve(BTreeSet::new(), all);
    if from_all.typecheck_errors.is_empty() {
        return from_all;
    }
    // Wrong hints for related variables can agree with each other, so that ignoring one of them
    // helps nothing. Starting from none, only the hints that help come back.
    let ignored: BTreeSet<usize> = (0..hints).collect();
    let (none, _) = emit(&ignored);
    let from_none = improve(ignored, none);
    if from_none.typecheck_errors.len() < from_all.typecheck_errors.len() {
        from_none
    } else {
        from_all
    }
}

/// Migrate a `.tla` file on disk (resolving local `EXTENDS` modules in the same directory)
/// with an optional `.cfg` file (auto-discovered as `<stem>.cfg` if `cfg_path` is `None`).
pub fn migrate_file(
    tla_path: &Path,
    cfg_path: Option<&Path>,
    opts: &MigrateOptions,
) -> Result<MigrateResult, String> {
    if tla_path.extension().and_then(|e| e.to_str()) == Some("qnt") {
        return quint::migrate_quint_file(tla_path, opts);
    }
    let mut merged = parse::load_resolved_module(tla_path)?;

    let inferred_cfg = tla_path.with_extension("cfg");
    let cfg = if let Some(cp) = cfg_path {
        let s = std::fs::read_to_string(cp).map_err(|e| format!("{}: {e}", cp.display()))?;
        cfg::parse_cfg(&s)?
    } else if inferred_cfg.exists() {
        let s = std::fs::read_to_string(&inferred_cfg)
            .map_err(|e| format!("{}: {e}", inferred_cfg.display()))?;
        cfg::parse_cfg(&s)?
    } else {
        TlcConfig::default()
    };

    validate_cfg(&merged, &cfg)?;
    parse::inline_primed_arg_calls(&mut merged, &cfg);
    membership::expand_record_membership(&mut merged, &cfg);

    let mut effective_opts = opts.clone();
    if effective_opts.source_name.is_none() {
        effective_opts.source_name =
            tla_path.file_name().and_then(|n| n.to_str()).map(String::from);
    }

    Ok(infer_and_emit(&merged, &cfg, &effective_opts))
}

/// Verify explicit roots before inference can substitute default actions or omit
/// unresolved obligations. A configured operator is always invoked with no arguments.
fn validate_cfg(module: &ast::TlaModule, cfg: &TlcConfig) -> Result<(), String> {
    if let Some(post) = &cfg.postcondition {
        return Err(format!("unsupported TLC POSTCONDITION `{post}`"));
    }
    // A private builtin and a root declaration share this spelling.
    // A global replacement after flattening would also change the helper.
    for def in &module.defs {
        if let Some(name) = def.name.strip_prefix("Scoped-")
            && cfg.constants.iter().any(|c| {
                c.name == name
                    || matches!(&c.kind,cfg::AssignKind::Override(target) if target == name)
            })
        {
            return Err(format!("ambiguous configuration for scoped operator {name}"));
        }
    }
    let defined = |name: &str| module.defs.iter().any(|d| d.name == name && d.params.is_empty());
    let mut configured = false;
    let mut require = |kind: &str, name: &str| {
        configured = true;
        match module.defs.iter().find(|op| op.name == name) {
            Some(op) if op.params.is_empty() => {}
            Some(_) => {
                return Err(format!(
                    "{kind} `{name}` in .cfg requires an operator with no arguments"
                ));
            }
            None => return Err(format!("unknown {kind} operator `{name}` in .cfg")),
        }
        if let Some(target) = cfg.constants.iter().find_map(|c| match &c.kind {
            cfg::AssignKind::Override(target) if c.name == name && c.module.is_none() => {
                Some(target)
            }
            _ => None,
        }) && !defined(target)
        {
            return Err(format!("missing operator `{target}` overriding `{name}`"));
        }
        Ok(())
    };
    for (kind, op) in [
        ("SPECIFICATION", &cfg.specification),
        ("INIT", &cfg.init),
        ("NEXT", &cfg.next),
        ("VIEW", &cfg.view),
        ("SYMMETRY", &cfg.symmetry),
    ] {
        if let Some(name) = op {
            require(kind, name)?;
        }
    }
    for (kind, names) in [
        ("INVARIANT", &cfg.invariants),
        ("PROPERTY", &cfg.properties),
        ("CONSTRAINT", &cfg.constraints),
        ("ACTION_CONSTRAINT", &cfg.action_constraints),
    ] {
        for name in names {
            require(kind, name)?;
        }
    }
    if module.variables.is_empty()
        && (configured || defined("Spec") || defined("Init") || defined("Next"))
    {
        return Err("cannot migrate state checks on a variable-free module".into());
    }
    Ok(())
}

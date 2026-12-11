//! Record TLC verdicts with their provenance, then replay without Java or Examples.
//! Live comparisons can fall back to everystate. A recording must stand on its own.

use std::{collections::HashMap, path::Path};

use serde::{Deserialize, Serialize};

use crate::{Pair, answer::Answer, edits, model, parity, tla::Cache, tlc::Tlc};

#[derive(Serialize, Deserialize)]
pub struct Recorded {
    tlc: String,
    examples: String,
    answers: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    #[serde(flatten)]
    key: Key,
    answer: Answer,
}

/// A pair and the effective TLC configuration. Action composition is a JVM flag
/// rather than a config-file edit, so it needs its own field.
#[derive(Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Key {
    spock: String,
    model: String,
    tla: String,
    cfg: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    edits: String,
    #[serde(default)]
    action_composition: bool,
}

impl Key {
    pub fn new(pair: &Pair) -> Self {
        Self {
            spock: pair.spock.clone(),
            model: pair.model.clone(),
            tla: pair.tla.clone(),
            cfg: pair.cfg.clone(),
            edits: edits(pair),
            action_composition: pair.action_composition,
        }
    }
}

impl Recorded {
    pub fn load(path: &Path) -> Result<Self, String> {
        let text =
            std::fs::read_to_string(path).map_err(|err| format!("{}: {err}", path.display()))?;
        serde_json::from_str(&text).map_err(|err| format!("{}: {err}", path.display()))
    }

    /// Validate before writing or replaying. Never let a repeated entry silently
    /// choose between contradictory answers or count the same evidence twice.
    pub fn index(&self) -> Result<HashMap<&Key, &Answer>, String> {
        let mut answers = HashMap::new();
        for Entry { key, answer } in &self.answers {
            if answers.insert(key, answer).is_some() {
                return Err(format!(
                    "duplicate TLC answer for {} {} ({})",
                    key.spock, key.model, key.cfg
                ));
            }
            if let Some(reason) = parity::missing_evidence(answer) {
                return Err(format!("{}: {reason}: {}", key.cfg, answer.describe()));
            }
            if !answer.unchecked.is_empty() {
                return Err(format!("{}: TLC answer has unchecked properties", key.cfg));
            }
        }
        Ok(answers)
    }
}

pub fn record(
    selected: &[&Pair],
    examples: &Path,
    tlc: &Tlc,
    file: &Path,
    cache_dir: Option<&Path>,
) -> Result<(), String> {
    if selected.is_empty() {
        return Err("no pairs selected to record".into());
    }
    let cache = cache_dir.map(|dir| dir.join("tlc.json"));
    let mut runs = cache.as_deref().map(Cache::load).unwrap_or_default();
    let mut answers = Vec::with_capacity(selected.len());
    for pair in selected {
        let answer = runs.answer(tlc, &model(examples, pair), cache.as_deref());
        println!("TLC  {} {}: {}{}", pair.spock, pair.model, answer.describe(), edits(pair));
        answers.push(Entry { key: Key::new(pair), answer });
    }
    let recorded = Recorded { tlc: tlc.version(), examples: examples_commit(examples), answers };
    recorded.index()?;
    let text = serde_json::to_string_pretty(&recorded).map_err(|err| err.to_string())?;
    std::fs::write(file, text + "\n").map_err(|err| format!("{}: {err}", file.display()))?;
    println!("{} pairs recorded in {}", selected.len(), file.display());
    Ok(())
}

/// The tlaplus/Examples commit checked out in `examples`, or "unknown".
fn examples_commit(examples: &Path) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(examples)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_else(|| "unknown".to_owned())
}

#[test]
fn recording_round_trip_distinguishes_config_edits_and_action_composition() {
    let pair: Pair = serde_json::from_str(
        r#"{"spock":"s.spock","model":"m","tla":"S.tla","cfg":"S.cfg","action_composition":true}"#,
    )
    .unwrap();
    let answer: Answer = serde_json::from_str(r#"{"kind":"ok","distinct":2,"depth":1}"#).unwrap();
    let recorded = Recorded {
        tlc: "TLC2 test".into(),
        examples: "abc".into(),
        answers: vec![Entry { key: Key::new(&pair), answer: answer.clone() }],
    };
    let back: Recorded = serde_json::from_str(&serde_json::to_string(&recorded).unwrap()).unwrap();
    let answers = back.index().unwrap();
    assert_eq!(answers.get(&Key::new(&pair)).copied(), Some(&answer));
    for changed in [
        Pair { symmetry: false, ..pair.clone() },
        Pair { specification: Some("Other".into()), ..pair.clone() },
        Pair { properties: Some(vec!["Other".into()]), ..pair.clone() },
        Pair { action_composition: false, ..pair },
    ] {
        assert!(!answers.contains_key(&Key::new(&changed)));
    }
}

#[test]
fn every_checked_in_configuration_has_exactly_one_recorded_answer() {
    let pairs: Vec<Pair> = serde_json::from_str(include_str!("../../../specs/pairs.json")).unwrap();
    let recorded: Recorded =
        serde_json::from_str(include_str!("../../../specs/tlc_answers.json")).unwrap();
    let mut answers = recorded.index().unwrap();
    for pair in pairs {
        assert!(answers.remove(&Key::new(&pair)).is_some(), "missing or repeated {}", pair.cfg);
    }
    assert!(answers.is_empty(), "stale recorded answers");
}

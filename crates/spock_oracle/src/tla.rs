//! The TLA+ side of a pair: a spec with a config, the checkers that check it, and what they
//! printed, remembered.

use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};

use crate::answer::{Answer, Kind};

/// What TLC and everystate check: a spec with a config.
pub struct Model {
    pub tla: PathBuf,
    pub cfg: PathBuf,
    /// False to drop the config's SYMMETRY, so that the checker explores the whole state
    /// graph, as spock does for a port whose symmetry the engine doesn't apply yet.
    pub symmetry: bool,
    /// True to turn on TLA+'s action composition, `\cdot`, as Examples' CI does for the
    /// models that use it.
    pub action_composition: bool,
    /// The spec to check instead of the config's SPECIFICATION, or INIT and NEXT.
    pub specification: Option<String>,
    /// The properties to check instead of the config's PROPERTIES.
    pub properties: Option<Vec<String>>,
}

impl Model {
    /// The config to check: the model's own, or a copy in `scratch` that changes what the
    /// model says to change.
    pub fn config(&self, scratch: &Scratch) -> Result<PathBuf, String> {
        if self.symmetry && self.specification.is_none() && self.properties.is_none() {
            return Ok(self.cfg.clone());
        }
        let cfg = scratch.0.join("edited.cfg");
        std::fs::read_to_string(&self.cfg)
            .and_then(|text| std::fs::write(&cfg, self.edit(&text)))
            .map_err(|err| format!("{}: {err}", self.cfg.display()))?;
        Ok(cfg)
    }

    /// The config without its comments, its SYMMETRY if the model drops it, and its spec and
    /// properties if the model gives others, which follow it.
    fn edit(&self, cfg: &str) -> String {
        let text = without_comments(cfg);
        let mut out = String::new();
        for (keyword, statement) in statements(&text) {
            let replaced = match keyword {
                "SYMMETRY" => !self.symmetry,
                "SPECIFICATION" | "INIT" | "NEXT" => self.specification.is_some(),
                "PROPERTY" | "PROPERTIES" => self.properties.is_some(),
                _ => false,
            };
            if !replaced {
                out.push_str(statement);
            }
        }
        if let Some(spec) = &self.specification {
            out.push_str(&format!("\nSPECIFICATION {spec}\n"));
        }
        if let Some(properties) = &self.properties {
            out.push_str(&format!("\nPROPERTIES {}\n", properties.join(" ")));
        }
        out
    }
}

/// A TLA+ model checker: TLC, or everystate.
pub trait Checker {
    /// What its answer depends on besides the model: its binary, or its jar and class path.
    fn tools(&self) -> Vec<&Path>;

    /// What it prints checking the model, or why it didn't run.
    fn output(&self, model: &Model) -> Result<String, String>;

    /// Its answer, from what it printed.
    fn parse(&self, output: &str) -> Answer;
}

/// A directory for one run's files, removed when the run is done.
pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(checker: &str) -> Result<Scratch, String> {
        let name = format!("spock-oracle-{}-{checker}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        Ok(Scratch(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a checker printed, by the contents of what it depends on. The oracle reads the
/// checker's answer from it each time, so reading the output better takes no new run.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Cache {
    runs: HashMap<String, String>,
}

impl Cache {
    pub fn load(path: &Path) -> Cache {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Writes the answers, with those another run saved since this one loaded, so that runs
    /// side by side keep each other's answers.
    fn save(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut all = Cache::load(path);
        all.runs.extend(self.runs.iter().map(|(k, out)| (k.clone(), out.clone())));
        if let Ok(text) = serde_json::to_string_pretty(&all) {
            let _ = std::fs::write(path, text);
        }
    }

    /// The checker's answer for the model, from what it printed before if the cache has that.
    /// A run without a verdict, which the checker didn't finish, isn't kept.
    pub fn answer(&mut self, checker: &dyn Checker, model: &Model, path: Option<&Path>) -> Answer {
        // A disabled cache should neither read the model's dependencies nor reuse a run.
        let key = path.and_then(|_| key(checker, model));
        if let Some(output) = key.as_ref().and_then(|k| self.runs.get(k)) {
            return checker.parse(output);
        }
        let output = match checker.output(model) {
            Ok(output) => output,
            Err(why) => return Answer::not_run(why),
        };
        let answer = checker.parse(&output);
        // Merging and rewriting the entire cache on every hit is quadratic in the suite size.
        if let (Some(path), Some(key)) = (path, key)
            && !matches!(answer.kind, Kind::NotRun)
        {
            self.runs.insert(key, output);
            self.save(path);
        }
        answer
    }
}

/// What a checker's answer depends on: the modules and configs next to the spec, the config,
/// whether its symmetry is kept and action composition on, the spec and properties checked
/// instead of the config's, and the checker's own files.
fn key(checker: &dyn Checker, model: &Model) -> Option<String> {
    let mut hasher = DefaultHasher::new();
    model.tla.hash(&mut hasher);
    model.cfg.hash(&mut hasher);
    std::fs::read(&model.cfg).ok()?.hash(&mut hasher);
    if !model.symmetry {
        "without symmetry".hash(&mut hasher);
    }
    if model.action_composition {
        "with action composition".hash(&mut hasher);
    }
    if let Some(spec) = &model.specification {
        ("with the spec", spec).hash(&mut hasher);
    }
    if let Some(properties) = &model.properties {
        ("with the properties", properties).hash(&mut hasher);
    }
    hash_modules(model.tla.parent()?, &mut hasher)?;
    for tool in checker.tools() {
        tool.hash(&mut hasher);
        let meta = std::fs::metadata(tool).ok()?;
        if meta.is_dir() {
            // A class path directory's timestamp misses edits to existing library modules.
            hash_modules(tool, &mut hasher)?;
        } else {
            meta.len().hash(&mut hasher);
            meta.modified().ok()?.hash(&mut hasher);
        }
    }
    Some(format!("{:016x}", hasher.finish()))
}

/// Hash the modules, configs and Java overrides in a lookup directory. Never use a
/// partial directory listing as a cache key.
fn hash_modules(dir: &Path, hasher: &mut impl Hasher) -> Option<()> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).ok()? {
        let path = entry.ok()?.path();
        if path.extension().is_some_and(|ext| ext == "tla" || ext == "cfg" || ext == "class") {
            files.push(path);
        }
    }
    files.sort();
    for file in files {
        file.hash(hasher);
        std::fs::read(file).ok()?.hash(hasher);
    }
    Some(())
}

/// The words that start a statement of a TLC config.
const KEYWORDS: [&str; 18] = [
    "CONSTANT",
    "CONSTANTS",
    "INIT",
    "NEXT",
    "SPECIFICATION",
    "INVARIANT",
    "INVARIANTS",
    "PROPERTY",
    "PROPERTIES",
    "CONSTRAINT",
    "CONSTRAINTS",
    "ACTION_CONSTRAINT",
    "ACTION_CONSTRAINTS",
    "SYMMETRY",
    "VIEW",
    "CHECK_DEADLOCK",
    "POSTCONDITION",
    "ALIAS",
];

/// A comment-free TLC config cut into its statements, each a keyword and its text up to the
/// next keyword. What comes before the first has the keyword "".
fn statements(text: &str) -> Vec<(&str, &str)> {
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut starts: Vec<(usize, &str)> = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let len = rest.find(|c: char| !is_name(c)).unwrap_or(rest.len());
        if len == 0 {
            at += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        }
        if let Some(keyword) = KEYWORDS.iter().find(|k| **k == &rest[..len]) {
            starts.push((at, keyword));
        }
        at += len;
    }
    let mut out = vec![("", &text[..starts.first().map_or(text.len(), |s| s.0)])];
    for (i, (start, keyword)) in starts.iter().enumerate() {
        let end = starts.get(i + 1).map_or(text.len(), |s| s.0);
        out.push((*keyword, &text[*start..end]));
    }
    out
}

/// A TLC config without `\*` and `(* *)` comments, which may nest.
fn without_comments(cfg: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    let mut chars = cfg.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek()) {
            ('(', Some('*')) => {
                chars.next();
                depth += 1;
            }
            ('*', Some(')')) if depth > 0 => {
                chars.next();
                depth -= 1;
            }
            ('\\', Some('*')) if depth == 0 => while chars.next_if(|&c| c != '\n').is_some() {},
            _ if depth > 0 => {}
            _ => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(symmetry: bool) -> Model {
        Model {
            tla: PathBuf::from("M.tla"),
            cfg: PathBuf::from("M.cfg"),
            symmetry,
            action_composition: false,
            specification: None,
            properties: None,
        }
    }

    #[test]
    fn drops_a_configs_symmetry() {
        let cfg = "SPECIFICATION Spec \\* the spec\nSYMMETRY\n  Perms (* by (* nested *) *)\n\
            INVARIANT TypeOK\nCONSTANT SYMMETRYish = 1\n";
        assert_eq!(
            model(false).edit(cfg),
            "SPECIFICATION Spec \nINVARIANT TypeOK\nCONSTANT SYMMETRYish = 1\n"
        );
    }

    #[test]
    fn checks_another_spec_and_other_properties() {
        let cfg = "CONSTANTS\n  Node = {n1, n2}\nSPECIFICATION\n    WriteFairSpec\n\
            INVARIANTS TypeOK\nPROPERTIES\n    Convergence \\* or AllCommit\n    AC5\n\
            CONSTRAINT Constraint\n";
        let edited = Model {
            specification: Some("InsufficientlyFairSpecA".into()),
            properties: Some(vec!["AllCommit".into()]),
            ..model(true)
        };
        assert_eq!(
            edited.edit(cfg),
            "CONSTANTS\n  Node = {n1, n2}\nINVARIANTS TypeOK\nCONSTRAINT Constraint\n\
            \nSPECIFICATION InsufficientlyFairSpecA\n\nPROPERTIES AllCommit\n"
        );
    }

    /// A checker that can't run, so that an answer can only come from the cache.
    struct Absent {
        tool: PathBuf,
    }

    impl Checker for Absent {
        fn tools(&self) -> Vec<&Path> {
            vec![&self.tool]
        }

        fn output(&self, _: &Model) -> Result<String, String> {
            Err("absent".into())
        }

        fn parse(&self, output: &str) -> Answer {
            crate::tlc::parse(output)
        }
    }

    #[test]
    fn editing_a_class_path_module_invalidates_the_answer() {
        let scratch = Scratch::new("class-path").unwrap();
        let dir = scratch.path();
        let library = dir.join("library");
        std::fs::create_dir(&library).unwrap();
        let checker = Absent { tool: library.clone() };
        let model = Model { tla: dir.join("M.tla"), cfg: dir.join("M.cfg"), ..model(true) };
        std::fs::write(&model.tla, "---- MODULE M ----\nEXTENDS Aux\n====\n").unwrap();
        std::fs::write(&model.cfg, "SPECIFICATION Spec\n").unwrap();
        let aux = library.join("Aux.tla");
        std::fs::write(&aux, "---- MODULE Aux ----\nGood == TRUE \n====\n").unwrap();
        let first = key(&checker, &model).unwrap();
        // Overwriting a file leaves its containing directory's modification time unchanged.
        std::fs::write(&aux, "---- MODULE Aux ----\nGood == FALSE\n====\n").unwrap();
        assert_ne!(first, key(&checker, &model).unwrap());
    }

    #[test]
    fn the_cache_reads_what_a_checker_printed_again() {
        let dir = std::env::temp_dir().join(format!("spock-oracle-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("M.tla"), "---- MODULE M ----\n====\n").unwrap();
        std::fs::write(dir.join("M.cfg"), "SPECIFICATION Spec\n").unwrap();
        std::fs::write(dir.join("checker"), "").unwrap();
        let checker = Absent { tool: dir.join("checker") };
        let model = Model { tla: dir.join("M.tla"), cfg: dir.join("M.cfg"), ..model(true) };
        let mut cache = Cache::default();
        let file = dir.join("answers.json");
        assert_eq!(cache.answer(&checker, &model, Some(&file)).kind, Kind::NotRun);
        let printed =
            "Error: Action property line 3, col 1 to line 3, col 9 of module M is violated.";
        cache.runs.insert(key(&checker, &model).unwrap(), printed.into());
        assert_eq!(cache.answer(&checker, &model, None).kind, Kind::NotRun);
        let answer = cache.answer(&checker, &model, Some(&file));
        assert!(!file.exists(), "a hit must not write the cache");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!((answer.kind, answer.name), (Kind::StepProperty, None));
    }
}

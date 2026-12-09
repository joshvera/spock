//! The checker and the lowering, in one pass over a file and one of its models.

use std::collections::{HashMap, HashSet};

use spock_ir::{self as ir, ActionId, ConstId, FnId, LocalId, Ty, Type, TypeDefKind, TypeId};
use spock_syntax::{
    Diagnostic, Disk, Files, SourceRoot, Span,
    ast::{
        self, BinaryOp, Expr, ExprKind, FnItem, FnKind, Item, PatternKind, Quant, Stmt, TypeExpr,
        TypeExprKind,
    },
};

type R<T> = Result<T, Diagnostic>;

fn err<T>(span: Span, message: impl Into<String>) -> R<T> {
    Err(Diagnostic::new(span, message))
}

/// What encloses a part of a temporal formula: nothing, or `always`, `eventually` or
/// `leads_to`, through any `!`, `&&`, `||`, `==>` and quantifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Around {
    Nothing,
    Operator,
}

/// A step predicate is TLA+'s `[A]_state` under `always` and `<<A>>_state` under `eventually`
/// (RFD0001), so under neither it means nothing, as TLA+'s level check says too.
fn step_predicate(span: Span, around: Around) -> R<()> {
    match around {
        Around::Operator => Ok(()),
        Around::Nothing => err(
            span,
            "a step predicate in a temporal formula needs `always` or `eventually` around it, \
             as TLA+'s `[][A]_v` and `<><<A>>_v`",
        ),
    }
}

mod bitvec;
mod branching;
mod derived;
mod history;
mod make;
mod nat;
mod probability;
mod refine;

/// Lowers `model` (or the file's only model) and everything it uses to a program, or gives
/// the errors it finds, in the order they are written: one for each constant, function and
/// action with an error in its value or body, or else the first error of the file. The modules
/// `file` uses are read from disk, under the root [`SourceRoot::infer`] finds for `path`.
pub fn lower(
    file: &ast::File,
    path: &str,
    model: Option<&str>,
) -> Result<ir::Program, Vec<Diagnostic>> {
    lower_with_expect(file, path, model).map(|loaded| loaded.program)
}

/// As [`lower`], and also returns what the model's `expect` setting expects of it.
pub fn lower_with_expect(
    file: &ast::File,
    path: &str,
    model: Option<&str>,
) -> Result<crate::Loaded, Vec<Diagnostic>> {
    let root = SourceRoot::infer(path);
    lower_graph(file, &Origin { path, root: &root, files: &Disk }, model, false)
}

/// As [`lower_with_expect`], reading modules through `files` under
/// [`SourceRoot::infer`]. Use [`crate::load_entry`] to supply an explicit root.
pub fn lower_with_expect_files(
    file: &ast::File,
    path: &str,
    model: Option<&str>,
    files: &dyn Files,
) -> Result<crate::Loaded, Vec<Diagnostic>> {
    let root = SourceRoot::infer(path);
    lower_graph(file, &Origin { path, root: &root, files }, model, false)
}

/// As [`lower`], allowing unbound `type T;` and `const C: Ty;` declarations to stay abstract
/// for `spock prove` and `spock check --symbolic` (RFD0009).
pub fn lower_abstract(
    file: &ast::File,
    path: &str,
    model: Option<&str>,
) -> Result<ir::Program, Vec<Diagnostic>> {
    lower_with_expect_abstract(file, path, model).map(|loaded| loaded.program)
}

/// As [`lower_abstract`], and also returns what the model's `expect` setting expects of it.
pub fn lower_with_expect_abstract(
    file: &ast::File,
    path: &str,
    model: Option<&str>,
) -> Result<crate::Loaded, Vec<Diagnostic>> {
    let root = SourceRoot::infer(path);
    lower_graph(file, &Origin { path, root: &root, files: &Disk }, model, true)
}

/// Where the file lowered is, and where the modules it uses are found (RFD0020).
pub(crate) struct Origin<'a> {
    /// The file's path, as diagnostics name it.
    pub path: &'a str,
    /// Where every `use` of the source graph names its module from.
    pub root: &'a SourceRoot,
    pub files: &'a dyn Files,
}

/// Lowers `file`, at `origin`, and the modules it uses, with abstract types and constants left
/// abstract when `allow_abstract`.
pub(crate) fn lower_graph(
    file: &ast::File,
    origin: &Origin<'_>,
    model: Option<&str>,
    allow_abstract: bool,
) -> Result<crate::Loaded, Vec<Diagnostic>> {
    lower_files(file, origin, model, allow_abstract).map_err(|errors| {
        // A diagnostic without a file points into the file checked.
        errors
            .into_iter()
            .map(|mut d| {
                if d.file.as_deref() == Some(origin.path) {
                    d.file = None;
                }
                d
            })
            .collect()
    })
}

/// Typechecks `file` and the modules it uses without a model. Abstract types and constants
/// stay unbound. This is not a check: there is no state space, and a missing model is not an
/// error. A failure is a syntax, import or declaration error, in source order.
pub(crate) fn lower_declarations(
    file: &ast::File,
    origin: &Origin<'_>,
) -> Result<ir::Program, Vec<Diagnostic>> {
    lower_prepared(file, origin, None, true).map(|loaded| loaded.program)
}

fn lower_files(
    file: &ast::File,
    origin: &Origin<'_>,
    model: Option<&str>,
    allow_abstract: bool,
) -> Result<crate::Loaded, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let model = resolve_model(file, model).map_err(one)?;
    lower_prepared(file, origin, Some(model), allow_abstract)
}

fn lower_prepared(
    file: &ast::File,
    origin: &Origin<'_>,
    model: Option<ResolvedModel<'_>>,
    allow_abstract: bool,
) -> Result<crate::Loaded, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let checking_model = model.is_some();
    let symmetry_site = model.as_ref().map(|model| SymmetrySite::of(file, model));
    let graph =
        crate::files::read_graph(file, origin.path, origin.root, origin.files).map_err(one)?;
    let units = units(file, origin.path, &graph).map_err(one)?;
    let mut files: Vec<String> = Vec::new();
    for unit in &units {
        if !files.contains(&unit.path) {
            files.push(unit.path.clone());
        }
    }
    let mut program = ir::Program::default();
    program.files = files;
    let mut lowerer = Lowerer {
        units,
        cur: 0,
        model,
        allow_abstract,
        program,
        expect: crate::Expect::Ok,
        specs: HashMap::new(),
        types: HashMap::new(),
        alias_stack: HashSet::new(),
        alias_tys: HashMap::new(),
        ctors: HashMap::new(),
        consts: HashMap::new(),
        const_items: HashMap::new(),
        const_order: Vec::new(),
        const_typed: HashSet::new(),
        const_stack: Vec::new(),
        atoms: HashMap::new(),
        callables: HashMap::new(),
        options: HashMap::new(),
        option_inner: HashMap::new(),
        sibling_tys: HashMap::new(),
        bound_consts: Vec::new(),
        closures: 0,
        steps_to: HashMap::new(),
        depth: 0,
        derived: Vec::new(),
    };
    lowerer.run()?;
    let program = &mut lowerer.program;
    // A library has no model to validate. Checking one still rejects a probability shape the
    // engine would refuse, before the constant order the engine evaluates.
    if checking_model && let Err(message) = program.probability_model() {
        let span = program.model.span;
        let mut diagnostic = Diagnostic::new(Span { lo: span.lo, hi: span.hi }, message);
        if let Some(path) = program.files.get(span.file as usize) {
            diagnostic = diagnostic.in_file(path);
        }
        return Err(one(diagnostic));
    }
    crate::order::order_consts(program).map_err(one)?;
    if checking_model && let Err(invalid) = program.validate() {
        let file = program.files.get(invalid.span.file as usize).cloned().unwrap_or_default();
        let span = Span { lo: invalid.span.lo, hi: invalid.span.hi };
        let d = Diagnostic::new(span, format!("internal error: {invalid}")).in_file(&file);
        return Err(vec![d]);
    }
    let warnings =
        symmetry_site.map(|site| site.warnings(&lowerer.program)).unwrap_or_default();
    Ok(crate::Loaded { program: lowerer.program, expect: lowerer.expect, warnings })
}

/// Where a model sets `symmetry`, and the file's other models that check without one, for
/// the errors of [`crate::symmetry::breakers`].
struct SymmetrySite {
    model: String,
    span: Option<Span>,
    plain: Vec<String>,
}

impl SymmetrySite {
    fn of(file: &ast::File, model: &ResolvedModel) -> SymmetrySite {
        let span = symmetry_entry(&model.entries);
        let plain = file
            .items
            .iter()
            .filter_map(|item| match item {
                Item::Model(m) if m.name.text != model.name.text => Some(m.name.text.as_str()),
                _ => None,
            })
            .filter(|name| {
                resolve_model(file, Some(name))
                    .is_ok_and(|other| symmetry_entry(&other.entries).is_none())
            })
            .map(str::to_string)
            .collect();
        SymmetrySite { model: model.name.text.clone(), span, plain }
    }

    /// A warning for each `choose` the search runs that may break the model's symmetry.
    fn warnings(&self, program: &ir::Program) -> Vec<crate::Warning> {
        let breakers = crate::symmetry::breakers(program, &program.model.symmetry);
        breakers.iter().map(|b| self.warning(program, b)).collect()
    }

    fn warning(&self, program: &ir::Program, b: &crate::symmetry::Breaker) -> crate::Warning {
        let mut names: Vec<&str> = b.types.iter().map(|t| program.def(*t).name.as_str()).collect();
        names.sort();
        let ty = &match names.as_slice() {
            [one] => one.to_string(),
            [init @ .., last] => format!("{} and {last}", init.join(", ")),
            [] => String::new(),
        };
        let any_ty = names.join(" or ");
        let message = format!(
            "symmetry over {ty} may be unsound: `choose` picks the least match in spock's \
             order, which compares {ty}'s atoms, so if several values can match, renaming \
             the atoms changes which one it picks and the reduced search can miss states"
        );
        let span = Span { lo: b.span.lo, hi: b.span.hi };
        let mut d =
            Diagnostic::new(span, message).warning().in_file(&program.files[b.span.file as usize]);
        if let Some(at) = self.span
            && program.files.first().is_some_and(|main| d.file.as_deref() == Some(main))
        {
            d = d.note(at, format!("model {} declares the symmetry here", self.model));
        }
        let fix = format!(
            "make the condition pin one value (`x == e`), pick by a value that holds no {any_ty}, \
             or make the pick an input (`any x in S` in an action); else remove {ty} from \
             `symmetry`"
        );
        let verify = match self.plain.as_slice() {
            [] => format!(
                "add a sibling model without the symmetry, \
                 `model {0}_plain {{ ..{0}; symmetry = []; }}`, and check that it gives the \
                 same answer",
                self.model
            ),
            names => format!(
                "model {} checks this spec without a symmetry; check that it gives the same \
                 answer",
                names.join(", model ")
            ),
        };
        let diagnostic =
            d.note(span, format!("fix: {fix}")).note(span, format!("verify: {verify}"));
        crate::Warning { code: "symmetry-choose", diagnostic, fix, verify }
    }
}

/// The span of a non-empty `symmetry = [..];` among a model's entries.
fn symmetry_entry(entries: &[&ast::ModelEntry]) -> Option<Span> {
    entries.iter().find_map(|entry| match entry {
        ast::ModelEntry::Set { key, value, span } if key.text == "symmetry" => match &value.kind {
            ExprKind::Seq(items) if items.is_empty() => None,
            _ => Some(*span),
        },
        _ => None,
    })
}

/// A file the check reads, once for each `use` of it, with the names it's used under.
struct Unit<'a> {
    file: &'a ast::File,
    path: String,
    /// Its index in [`ir::Program::files`], for spans.
    index: u32,
    /// What its items' names start with: nothing for the file checked, `consensus::` for the
    /// file `use consensus` reads, `consensus::other::` for one that file uses.
    prefix: String,
    /// The `use` that reads it, and the unit that has the `use`, where its givens are lowered.
    used: Option<(&'a ast::UseItem, usize)>,
    /// The names of its `use`s, and their units.
    uses: HashMap<String, usize>,
}

/// The file checked, and a unit for each `use`, in its file and in the files it uses.
fn units<'a>(
    file: &'a ast::File,
    path: &str,
    graph: &'a crate::files::Graph<'_>,
) -> R<Vec<Unit<'a>>> {
    let mut paths = vec![path.to_owned()];
    let mut units = vec![Unit {
        file,
        path: path.to_owned(),
        index: 0,
        prefix: String::new(),
        used: None,
        uses: HashMap::new(),
    }];
    let mut next = 0;
    while next < units.len() {
        let parent = next;
        next += 1;
        let (parent_file, parent_path) = (units[parent].file, units[parent].path.clone());
        for u in crate::files::uses(parent_file) {
            let name = u.name();
            if units[parent].uses.contains_key(&name.text) {
                return Err(Diagnostic::new(
                    name.span,
                    format!("this file uses a file as {} twice; name one `as` another", name.text),
                )
                .in_file(&parent_path));
            }
            let Some(source) = graph.used(u) else {
                let module = u.module.text();
                return Err(Diagnostic::new(
                    u.module.span,
                    format!("internal error: `use {module}` wasn't read with the file using it"),
                )
                .in_file(&parent_path));
            };
            let used_path = source.path.clone();
            let index = match paths.iter().position(|p| *p == used_path) {
                Some(i) => i,
                None => {
                    paths.push(used_path.clone());
                    paths.len() - 1
                }
            };
            let prefix = format!("{}{}::", units[parent].prefix, name.text);
            let child = units.len();
            units[parent].uses.insert(name.text.clone(), child);
            units.push(Unit {
                file: &source.file,
                path: used_path,
                index: index as u32,
                prefix,
                used: Some((u, parent)),
                uses: HashMap::new(),
            });
        }
    }
    Ok(units)
}

/// The model being lowered, with any `..base;` entries merged from its ancestors.
struct ResolvedModel<'a> {
    name: &'a ast::Ident,
    span: Span,
    entries: Vec<&'a ast::ModelEntry>,
}

/// The model named, or the file's only one, with any `..base;` chain resolved so a child's
/// entries override its base's.
fn resolve_model<'a>(file: &'a ast::File, model: Option<&str>) -> R<ResolvedModel<'a>> {
    let models: Vec<&ast::ModelItem> = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Model(m) => Some(m),
            _ => None,
        })
        .collect();
    let mut names = HashSet::new();
    for m in &models {
        if !names.insert(m.name.text.as_str()) {
            return err(m.name.span, format!("model {} is declared twice", m.name.text));
        }
    }
    let target = choose_model(&models, model)?;
    // Walk `..base;` links from child to root, stopping on a cycle.
    let mut chain = vec![target];
    let mut cur = target;
    while let Some(base) = &cur.base {
        let Some(&parent) = models.iter().find(|m| m.name.text == base.text) else {
            return err(base.span, format!("there's no model named {}", base.text));
        };
        if chain.iter().any(|m| m.name.text == parent.name.text) {
            let names: Vec<&str> = chain
                .iter()
                .map(|m| m.name.text.as_str())
                .chain(std::iter::once(parent.name.text.as_str()))
                .collect();
            return err(
                base.span,
                format!("models can't inherit in a cycle: {}", names.join(" -> ")),
            );
        }
        chain.push(parent);
        cur = parent;
    }
    chain.reverse();
    let mut entries: Vec<&'a ast::ModelEntry> = Vec::new();
    let mut slots: HashMap<ModelKey<'a>, usize> = HashMap::new();
    for item in chain {
        let mut own = HashSet::new();
        for entry in &item.entries {
            let key = ModelKey::of(entry);
            if !own.insert(key) {
                return Err(duplicate_model_entry(entry));
            }
        }
        // A child's `spec = ..;` replaces any inherited `init`, `next` and `fairness`.
        if own.contains(&ModelKey::Spec) {
            for k in ["init", "next", "fairness"] {
                if !own.contains(&ModelKey::Set(k))
                    && let Some(pos) = slots.remove(&ModelKey::Set(k))
                {
                    entries.remove(pos);
                    for v in slots.values_mut() {
                        if *v > pos {
                            *v -= 1;
                        }
                    }
                }
            }
        }
        for entry in &item.entries {
            let key = ModelKey::of(entry);
            if let Some(&pos) = slots.get(&key) {
                entries[pos] = entry;
            } else {
                slots.insert(key, entries.len());
                entries.push(entry);
            }
        }
    }
    Ok(ResolvedModel { name: &target.name, span: target.span, entries })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ModelKey<'a> {
    Atoms(&'a str),
    Const(&'a str),
    Set(&'a str),
    Spec,
    Refines,
}

impl<'a> ModelKey<'a> {
    fn of(entry: &'a ast::ModelEntry) -> Self {
        match entry {
            ast::ModelEntry::Atoms { ty, .. } => Self::Atoms(&ty.text),
            ast::ModelEntry::Const { name, .. } => Self::Const(&name.text),
            ast::ModelEntry::Set { key, .. } => Self::Set(&key.text),
            ast::ModelEntry::Spec { .. } => Self::Spec,
            ast::ModelEntry::Refines { .. } => Self::Refines,
        }
    }
}

fn duplicate_model_entry(entry: &ast::ModelEntry) -> Diagnostic {
    match entry {
        ast::ModelEntry::Atoms { ty, .. } => {
            Diagnostic::new(ty.span, format!("the model gives {} atoms twice", ty.text))
        }
        ast::ModelEntry::Const { name, .. } => {
            Diagnostic::new(name.span, format!("the model gives {} twice", name.text))
        }
        ast::ModelEntry::Set { key, .. } => {
            Diagnostic::new(key.span, format!("{} is set twice", key.text))
        }
        ast::ModelEntry::Spec { span, .. } => Diagnostic::new(*span, "spec is set twice"),
        ast::ModelEntry::Refines { span, .. } => Diagnostic::new(*span, "refines is set twice"),
    }
}

/// The model named, or the file's only one.
fn choose_model<'a>(models: &[&'a ast::ModelItem], model: Option<&str>) -> R<&'a ast::ModelItem> {
    match (model, models) {
        (Some(name), _) => match models.iter().find(|m| m.name.text == name) {
            Some(m) => Ok(*m),
            None => {
                let names: Vec<&str> = models.iter().map(|m| m.name.text.as_str()).collect();
                err(
                    Span::default(),
                    format!("no model named {name}; the models are {}", names.join(", ")),
                )
            }
        },
        (None, [one]) => Ok(*one),
        (None, []) => err(Span::default(), "this file has no model"),
        (None, many) => {
            let names: Vec<&str> = many.iter().map(|m| m.name.text.as_str()).collect();
            err(
                many[1].span,
                format!(
                    "this file has several models; choose one with --model: {}",
                    names.join(", ")
                ),
            )
        }
    }
}

#[derive(Clone, Copy)]
enum TypeName<'a> {
    Def(TypeId),
    /// A type alias, or a type a `use` gives, with the unit whose names its target means.
    Alias(&'a TypeExpr, usize),
}

#[derive(Clone)]
enum Callable<'a> {
    /// `params` includes `self`'s type first for a method.
    Fn {
        id: FnId,
        params: Vec<Ty>,
        ret: Ty,
    },
    Action {
        id: ActionId,
        params: Vec<Ty>,
        ret: Ty,
    },
    /// A function to `Temporal` or `Fairness`: lowered where a model uses it, with the names
    /// of its unit.
    Formula {
        item: &'a FnItem,
        fairness: bool,
        unit: usize,
    },
}

struct Lowerer<'a> {
    units: Vec<Unit<'a>>,
    /// The unit being lowered, whose names unqualified names mean.
    cur: usize,
    /// None when checking declarations only: a library has no model, and authoring still
    /// typechecks what is written (RFD0023). Checking a model always has one.
    model: Option<ResolvedModel<'a>>,
    allow_abstract: bool,
    program: ir::Program,
    expect: crate::Expect,
    /// Every unit's specs, by qualified name, with their units.
    specs: HashMap<String, (&'a ast::SpecItem, usize)>,
    /// Types, constants, constructors and callables are by qualified name: `State`,
    /// `consensus::State`.
    types: HashMap<String, TypeName<'a>>,
    alias_stack: HashSet<String>,
    /// What each alias names, lowered once: a range's bounds are new constants each time
    /// they're lowered, and `Option<Node>` must be one type wherever it's written.
    alias_tys: HashMap<String, Ty>,
    /// Constructor names and the variants that have them.
    ctors: HashMap<String, Vec<(TypeId, u32)>>,
    consts: HashMap<String, (ConstId, Ty)>,
    const_items: HashMap<String, ConstDef<'a>>,
    /// The constants in the order of their ids.
    const_order: Vec<ConstDef<'a>>,
    const_typed: HashSet<String>,
    const_stack: Vec<String>,
    /// The model's atoms.
    atoms: HashMap<String, Vec<(TypeId, u32)>>,
    /// `f` for a free function, `State::f` for a method.
    callables: HashMap<String, Callable<'a>>,
    options: HashMap<Ty, TypeId>,
    option_inner: HashMap<TypeId, Ty>,
    /// Memoized Nat-to-Int widening for sibling inference, including deep container types.
    sibling_tys: HashMap<Ty, Ty>,
    /// Canonical range bound constants, keyed by span-stripped `(locals, value)` so identical
    /// inline ranges (`0..=2`, `0..N`, ...) share a single `Ty` and `Option<0..=2>` gets one
    /// canonical variant `TypeId` everywhere.
    bound_consts: Vec<(Vec<ir::Local>, ir::Expr, ConstId)>,
    closures: u32,
    /// The action made for each action that `steps_to` or a refinement asks about, which
    /// steps to a given state (`make.rs`).
    steps_to: HashMap<ActionId, ActionId>,
    /// Current expression/step recursion depth, bounded by `MAX_EXPR_DEPTH`.
    depth: usize,
    /// The structs' derived fields (F0012), until they go into [`ir::Derived`].
    derived: Vec<ir::DerivedField>,
}

#[cfg(target_arch = "wasm32")]
const MAX_EXPR_DEPTH: usize = 512;
#[cfg(not(target_arch = "wasm32"))]
const MAX_EXPR_DEPTH: usize = 12_000;

#[cfg(target_arch = "wasm32")]
const COST_EXPR: usize = 5;
#[cfg(not(target_arch = "wasm32"))]
const COST_EXPR: usize = 1;

const COST_STEP_STMT: usize = 1;

const COST_ELIF: usize = 1;

const COST_CHAIN: usize = 1;

/// What a bound `any` outside a step is told: it is a choice of steps, not "there is"
/// (RFD0019).
const ANY_IS_A_CHOICE: &str =
    "`any` chooses steps, in an action; for a Boolean quantifier write `exists x: T { .. }`";

fn too_deep_message() -> String {
    too_deep_kind("expression")
}

fn too_deep_kind(what: &str) -> String {
    #[cfg(target_arch = "wasm32")]
    {
        format!(
            "{what} is nested deeper than {MAX_EXPR_DEPTH} levels \
             (the wasm build's limit, with nested calls, blocks, and lists counting as several; \
             installed `spock` allows 12,000)"
        )
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        format!("{what} is nested deeper than {MAX_EXPR_DEPTH} levels")
    }
}

/// What a body is: what it may contain and what `self` is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ctx {
    Fn,
    Action,
    /// A constant's value; a model's may name atoms.
    Const {
        model: bool,
    },
    /// The binders of a temporal property or a fairness.
    Formula,
}

/// A call of an action, lowered: `self.step(p)`, `State::step(s, p)`.
struct ActionCall {
    action: ActionId,
    /// The arguments, `self` first for a method.
    args: Vec<ir::Expr>,
    /// The types the action takes them as.
    params: Vec<Ty>,
    /// The state its steps reach: what the action returns.
    state: Ty,
}

/// A declared constant: its item, in `unit`, and its value (when bound), in `value_unit`, which
/// is another unit's when a `use` gives it.
#[derive(Clone, Copy)]
struct ConstDef<'a> {
    item: &'a ast::ConstItem,
    unit: usize,
    value: Option<&'a Expr>,
    value_unit: usize,
    /// Whether the model gave the value, which may then name atoms.
    from_model: bool,
}

struct Body {
    locals: Vec<ir::Local>,
    scopes: Vec<Vec<(String, LocalId)>>,
    has_self: bool,
    /// The type of the `impl` the body is in, which `Self` names.
    owner: Option<Ty>,
    ctx: Ctx,
    /// The file the body is in, for its locals' spans.
    file: u32,
}

impl Body {
    fn bind(&mut self, name: &str, ty: Ty, span: Span) -> LocalId {
        let id = LocalId(self.locals.len() as u32);
        let span = ir::Span { file: self.file, lo: span.lo, hi: span.hi };
        self.locals.push(ir::Local { name: name.to_owned(), ty, span });
        self.scopes.last_mut().expect("a scope").push((name.to_owned(), id));
        id
    }

    fn lookup(&self, name: &str) -> Option<LocalId> {
        self.scopes
            .iter()
            .rev()
            .flat_map(|s| s.iter().rev())
            .find(|(n, _)| n == name)
            .map(|(_, id)| *id)
    }

    fn ty(&self, id: LocalId) -> Ty {
        self.locals[id.index()].ty
    }

    fn enter(&mut self) {
        self.scopes.push(Vec::new());
    }

    fn leave(&mut self) {
        self.scopes.pop();
    }
}

const SETTINGS: &[&str] = &[
    "init",
    "next",
    "assumptions",
    "invariants",
    "inductive",
    "step_properties",
    "constraints",
    "step_constraints",
    "properties",
    "fairness",
    "symmetry",
    "view",
    "deadlock",
    "terminal",
    "hidden",
    "inputs",
    "environment",
    "log",
    "expect",
];

impl<'a> Lowerer<'a> {
    // Units and names.

    fn unit(&self) -> &Unit<'a> {
        &self.units[self.cur]
    }

    fn model_has_inductive(&self) -> bool {
        self.model.as_ref().is_some_and(|model| {
            model
                .entries
                .iter()
                .any(|e| matches!(e, ast::ModelEntry::Set { key, .. } if key.text == "inductive"))
        })
    }

    /// The model this check is lowering. Declaration-only checking has none; a caller that
    /// reaches a model-shaped error without one has mixed the two modes.
    fn require_model(&self) -> R<&ResolvedModel<'a>> {
        match &self.model {
            Some(model) => Ok(model),
            None => err(Span::default(), "internal error: this check has no model"),
        }
    }

    /// Runs `f` with `unit`'s names, and says that its error is in `unit`'s file.
    fn in_unit<T>(&mut self, unit: usize, f: impl FnOnce(&mut Self) -> R<T>) -> R<T> {
        let outer = std::mem::replace(&mut self.cur, unit);
        let result = f(self);
        self.cur = outer;
        result.map_err(|d| d.in_file(&self.units[unit].path))
    }

    /// `name` declared in the current unit, qualified.
    fn q(&self, name: &str) -> String {
        format!("{}{}", self.unit().prefix, name)
    }

    /// The unit a path's leading names of `use`s lead to, from the current unit, and the rest
    /// of the path: `consensus::State` is `State` in the unit of `use consensus`.
    fn scoped<'p>(&self, path: &'p ast::Path) -> (usize, &'p [ast::Ident]) {
        let mut unit = self.cur;
        let mut rest = path.segments.as_slice();
        while rest.len() > 1
            && let Some(&child) = self.units[unit].uses.get(&rest[0].text)
        {
            unit = child;
            rest = &rest[1..];
        }
        (unit, rest)
    }

    /// The qualified name a path means.
    fn qualify(&self, path: &ast::Path) -> String {
        let (unit, rest) = self.scoped(path);
        let text: Vec<&str> = rest.iter().map(|s| s.text.as_str()).collect();
        format!("{}{}", self.units[unit].prefix, text.join("::"))
    }

    fn sp(&self, span: Span) -> ir::Span {
        ir::Span { file: self.unit().index, lo: span.lo, hi: span.hi }
    }

    /// An empty body in the current unit.
    fn body(&self, ctx: Ctx) -> Body {
        Body {
            locals: Vec::new(),
            scopes: vec![Vec::new()],
            has_self: false,
            owner: None,
            ctx,
            file: self.unit().index,
        }
    }

    /// The passes, in order. Each constant's value, and each function's and action's body, is
    /// lowered on its own, so an error in one doesn't hide those in others.
    fn run(&mut self) -> Result<(), Vec<Diagnostic>> {
        let one = |d: Diagnostic| vec![d];
        self.declare_types().map_err(one)?;
        self.declare_consts().map_err(one)?;
        self.check_givens().map_err(one)?;
        self.define_types().map_err(one)?;
        // A constant's value may call functions, so their signatures come first.
        self.declare_callables().map_err(one)?;
        self.declare_derived().map_err(one)?;
        self.declare_specs().map_err(one)?;
        let mut errors = self.define_consts();
        errors.extend(self.define_callables());
        if !errors.is_empty() {
            let files = &self.program.files;
            errors.sort_by_key(|d| {
                let file = d.file.as_ref().and_then(|f| files.iter().position(|p| p == f));
                (file.unwrap_or(0), d.span.lo, d.span.hi)
            });
            return Err(errors);
        }
        if self.model.is_some() {
            self.in_unit(0, |this| this.lower_model()).map_err(one)?;
            self.observe_derived().map_err(one)?;
        }
        self.mark_recursion().map_err(one)
    }

    /// Marks the recursive functions, and rejects recursive actions.
    fn mark_recursion(&mut self) -> R<()> {
        let calls: Vec<Vec<usize>> = self
            .program
            .fns
            .iter()
            .map(|f| {
                let mut callees = Vec::new();
                f.body.visit(&mut |e| {
                    if let ir::ExprKind::Call(id, _) = e.kind {
                        callees.push(id.index());
                    }
                });
                callees
            })
            .collect();
        for (i, recursive) in reaches_itself(&calls).into_iter().enumerate() {
            self.program.fns[i].recursive = recursive;
        }
        if let Some(id) = self.program.recursive_action() {
            let action = &self.program.actions[id.index()];
            let span = Span { lo: action.span.lo, hi: action.span.hi };
            let d = Diagnostic::new(
                span,
                format!(
                    "action {} reaches itself, through the actions it takes steps of or asks \
                     `enabled` about; an action can't be recursive",
                    action.name
                ),
            );
            return Err(d.in_file(&self.program.files[action.span.file as usize]));
        }
        Ok(())
    }

    // Types.

    fn intern(&mut self, ty: Type) -> Ty {
        self.program.intern(ty)
    }

    fn bool_ty(&mut self) -> Ty {
        self.intern(Type::Bool)
    }

    fn int_ty(&mut self) -> Ty {
        self.intern(Type::Int)
    }

    fn show(&self, ty: Ty) -> String {
        format!("`{}`", self.program.show(ty))
    }

    fn declare_types(&mut self) -> R<()> {
        let mut atoms_given: HashMap<&'a str, &'a ast::ModelEntry> = HashMap::new();
        let entries = self.model.as_ref().map(|model| model.entries.clone()).unwrap_or_default();
        for &entry in &entries {
            if let ast::ModelEntry::Atoms { ty, .. } = entry
                && atoms_given.insert(&ty.text, entry).is_some()
            {
                return err(ty.span, format!("the model gives {} atoms twice", ty.text));
            }
        }
        for unit in 0..self.units.len() {
            self.in_unit(unit, |this| this.declare_unit_types(&mut atoms_given))?;
        }
        if let Some((name, entry)) = atoms_given.into_iter().next() {
            let span = match entry {
                ast::ModelEntry::Atoms { span, .. } => *span,
                _ => Span::default(),
            };
            return err(span, format!("{name} isn't an abstract type (`type {name};`)"));
        }
        Ok(())
    }

    /// The current unit's types. Its abstract types are atoms the model gives, in the file
    /// checked, or types its `use` gives.
    fn declare_unit_types(
        &mut self,
        atoms_given: &mut HashMap<&'a str, &'a ast::ModelEntry>,
    ) -> R<()> {
        let file = self.unit().file;
        for item in &file.items {
            let (name, kind, span) = match item {
                Item::Struct(s) => (&s.name, TypeDefKind::Struct(Vec::new()), s.span),
                Item::Type(t) => match &t.def {
                    ast::TypeDef::Alias(target) => {
                        self.declare_type_name(&t.name, TypeName::Alias(target, self.cur))?;
                        continue;
                    }
                    ast::TypeDef::Variant(_) => (&t.name, TypeDefKind::Variant(Vec::new()), t.span),
                    ast::TypeDef::Atoms if self.cur != 0 => {
                        let (ty, parent) = self.given_type(&t.name)?;
                        self.declare_type_name(&t.name, TypeName::Alias(ty, parent))?;
                        continue;
                    }
                    ast::TypeDef::Atoms => {
                        let Some(ast::ModelEntry::Atoms { atoms, .. }) =
                            atoms_given.remove(t.name.text.as_str())
                        else {
                            if self.allow_abstract {
                                let id = TypeId(self.program.types.len() as u32);
                                let def = ir::TypeDef {
                                    name: self.q(&t.name.text),
                                    kind: TypeDefKind::Abstract,
                                    span: self.sp(t.span),
                                };
                                self.program.types.push(def);
                                self.declare_type_name(&t.name, TypeName::Def(id))?;
                                continue;
                            }
                            let inductive = self.model_has_inductive();
                            let model = self.require_model()?;
                            let msg = if inductive {
                                format!(
                                    "model {} leaves type {} unbound: bind `type {} = {{a, b}};` \
                                     for `spock check`, or run `spock prove` / `spock check \
                                     --symbolic`",
                                    model.name.text, t.name.text, t.name.text
                                )
                            } else {
                                format!(
                                    "model {} needs atoms for {}: `type {} = {{a, b}};`",
                                    model.name.text, t.name.text, t.name.text
                                )
                            };
                            return err(model.name.span, msg);
                        };
                        let names = atoms.iter().map(|a| a.text.clone()).collect();
                        (&t.name, TypeDefKind::Atoms(names), t.span)
                    }
                },
                _ => continue,
            };
            let id = TypeId(self.program.types.len() as u32);
            let def = ir::TypeDef { name: self.q(&name.text), kind, span: self.sp(span) };
            self.program.types.push(def);
            self.declare_type_name(name, TypeName::Def(id))?;
            if let TypeDefKind::Atoms(names) = &self.program.types[id.index()].kind {
                for (i, atom) in names.iter().enumerate() {
                    self.atoms.entry(atom.clone()).or_default().push((id, i as u32));
                }
            }
        }
        Ok(())
    }

    /// The type the current unit's `use` gives for its abstract type `name`, and the unit the
    /// `use` is in.
    fn given_type(&self, name: &ast::Ident) -> R<(&'a TypeExpr, usize)> {
        let (u, parent) = self.unit().used.expect("a used unit");
        for given in &u.givens {
            if let ast::Given::Type { name: given, ty, .. } = given
                && given.text == name.text
            {
                return Ok((ty, parent));
            }
        }
        let file = u.module.text();
        Err(Diagnostic::new(
            u.span,
            format!(
                "use {} needs `type {} = ..;`: {file}.spock leaves the type to a model",
                u.name().text,
                name.text
            ),
        )
        .in_file(&self.units[parent].path))
    }

    /// The value the current unit's `use` gives for its constant `name`, and the unit the
    /// `use` is in.
    fn given_const(&self, name: &ast::Ident) -> R<(&'a Expr, usize)> {
        let (u, parent) = self.unit().used.expect("a used unit");
        for given in &u.givens {
            if let ast::Given::Const { name: given, value, .. } = given
                && given.text == name.text
            {
                return Ok((value, parent));
            }
        }
        let file = u.module.text();
        Err(Diagnostic::new(
            u.span,
            format!(
                "use {} needs `const {} = ..;`: {file}.spock leaves the constant to a model",
                u.name().text,
                name.text
            ),
        )
        .in_file(&self.units[parent].path))
    }

    /// Each `use` gives only abstract types and constants without values, once each.
    fn check_givens(&self) -> R<()> {
        for unit in &self.units {
            let Some((u, parent)) = unit.used else { continue };
            let mut seen = HashSet::new();
            for given in &u.givens {
                let (name, span, ok) = match given {
                    ast::Given::Type { name, span, .. } => (
                        name,
                        *span,
                        unit.file.items.iter().any(|i| {
                            matches!(i, Item::Type(t)
                                if t.name.text == name.text && t.def == ast::TypeDef::Atoms)
                        }),
                    ),
                    ast::Given::Const { name, span, .. } => (
                        name,
                        *span,
                        unit.file.items.iter().any(|i| {
                            matches!(i, Item::Const(c)
                                if c.name.text == name.text && c.value.is_none())
                        }),
                    ),
                };
                let in_parent = |d: Diagnostic| Err(d.in_file(&self.units[parent].path));
                if !seen.insert(&name.text) {
                    return in_parent(Diagnostic::new(
                        span,
                        format!("this use gives {} twice", name.text),
                    ));
                }
                if !ok {
                    let what = match given {
                        ast::Given::Type { .. } => format!("abstract type {}", name.text),
                        ast::Given::Const { .. } => {
                            format!("constant {} without a value", name.text)
                        }
                    };
                    return in_parent(Diagnostic::new(
                        span,
                        format!("{}.spock has no {what} to give", u.module.text()),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Every unit's specs.
    fn declare_specs(&mut self) -> R<()> {
        for unit in 0..self.units.len() {
            let file = self.units[unit].file;
            for item in &file.items {
                if let Item::Spec(spec) = item {
                    let key = format!("{}{}", self.units[unit].prefix, spec.name.text);
                    if self.specs.insert(key, (spec, unit)).is_some() {
                        let d = Diagnostic::new(
                            spec.name.span,
                            format!("spec {} is declared twice", spec.name.text),
                        );
                        return Err(d.in_file(&self.units[unit].path));
                    }
                }
            }
        }
        Ok(())
    }

    fn declare_type_name(&mut self, name: &ast::Ident, def: TypeName<'a>) -> R<()> {
        const BUILTIN: &[&str] =
            &["Bool", "Int", "Nat", "Set", "Map", "Seq", "Option", "Temporal", "Fairness"];
        if BUILTIN.contains(&name.text.as_str()) {
            return err(name.span, format!("{} is a built-in type", name.text));
        }
        if self.types.insert(self.q(&name.text), def).is_some() {
            return err(name.span, format!("type {} is declared twice", name.text));
        }
        Ok(())
    }

    fn define_types(&mut self) -> R<()> {
        for unit in 0..self.units.len() {
            self.in_unit(unit, |this| this.define_unit_types())?;
        }
        Ok(())
    }

    fn define_unit_types(&mut self) -> R<()> {
        let file = self.unit().file;
        for item in &file.items {
            match item {
                Item::Struct(s) => {
                    let Some(TypeName::Def(id)) = self.types.get(&self.q(&s.name.text)).copied()
                    else {
                        continue;
                    };
                    let fields = self.fields(&s.fields)?;
                    self.program.types[id.index()].kind = TypeDefKind::Struct(fields);
                }
                Item::Type(ast::TypeItem { name, def: ast::TypeDef::Variant(decls), .. }) => {
                    let Some(TypeName::Def(id)) = self.types.get(&self.q(&name.text)).copied()
                    else {
                        continue;
                    };
                    let mut ctors = Vec::new();
                    for (index, decl) in decls.iter().enumerate() {
                        if ctors.iter().any(|c: &ir::Ctor| c.name == decl.name.text) {
                            return err(
                                decl.name.span,
                                format!("{} has two constructors {}", name.text, decl.name.text),
                            );
                        }
                        let fields = match &decl.payload {
                            ast::Payload::None => Vec::new(),
                            ast::Payload::Named(fields) => self.fields(fields)?,
                            ast::Payload::Positional(types) => {
                                let mut fields = Vec::new();
                                for (i, t) in types.iter().enumerate() {
                                    let ty = self.ty(t)?;
                                    fields.push(ir::Field {
                                        name: i.to_string(),
                                        ty,
                                        span: self.sp(t.span),
                                    });
                                }
                                fields
                            }
                        };
                        ctors.push(ir::Ctor {
                            name: decl.name.text.clone(),
                            fields,
                            span: self.sp(decl.span),
                        });
                        self.ctors
                            .entry(self.q(&decl.name.text))
                            .or_default()
                            .push((id, index as u32));
                    }
                    self.program.types[id.index()].kind = TypeDefKind::Variant(ctors);
                }
                Item::Type(ast::TypeItem { name, def: ast::TypeDef::Alias(_), .. }) => {
                    self.named_type(name)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn fields(&mut self, decls: &[ast::FieldDecl]) -> R<Vec<ir::Field>> {
        let mut fields: Vec<ir::Field> = Vec::new();
        for decl in decls {
            if fields.iter().any(|f| f.name == decl.name.text) {
                return err(decl.name.span, format!("field {} is declared twice", decl.name.text));
            }
            let ty = self.ty(&decl.ty)?;
            fields.push(ir::Field { name: decl.name.text.clone(), ty, span: self.sp(decl.span) });
        }
        Ok(fields)
    }

    /// The type `name` names in the current unit.
    fn named_type(&mut self, name: &ast::Ident) -> R<Ty> {
        let key = self.q(&name.text);
        self.type_named(&key, name)
    }

    /// The type of the qualified name `key`, written `name`.
    fn type_named(&mut self, key: &str, name: &ast::Ident) -> R<Ty> {
        let mut cur_key = key.to_owned();
        let mut cur_name = name.clone();
        let mut visited: Vec<String> = Vec::new();
        let saved_depth = self.depth;
        let res = (|| loop {
            match self.types.get(&cur_key).copied() {
                Some(TypeName::Def(id)) => return Ok(self.intern(Type::Def(id))),
                Some(TypeName::Alias(target, unit)) => {
                    if let Some(ty) = self.alias_tys.get(&cur_key) {
                        return Ok(*ty);
                    }
                    if self.alias_stack.contains(&cur_key) {
                        return err(
                            cur_name.span,
                            format!("type {} is defined in terms of itself", cur_name.text),
                        );
                    }
                    if self.depth + COST_CHAIN > MAX_EXPR_DEPTH {
                        return err(target.span, too_deep_kind("type"));
                    }
                    self.depth += COST_CHAIN;
                    self.alias_stack.insert(cur_key.clone());
                    visited.push(cur_key.clone());
                    if let Some((next_key, next_name)) =
                        self.in_unit(unit, |this| Ok(this.bare_alias_step(target)))?
                    {
                        cur_key = next_key;
                        cur_name = next_name;
                        continue;
                    }
                    return self.in_unit(unit, |this| this.ty(target));
                }
                None => return err(cur_name.span, format!("there's no type {}", cur_name.text)),
            }
        })();
        self.depth = saved_depth;
        for k in &visited {
            self.alias_stack.remove(k);
        }
        let ty = res?;
        for k in visited {
            self.alias_tys.insert(k, ty);
        }
        Ok(ty)
    }

    /// If `t` is a bare named type (no type arguments, not a built-in), returns its qualified
    /// key and written identifier so `type_named` can follow bare alias chains iteratively.
    fn bare_alias_step(&self, t: &TypeExpr) -> Option<(String, ast::Ident)> {
        let TypeExprKind::Path(path, args) = &t.kind else {
            return None;
        };
        if !args.is_empty() {
            return None;
        }
        let (unit, rest) = self.scoped(path);
        if rest.len() != 1 {
            return None;
        }
        if unit != self.cur {
            return Some((self.qualify(path), ast::Ident { text: path.text(), span: path.span }));
        }
        let name = path.last();
        if matches!(
            name.text.as_str(),
            "Bool" | "Int" | "Nat" | "Set" | "Seq" | "Option" | "Map" | "Temporal" | "Fairness"
        ) || name.text.parse::<ir::bitvec::BitVecType>().is_ok()
        {
            return None;
        }
        Some((self.q(&name.text), name.clone()))
    }

    fn ty(&mut self, t: &TypeExpr) -> R<Ty> {
        if self.depth + COST_EXPR > MAX_EXPR_DEPTH {
            return err(t.span, too_deep_kind("type"));
        }
        self.depth += COST_EXPR;
        let res = crate::grow_stack(|| self.ty_inner(t));
        self.depth -= COST_EXPR;
        res
    }

    fn ty_inner(&mut self, t: &TypeExpr) -> R<Ty> {
        match &t.kind {
            TypeExprKind::Tuple(items) => {
                let items = items.iter().map(|i| self.ty(i)).collect::<R<Vec<_>>>()?;
                Ok(self.intern(Type::Tuple(items)))
            }
            TypeExprKind::Range { lo, hi, inclusive } => {
                let lo = self.bound_const(lo, None)?;
                let hi = self.bound_const(hi, if *inclusive { None } else { Some(1) })?;
                Ok(self.intern(Type::Range { lo, hi }))
            }
            TypeExprKind::Path(path, args) => {
                let (unit, rest) = self.scoped(path);
                if rest.len() != 1 {
                    return err(path.span, format!("there's no type {}", path.text()));
                }
                if unit != self.cur {
                    if !args.is_empty() {
                        return err(t.span, format!("{} takes no type arguments", path.text()));
                    }
                    let key = self.qualify(path);
                    let written = ast::Ident { text: path.text(), span: path.span };
                    return self.type_named(&key, &written);
                }
                let name = path.last();
                let arity = |n: usize| -> R<()> {
                    if args.len() == n {
                        Ok(())
                    } else {
                        err(t.span, format!("{} takes {n} type arguments", name.text))
                    }
                };
                if let Ok(fixed) = name.text.parse::<ir::bitvec::BitVecType>() {
                    arity(0)?;
                    return Ok(self.intern(Type::BitVec(fixed)));
                }
                match name.text.as_str() {
                    "Bool" => arity(0).map(|_| self.bool_ty()),
                    "Int" => arity(0).map(|_| self.int_ty()),
                    "Nat" => arity(0).map(|_| self.nat_ty()),
                    "Set" | "Seq" | "Option" => {
                        arity(1)?;
                        let inner = self.ty(&args[0])?;
                        Ok(match name.text.as_str() {
                            "Set" => self.intern(Type::Set(inner)),
                            "Seq" => self.intern(Type::Seq(inner)),
                            _ => self.option(inner),
                        })
                    }
                    "Map" => {
                        arity(2)?;
                        let k = self.ty(&args[0])?;
                        let v = self.ty(&args[1])?;
                        Ok(self.intern(Type::Map(k, v)))
                    }
                    "Temporal" | "Fairness" => err(
                        t.span,
                        format!(
                            "only a function a model uses as a property returns `{}`",
                            name.text
                        ),
                    ),
                    _ => {
                        arity(0)?;
                        self.named_type(name)
                    }
                }
            }
        }
    }

    /// `Option<inner>`, a variant made once for each `inner`.
    fn option(&mut self, inner: Ty) -> Ty {
        if let Some(id) = self.options.get(&inner) {
            return self.intern(Type::Def(*id));
        }
        let id = TypeId(self.program.types.len() as u32);
        let name = format!("Option<{}>", self.program.show(inner));
        let some = ir::Ctor {
            name: "Some".into(),
            fields: vec![ir::Field { name: "0".into(), ty: inner, span: ir::Span::default() }],
            span: ir::Span::default(),
        };
        let none = ir::Ctor { name: "None".into(), fields: Vec::new(), span: ir::Span::default() };
        self.program.types.push(ir::TypeDef {
            name,
            kind: TypeDefKind::Variant(vec![none, some]),
            span: ir::Span::default(),
        });
        self.options.insert(inner, id);
        self.option_inner.insert(id, inner);
        self.intern(Type::Def(id))
    }

    /// A range's bound as a constant, minus `minus`, canonicalized by its lowered expression so
    /// repeated inline ranges (`0..=2`, `0..N`, ...) share one `ConstId` and `Ty`.
    fn bound_const(&mut self, e: &Expr, minus: Option<i64>) -> R<ConstId> {
        let int = self.int_ty();
        let mut body = self.body(Ctx::Const { model: false });
        let mut value = self.expr(&mut body, e, Some(int))?;
        let mut name = bound_text(e, minus);
        if let Some(minus) = minus {
            if let ir::ExprKind::Int(n) = value.kind
                && let Some(folded) = n.checked_sub(minus)
            {
                value.kind = ir::ExprKind::Int(folded);
                name = folded.to_string();
            } else {
                let span = value.span;
                let one = ir::Expr { kind: ir::ExprKind::Int(minus), ty: int, span };
                value = ir::Expr {
                    kind: ir::ExprKind::Binary(ir::BinOp::Sub, Box::new(value), Box::new(one)),
                    ty: int,
                    span,
                };
            }
        }
        let key_locals: Vec<ir::Local> = body
            .locals
            .iter()
            .map(|l| ir::Local { name: l.name.clone(), ty: l.ty, span: ir::Span::default() })
            .collect();
        let mut key_value = value.clone();
        strip_expr_spans(&mut key_value);
        if let Some((_, _, id)) =
            self.bound_consts.iter().find(|(ls, v, _)| *ls == key_locals && *v == key_value)
        {
            return Ok(*id);
        }
        let id = ConstId(self.program.consts.len() as u32);
        self.program.consts.push(ir::Const {
            name,
            ty: int,
            locals: body.locals,
            value: Some(value),
            span: self.sp(e.span),
        });
        self.bound_consts.push((key_locals, key_value, id));
        Ok(id)
    }

    /// The erased type: ranges and `Nat` read as `Int`, including inside `Option<..>`.
    fn erase(&mut self, ty: Ty) -> Ty {
        match self.program.ty(ty).clone() {
            Type::Range { .. } | Type::Nat => self.int_ty(),
            Type::Def(id) => match self.option_inner.get(&id).copied() {
                Some(inner) => {
                    let erased = self.erase(inner);
                    if erased == inner { ty } else { self.option(erased) }
                }
                None => ty,
            },
            Type::Bool | Type::Int | Type::BitVec(_) => ty,
            Type::Set(t) => {
                let t = self.erase(t);
                self.intern(Type::Set(t))
            }
            Type::Seq(t) => {
                let t = self.erase(t);
                self.intern(Type::Seq(t))
            }
            Type::Map(k, v) => {
                let (k, v) = (self.erase(k), self.erase(v));
                self.intern(Type::Map(k, v))
            }
            Type::Tuple(items) => {
                let items = items.into_iter().map(|t| self.erase(t)).collect();
                self.intern(Type::Tuple(items))
            }
        }
    }

    /// Whether converting a value of type `from` to `to` requires rebuilding an `Option`
    /// constructor under a different `TypeId`, or an `Int` in it crossing a `Nat` boundary.
    fn needs_coerce(&self, from: Ty, to: Ty) -> bool {
        if from == to {
            return false;
        }
        if self.narrows_to_nat(from, to) {
            return true;
        }
        match (self.program.ty(from), self.program.ty(to)) {
            (Type::Def(a), Type::Def(b)) => {
                a != b && self.option_inner.contains_key(a) && self.option_inner.contains_key(b)
            }
            (Type::Set(a), Type::Set(b)) | (Type::Seq(a), Type::Seq(b)) => {
                self.needs_coerce(*a, *b)
            }
            (Type::Map(k1, v1), Type::Map(k2, v2)) => {
                self.needs_coerce(*k1, *k2) || self.needs_coerce(*v1, *v2)
            }
            (Type::Tuple(as_), Type::Tuple(bs)) => {
                as_.len() == bs.len() && as_.iter().zip(bs).any(|(a, b)| self.needs_coerce(*a, *b))
            }
            _ => false,
        }
    }

    /// Rewrites `expr` (whose type is compatible with `want`) so any nested `Option<..>` values
    /// carry `want`'s exact variant `TypeId`, and any `Int` where `want` has a `Nat` crosses the
    /// boundary. No-op whenever neither is needed.
    fn coerce_expr(&mut self, b: &mut Body, expr: ir::Expr, want: Ty) -> ir::Expr {
        if !self.needs_coerce(expr.ty, want) {
            return expr;
        }
        if self.narrows_to_nat(expr.ty, want) {
            return self.nat_boundary(expr);
        }
        let span = expr.span.into_syntax();
        match (self.program.ty(expr.ty).clone(), self.program.ty(want).clone()) {
            (Type::Def(from_id), Type::Def(to_id)) => {
                let from_inner = self.option_inner[&from_id];
                let to_inner = self.option_inner[&to_id];
                let none_arm = (
                    ir::Pattern::Ctor(from_id, 0, Vec::new()),
                    self.mk(ir::ExprKind::Ctor(to_id, 0, Vec::new()), want, span),
                );
                let payload = b.bind("(opt)", from_inner, span);
                let payload_expr = self.mk(ir::ExprKind::Local(payload), from_inner, span);
                let coerced = self.coerce_expr(b, payload_expr, to_inner);
                let some_arm = (
                    ir::Pattern::Ctor(from_id, 1, vec![ir::Pattern::Bind(payload)]),
                    self.mk(ir::ExprKind::Ctor(to_id, 1, vec![coerced]), want, span),
                );
                self.mk(
                    ir::ExprKind::Match {
                        scrutinee: Box::new(expr),
                        arms: vec![none_arm, some_arm],
                    },
                    want,
                    span,
                )
            }
            (Type::Tuple(from_items), Type::Tuple(to_items)) => {
                let tup = b.bind("(tup)", expr.ty, span);
                let mut parts = Vec::with_capacity(to_items.len());
                for (i, (&fi, &ti)) in from_items.iter().zip(&to_items).enumerate() {
                    let base = self.mk(ir::ExprKind::Local(tup), expr.ty, span);
                    let comp = self.mk(ir::ExprKind::Component(Box::new(base), i as u32), fi, span);
                    parts.push(self.coerce_expr(b, comp, ti));
                }
                let body = self.mk(ir::ExprKind::Tuple(parts), want, span);
                self.mk(
                    ir::ExprKind::Let { local: tup, value: Box::new(expr), body: Box::new(body) },
                    want,
                    span,
                )
            }
            (Type::Set(from_elem), Type::Set(to_elem)) => {
                let elem = b.bind("(elem)", from_elem, span);
                let elem_expr = self.mk(ir::ExprKind::Local(elem), from_elem, span);
                let coerced = self.coerce_expr(b, elem_expr, to_elem);
                self.mk(
                    ir::ExprKind::SetOf {
                        binders: vec![(elem, ir::Domain::Set(expr))],
                        filter: None,
                        value: Box::new(coerced),
                    },
                    want,
                    span,
                )
            }
            (Type::Map(_, _), Type::Map(_, _)) => self.coerce_map_expr(b, expr, want),
            _ => expr,
        }
    }

    fn coerce_map_expr(&mut self, b: &mut Body, expr: ir::Expr, want: Ty) -> ir::Expr {
        let span = expr.span.into_syntax();
        let (Type::Map(fk, fv), Type::Map(_, tv)) =
            (self.program.ty(expr.ty).clone(), self.program.ty(want).clone())
        else {
            return expr;
        };
        let map_local = b.bind("(map)", expr.ty, span);
        let map_ref_keys = self.mk(ir::ExprKind::Local(map_local), expr.ty, span);
        let keys_ty = self.intern(Type::Set(fk));
        let keys =
            self.mk(ir::ExprKind::Builtin(ir::Builtin::Keys, vec![map_ref_keys]), keys_ty, span);
        let key_local = b.bind("(key)", fk, span);
        let map_ref_val = self.mk(ir::ExprKind::Local(map_local), expr.ty, span);
        let key_ref = self.mk(ir::ExprKind::Local(key_local), fk, span);
        let indexed =
            self.mk(ir::ExprKind::Index(Box::new(map_ref_val), Box::new(key_ref)), fv, span);
        let coerced = self.coerce_expr(b, indexed, tv);
        let rebuilt = self.mk(
            ir::ExprKind::MapOf {
                local: key_local,
                domain: Box::new(ir::Domain::Set(keys)),
                value: Box::new(coerced),
            },
            want,
            span,
        );
        self.mk(
            ir::ExprKind::Let { local: map_local, value: Box::new(expr), body: Box::new(rebuilt) },
            want,
            span,
        )
    }

    /// Whether `from` can be used where `to` is expected without mutating `program.types`:
    /// ranges and `Nat` are compatible with `Int` (including inside `Option`, tuples, sets, and
    /// map values, where mismatched `Option` `TypeId`s are rewritten and `Int`s checked into
    /// `Nat`s by `coerce_expr`). `Seq` elements and `Map` keys are not rewritten, so there an
    /// `Int` doesn't go where a `Nat` is expected.
    fn compatible(&self, from: Ty, to: Ty) -> bool {
        if from == to {
            return true;
        }
        match (self.program.ty(from), self.program.ty(to)) {
            (
                Type::Int | Type::Range { .. } | Type::Nat,
                Type::Int | Type::Range { .. } | Type::Nat,
            ) => true,
            (Type::Def(a), Type::Def(b)) => {
                if a == b {
                    return true;
                }
                match (self.option_inner.get(a), self.option_inner.get(b)) {
                    (Some(&ia), Some(&ib)) => self.compatible(ia, ib),
                    _ => false,
                }
            }
            (Type::Set(a), Type::Set(b)) => self.compatible(*a, *b),
            (Type::Seq(a), Type::Seq(b)) => self.compatible(*a, *b) && !self.needs_coerce(*a, *b),
            (Type::Map(ka, va), Type::Map(kb, vb)) => {
                self.compatible(*ka, *kb)
                    && !self.needs_coerce(*ka, *kb)
                    && self.compatible(*va, *vb)
            }
            (Type::Tuple(as_), Type::Tuple(bs)) => {
                as_.len() == bs.len() && as_.iter().zip(bs).all(|(x, y)| self.compatible(*x, *y))
            }
            _ => false,
        }
    }

    fn expect_ty(&self, found: Ty, want: Ty, span: Span) -> R<()> {
        if self.compatible(found, want) {
            Ok(())
        } else {
            err(span, format!("expected {}, found {}", self.show(want), self.show(found)))
        }
    }

    fn is_int(&self, ty: Ty) -> bool {
        matches!(self.program.ty(ty), Type::Int | Type::Range { .. } | Type::Nat)
    }

    fn struct_fields(&self, ty: Ty) -> Option<(TypeId, Vec<ir::Field>)> {
        match self.program.ty(ty) {
            Type::Def(id) => match &self.program.def(*id).kind {
                TypeDefKind::Struct(fields) => Some((*id, fields.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    fn variant_ctors(&self, ty: Ty) -> Option<(TypeId, Vec<ir::Ctor>)> {
        match self.program.ty(ty) {
            Type::Def(id) => match &self.program.def(*id).kind {
                TypeDefKind::Variant(ctors) => Some((*id, ctors.clone())),
                _ => None,
            },
            _ => None,
        }
    }

    // Constants.

    fn declare_consts(&mut self) -> R<()> {
        let main_items: Vec<&'a ast::ConstItem> = const_items(self.units[0].file).collect();
        let mut given: HashMap<&'a str, &'a Expr> = HashMap::new();
        let entries = self.model.as_ref().map(|model| model.entries.clone()).unwrap_or_default();
        for &entry in &entries {
            if let ast::ModelEntry::Const { name, value, .. } = entry {
                let Some(item) = main_items.iter().find(|c| c.name.text == name.text) else {
                    return err(name.span, format!("there's no constant {}", name.text));
                };
                if item.value.is_some() {
                    return err(name.span, format!("constant {} has a value already", name.text));
                }
                if given.insert(&name.text, value).is_some() {
                    return err(name.span, format!("the model gives {} twice", name.text));
                }
            }
        }
        // Every unit's constants, with where their values come from.
        let mut defs: Vec<ConstDef<'a>> = Vec::new();
        for unit in 0..self.units.len() {
            self.in_unit(unit, |this| {
                let file = this.unit().file;
                let mut names = HashSet::new();
                for item in const_items(file) {
                    if !names.insert(&item.name.text) {
                        return err(
                            item.name.span,
                            format!("constant {} is declared twice", item.name.text),
                        );
                    }
                    let (value, value_unit, from_model) =
                        match (&item.value, given.get(item.name.text.as_str())) {
                            (Some(v), _) => (Some(v), unit, false),
                            (None, _) if unit != 0 => {
                                let (value, parent) = this.given_const(&item.name)?;
                                (Some(value), parent, false)
                            }
                            (None, Some(v)) => (Some(*v), unit, true),
                            (None, None) if this.allow_abstract => (None, unit, false),
                            (None, None) => {
                                let inductive = this.model_has_inductive();
                                let model = this.require_model()?;
                                let name = model.name.text.clone();
                                let span = model.name.span;
                                let msg = if inductive {
                                    format!(
                                        "model {name} leaves constant {} unbound: bind `const {} = \
                                         ..;` for `spock check`, or run `spock prove` / `spock \
                                         check --symbolic`",
                                        item.name.text, item.name.text
                                    )
                                } else {
                                    format!(
                                        "model {name} needs a value for {}: `const {} = ..;`",
                                        item.name.text, item.name.text
                                    )
                                };
                                return err(span, msg);
                            }
                        };
                    defs.push(ConstDef { item, unit, value, value_unit, from_model });
                }
                Ok(())
            })?;
        }
        let key = |this: &Self, d: &ConstDef| {
            format!("{}{}", this.units[d.unit].prefix, d.item.name.text)
        };
        let keys: Vec<String> = defs.iter().map(|d| key(self, d)).collect();
        // What each value names, by qualified name.
        let deps: Vec<Vec<usize>> = defs
            .iter()
            .map(|d| {
                let mut names = HashSet::new();
                if let Some(value) = d.value {
                    names_in(value, &mut names);
                }
                let prefix = &self.units[d.value_unit].prefix;
                let named: HashSet<String> = names.iter().map(|n| format!("{prefix}{n}")).collect();
                (0..defs.len()).filter(|&j| named.contains(&keys[j])).collect()
            })
            .collect();
        // Order the constants so each value uses only earlier ones.
        fn visit(
            i: usize,
            deps: &[Vec<usize>],
            state: &mut [Option<bool>],
            order: &mut Vec<usize>,
        ) -> Result<(), usize> {
            match state[i] {
                Some(true) => return Ok(()),
                Some(false) => return Err(i),
                None => {}
            }
            state[i] = Some(false);
            for &dep in &deps[i] {
                visit(dep, deps, state, order)?;
            }
            state[i] = Some(true);
            order.push(i);
            Ok(())
        }
        let mut state = vec![None; defs.len()];
        let mut order = Vec::new();
        for i in 0..defs.len() {
            if let Err(cycle) = visit(i, &deps, &mut state, &mut order) {
                let item = defs[cycle].item;
                let d = Diagnostic::new(
                    item.name.span,
                    format!("constant {} is defined in terms of itself", item.name.text),
                );
                return Err(d.in_file(&self.units[defs[cycle].unit].path));
            }
        }
        // Ids first, so a range in a constant's type can refer to any constant.
        let placeholder = self.bool_ty();
        for &i in &order {
            let d = defs[i];
            let span =
                ir::Span { file: self.units[d.unit].index, lo: d.item.span.lo, hi: d.item.span.hi };
            let id = ConstId(self.program.consts.len() as u32);
            self.program.consts.push(ir::Const {
                name: keys[i].clone(),
                ty: placeholder,
                locals: Vec::new(),
                value: None,
                span,
            });
            self.consts.insert(keys[i].clone(), (id, placeholder));
            self.const_items.insert(keys[i].clone(), d);
            self.const_order.push(d);
        }
        Ok(())
    }

    /// A constant's type, lowered when first asked for, since a range can use a constant.
    fn const_ty(&mut self, name: &str, span: Span) -> R<Ty> {
        let (id, ty) = self.consts[name];
        if self.const_typed.contains(name) {
            return Ok(ty);
        }
        if self.const_stack.iter().any(|n| n == name) {
            return err(span, format!("constant {name}'s type depends on itself"));
        }
        self.const_stack.push(name.to_owned());
        let def = self.const_items[name];
        let ty = self.in_unit(def.unit, |this| this.ty(&def.item.ty));
        self.const_stack.pop();
        let ty = ty?;
        self.consts.insert(name.to_owned(), (id, ty));
        self.program.consts[id.index()].ty = ty;
        self.const_typed.insert(name.to_owned());
        Ok(ty)
    }

    /// Lowers each constant's type and value, and gives the errors of those that have one.
    fn define_consts(&mut self) -> Vec<Diagnostic> {
        let mut errors = Vec::new();
        let mut typed = Vec::new();
        for def in self.const_order.clone() {
            let key = format!("{}{}", self.units[def.unit].prefix, def.item.name.text);
            let typing = self.in_unit(def.unit, |this| this.const_ty(&key, def.item.name.span));
            match typing {
                Ok(_) => typed.push((key, def)),
                Err(e) => errors.push(e),
            }
        }
        for (key, def) in typed {
            let (id, ty) = self.consts[&key];
            let Some(val_expr) = def.value else {
                continue;
            };
            let lowered = self.in_unit(def.value_unit, |this| {
                let mut body = this.body(Ctx::Const { model: def.from_model });
                let value = this.expr(&mut body, val_expr, Some(ty))?;
                Ok((value, body.locals))
            });
            match lowered {
                Ok((value, locals)) => {
                    let c = &mut self.program.consts[id.index()];
                    c.value = Some(value);
                    c.locals = locals;
                }
                Err(e) => errors.push(e),
            }
        }
        errors
    }

    // Functions and actions.

    /// The current unit's functions and actions, with their `impl`'s type.
    fn fn_items(&self) -> Vec<(Option<&'a ast::Ident>, &'a FnItem)> {
        let mut out = Vec::new();
        let file = self.unit().file;
        for item in &file.items {
            match item {
                Item::Fn(f) => out.push((None, f)),
                Item::Impl(i) => out.extend(i.items.iter().map(|f| (Some(&i.ty), f))),
                // A derived field is a method (F0012).
                Item::Struct(s) => out.extend(s.derived.iter().map(|f| (Some(&s.name), f))),
                _ => {}
            }
        }
        out
    }

    /// A callable's qualified name in the current unit: `State::f` for a method, `f` for a
    /// free function.
    fn callable_key(&self, owner: Option<&ast::Ident>, f: &FnItem) -> String {
        match owner {
            Some(owner) => self.q(&format!("{}::{}", owner.text, f.name.text)),
            None => self.q(&f.name.text),
        }
    }

    fn declare_callables(&mut self) -> R<()> {
        for unit in 0..self.units.len() {
            self.in_unit(unit, |this| this.declare_unit_callables())?;
        }
        Ok(())
    }

    fn declare_unit_callables(&mut self) -> R<()> {
        for (owner, f) in self.fn_items() {
            let key = self.callable_key(owner, f);
            if self.callables.contains_key(&key) {
                return err(f.name.span, format!("{key} is defined twice"));
            }
            let formula = match &f.ret.kind {
                TypeExprKind::Path(p, args) if p.segments.len() == 1 && args.is_empty() => {
                    match p.last().text.as_str() {
                        "Temporal" => Some(false),
                        "Fairness" => Some(true),
                        _ => None,
                    }
                }
                _ => None,
            };
            if let Some(fairness) = formula {
                if f.kind == FnKind::Action || f.self_param.is_some() || !f.params.is_empty() {
                    return err(
                        f.name.span,
                        format!(
                            "{} returns a formula, so it is a `fn` without parameters",
                            f.name.text
                        ),
                    );
                }
                self.callables.insert(key, Callable::Formula { item: f, fairness, unit: self.cur });
                continue;
            }
            let mut params = Vec::new();
            if let Some(span) = f.self_param {
                let Some(owner) = owner else {
                    return err(span, "`self` is a parameter of a method, in an `impl`");
                };
                let ty = self.named_type(owner)?;
                params.push(ty);
            }
            for p in &f.params {
                params.push(self.ty(&p.ty)?);
            }
            let ret = self.ty(&f.ret)?;
            let callable = match f.kind {
                FnKind::Fn => {
                    let id = FnId(self.program.fns.len() as u32);
                    self.program.fns.push(ir::Function {
                        name: key.clone(),
                        params: params.len() as u32,
                        locals: Vec::new(),
                        ret,
                        body: ir::Expr {
                            kind: ir::ExprKind::Bool(false),
                            ty: ret,
                            span: self.sp(f.span),
                        },
                        recursive: false,
                        span: self.sp(f.span),
                    });
                    Callable::Fn { id, params, ret }
                }
                FnKind::Action => {
                    if self.struct_fields(ret).is_none() {
                        return err(
                            f.ret.span,
                            format!("action {} must return a state, a struct", f.name.text),
                        );
                    }
                    let id = ActionId(self.program.actions.len() as u32);
                    self.program.actions.push(ir::Action {
                        name: key.clone(),
                        params: params.len() as u32,
                        locals: Vec::new(),
                        body: ir::Step::Stop,
                        span: self.sp(f.span),
                    });
                    Callable::Action { id, params, ret }
                }
            };
            self.callables.insert(key, callable);
        }
        Ok(())
    }

    /// Lowers each function's and action's body, and gives the errors of those that have one.
    fn define_callables(&mut self) -> Vec<Diagnostic> {
        let mut errors = Vec::new();
        for unit in 0..self.units.len() {
            let items = self.in_unit(unit, |this| Ok(this.fn_items())).expect("no error");
            for (owner, f) in items {
                if let Err(e) = self.in_unit(unit, |this| this.define_callable(owner, f)) {
                    errors.push(e);
                }
            }
        }
        errors
    }

    fn define_callable(&mut self, owner: Option<&ast::Ident>, f: &'a FnItem) -> R<()> {
        let key = self.callable_key(owner, f);
        let callable = self.callables[&key].clone();
        let (params, kind) = match &callable {
            Callable::Fn { params, .. } => (params.clone(), Ctx::Fn),
            Callable::Action { params, .. } => (params.clone(), Ctx::Action),
            Callable::Formula { .. } => return Ok(()),
        };
        let mut body = self.body(kind);
        body.owner = match owner {
            Some(owner) => Some(self.named_type(owner)?),
            None => None,
        };
        let mut types = params.iter();
        if let Some(span) = f.self_param {
            body.has_self = true;
            body.bind("self", *types.next().expect("self's type"), span);
        }
        for (p, ty) in f.params.iter().zip(types) {
            if body.scopes[0].iter().any(|(n, _)| *n == p.name.text) {
                return err(p.name.span, format!("parameter {} is declared twice", p.name.text));
            }
            body.bind(&p.name.text, *ty, p.name.span);
        }
        match callable {
            Callable::Fn { id, ret, .. } => {
                let value = self.block(&mut body, &f.body, Some(ret))?;
                let function = &mut self.program.fns[id.index()];
                function.body = value;
                function.locals = body.locals;
            }
            Callable::Action { id, ret, .. } => {
                let step = self.step_block(&mut body, &f.body, ret)?;
                let action = &mut self.program.actions[id.index()];
                action.body = step;
                action.locals = body.locals;
            }
            Callable::Formula { .. } => {}
        }
        Ok(())
    }

    // Expressions.

    fn mk(&self, kind: ir::ExprKind, ty: Ty, span: Span) -> ir::Expr {
        ir::Expr { kind, ty, span: self.sp(span) }
    }

    fn expr(&mut self, b: &mut Body, e: &Expr, want: Option<Ty>) -> R<ir::Expr> {
        let lowered = self.expr_inner(b, e, want)?;
        if let Some(want) = want {
            if let ExprKind::Set(items) = &e.kind
                && items.len() == 1
                && !self.compatible(lowered.ty, want)
                && !matches!(self.program.ty(want), Type::Set(_))
            {
                return err(
                    e.span,
                    format!(
                        "expected {}, found {}: braces around one value make a set; group \
                         with parentheses",
                        self.show(want),
                        self.show(lowered.ty)
                    ),
                );
            }
            self.expect_ty(lowered.ty, want, e.span)?;
            self.reject_negative_nat(&lowered, want, e.span)?;
            return Ok(self.coerce_expr(b, lowered, want));
        }
        Ok(lowered)
    }

    fn expr_inner(&mut self, b: &mut Body, e: &Expr, want: Option<Ty>) -> R<ir::Expr> {
        if self.depth + COST_EXPR > MAX_EXPR_DEPTH {
            return err(e.span, too_deep_message());
        }
        self.depth += COST_EXPR;
        let res = crate::grow_stack(|| self.expr_inner_body(b, e, want));
        self.depth -= COST_EXPR;
        res
    }

    fn expr_inner_body(&mut self, b: &mut Body, e: &Expr, want: Option<Ty>) -> R<ir::Expr> {
        use ir::ExprKind as K;
        let span = e.span;
        match &e.kind {
            ExprKind::Bool(v) => {
                let ty = self.bool_ty();
                Ok(self.mk(K::Bool(*v), ty, span))
            }
            ExprKind::Int(n) => {
                let ty = self.int_ty();
                Ok(self.mk(K::Int(*n), ty, span))
            }
            ExprKind::BitVec(raw) => {
                let value = bitvec::literal(raw, span)?;
                let ty = self.intern(Type::BitVec(value.ty()));
                Ok(self.mk(K::BitVec(value), ty, span))
            }
            ExprKind::Hole => {
                err(span, "`_` isn't a value: it stands for one a trace doesn't know, in traces")
            }
            ExprKind::SelfValue => {
                if !b.has_self {
                    return err(span, "`self` exists only in a method that takes it");
                }
                let ty = b.ty(LocalId(0));
                Ok(self.mk(K::Local(LocalId(0)), ty, span))
            }
            ExprKind::Path(path) => self.path_expr(b, path, want),
            ExprKind::Tuple(items) => {
                let wants: Vec<Option<Ty>> = match want.map(|w| self.program.ty(w).clone()) {
                    Some(Type::Tuple(ts)) if ts.len() == items.len() => {
                        ts.into_iter().map(Some).collect()
                    }
                    _ => vec![None; items.len()],
                };
                let items = items
                    .iter()
                    .zip(wants)
                    .map(|(i, w)| self.expr(b, i, w))
                    .collect::<R<Vec<_>>>()?;
                let ty = self.intern(Type::Tuple(items.iter().map(|i| i.ty).collect()));
                Ok(self.mk(K::Tuple(items), ty, span))
            }
            ExprKind::Set(items) => {
                let elem = self.elem_want(want, |t| match t {
                    Type::Set(t) => Some(*t),
                    _ => None,
                });
                if items.is_empty() {
                    // `{}` is also the empty map.
                    if let Some(w) = want
                        && matches!(self.program.ty(w), Type::Map(..))
                    {
                        return Ok(self.mk(K::Map(Vec::new()), w, span));
                    }
                    let Some(w) = want else {
                        return err(span, "an empty set needs a type here, such as a field's");
                    };
                    return Ok(self.mk(K::Set(Vec::new()), w, span));
                }
                let (items, elem) = self.same_type(b, items, elem)?;
                let ty = self.intern(Type::Set(elem));
                Ok(self.mk(K::Set(items), ty, span))
            }
            ExprKind::Seq(items) => {
                let elem = self.elem_want(want, |t| match t {
                    Type::Seq(t) => Some(*t),
                    _ => None,
                });
                if items.is_empty() {
                    let Some(w) = want else {
                        return err(span, "an empty sequence needs a type here, such as a field's");
                    };
                    return Ok(self.mk(K::Seq(Vec::new()), w, span));
                }
                let (items, elem) = self.same_type(b, items, elem)?;
                let ty = self.intern(Type::Seq(elem));
                Ok(self.mk(K::Seq(items), ty, span))
            }
            ExprKind::Map(pairs) => {
                let (kw, vw) = match want.map(|w| self.program.ty(w).clone()) {
                    Some(Type::Map(k, v)) => (Some(k), Some(v)),
                    _ => (None, None),
                };
                let mut lowered = Vec::new();
                let (mut kt, mut vt) = (kw, vw);
                for (k, v) in pairs {
                    let k = self.expr(b, k, kt)?;
                    let v = self.expr(b, v, vt)?;
                    kt = kt.or_else(|| Some(self.sibling_ty(k.ty)));
                    vt = vt.or_else(|| Some(self.sibling_ty(v.ty)));
                    lowered.push((k, v));
                }
                let first = lowered.first().map(|(k, v): &(ir::Expr, ir::Expr)| (k.ty, v.ty));
                let (Some((first_k, first_v)), None) = (first, want) else {
                    let ty = self.intern(Type::Map(kt.expect("a key"), vt.expect("a value")));
                    return Ok(self.mk(K::Map(lowered), ty, span));
                };
                // Without a type from where it is, the map's types are its pairs' shared ones.
                let kt = self.join_siblings(first_k, lowered.iter().map(|(k, _)| k));
                let vt = self.join_siblings(first_v, lowered.iter().map(|(_, v)| v));
                let lowered = lowered
                    .into_iter()
                    .map(|(k, v)| (self.coerce_expr(b, k, kt), self.coerce_expr(b, v, vt)))
                    .collect();
                let ty = self.intern(Type::Map(kt, vt));
                Ok(self.mk(K::Map(lowered), ty, span))
            }
            ExprKind::SetOf { value, binders, filter } => {
                b.enter();
                let result = (|| {
                    let Bound { binders, parts } = self.binders(b, binders)?;
                    let filter = match filter {
                        Some(f) => {
                            let bool_ty = self.bool_ty();
                            Some(Box::new(with_lets(
                                parts.clone(),
                                self.expr(b, f, Some(bool_ty))?,
                            )))
                        }
                        None => None,
                    };
                    let elem = self.elem_want(want, |t| match t {
                        Type::Set(t) => Some(*t),
                        _ => None,
                    });
                    let value = with_lets(parts, self.expr(b, value, elem)?);
                    let ty = self.intern(Type::Set(value.ty));
                    Ok(self.mk(K::SetOf { binders, filter, value: Box::new(value) }, ty, span))
                })();
                b.leave();
                result
            }
            ExprKind::SeqOf { value, binders, filter } => {
                b.enter();
                let result = (|| {
                    let Bound { binders, parts } = self.binders_over(b, binders, true)?;
                    let filter = match filter {
                        Some(f) => {
                            let bool_ty = self.bool_ty();
                            Some(Box::new(with_lets(
                                parts.clone(),
                                self.expr(b, f, Some(bool_ty))?,
                            )))
                        }
                        None => None,
                    };
                    let elem = self.elem_want(want, |t| match t {
                        Type::Seq(t) => Some(*t),
                        _ => None,
                    });
                    let value = with_lets(parts, self.expr(b, value, elem)?);
                    let ty = self.intern(Type::Seq(value.ty));
                    Ok(self.mk(K::SeqOf { binders, filter, value: Box::new(value) }, ty, span))
                })();
                b.leave();
                result
            }
            ExprKind::MapOf { key, value, binders } => {
                self.map_of(b, key, value, binders, want, span)
            }
            ExprKind::Struct { path, fields, base } => {
                self.struct_expr(b, path, fields, base.as_deref(), want, span)
            }
            ExprKind::Call { callee, args } => self.call_expr(b, callee, args, want, span),
            ExprKind::Method { receiver, method, args } => {
                self.method_expr(b, receiver, method, args, span)
            }
            ExprKind::Field { base, field } => {
                let base = self.expr(b, base, None)?;
                let Some((owner, fields)) = self.struct_fields(base.ty) else {
                    return err(field.span, format!("a {} has no fields", self.show(base.ty)));
                };
                let Some(index) = fields.iter().position(|f| f.name == field.text) else {
                    // A derived field is a call of its method (F0012).
                    if let Some(d) = self.derived_field(owner, &field.text) {
                        let (fun, ty) = (d.fun, d.ty);
                        return Ok(self.mk(K::Call(fun, vec![base]), ty, span));
                    }
                    return err(
                        field.span,
                        format!("{} has no field {}", self.show(base.ty), field.text),
                    );
                };
                let ty = fields[index].ty;
                Ok(self.mk(K::Field(Box::new(base), index as u32), ty, span))
            }
            ExprKind::Component { base, index, index_span } => {
                let base = self.expr(b, base, None)?;
                let Type::Tuple(items) = self.program.ty(base.ty).clone() else {
                    return err(*index_span, format!("a {} has no components", self.show(base.ty)));
                };
                let Some(ty) = items.get(*index as usize).copied() else {
                    return err(
                        *index_span,
                        format!("a {} has {} components", self.show(base.ty), items.len()),
                    );
                };
                Ok(self.mk(K::Component(Box::new(base), *index), ty, span))
            }
            ExprKind::Index { base, index } => {
                let base = self.expr(b, base, None)?;
                match self.program.ty(base.ty).clone() {
                    Type::Map(k, v) => {
                        let index = self.expr(b, index, Some(k))?;
                        Ok(self.mk(K::Index(Box::new(base), Box::new(index)), v, span))
                    }
                    Type::Seq(t) => {
                        let int = self.int_ty();
                        let index = self.expr(b, index, Some(int))?;
                        Ok(self.mk(K::Index(Box::new(base), Box::new(index)), t, span))
                    }
                    _ => err(
                        base.span.into_syntax(),
                        format!("a {} can't be indexed", self.show(base.ty)),
                    ),
                }
            }
            ExprKind::Unary { op, operand } => {
                let (op, ty) = match op {
                    ast::UnaryOp::Not => (ir::UnOp::Not, self.bool_ty()),
                    ast::UnaryOp::Neg => (ir::UnOp::Neg, self.int_ty()),
                };
                let operand_span = operand.span;
                let operand = self.expr(b, operand, None)?;
                if matches!(self.program.ty(operand.ty), Type::BitVec(_)) {
                    let kind = match op {
                        ir::UnOp::Not => ir::bitvec::BvOp::Not,
                        ir::UnOp::Neg => ir::bitvec::BvOp::Neg,
                    };
                    let ty = operand.ty;
                    return Ok(self.bv(kind, vec![operand], ty, span));
                }
                self.expect_ty(operand.ty, ty, operand_span)?;
                let operand = self.coerce_expr(b, operand, ty);
                Ok(self.mk(K::Unary(op, Box::new(operand)), ty, span))
            }
            ExprKind::Binary { op, lhs, rhs } => self.binary(b, *op, lhs, rhs, want, span),
            ExprKind::Range { lo, hi, inclusive } => {
                let int = self.int_ty();
                let lo = self.expr(b, lo, Some(int))?;
                let hi = self.expr(b, hi, Some(int))?;
                let builtin =
                    if *inclusive { ir::Builtin::RangeSet } else { ir::Builtin::RangeSetExcl };
                let ty = self.intern(Type::Set(int));
                Ok(self.mk(K::Builtin(builtin, vec![lo, hi]), ty, span))
            }
            ExprKind::If { .. } => self.if_expr(b, e, want),
            ExprKind::Match { scrutinee, arms } => {
                let scrutinee = self.expr(b, scrutinee, None)?;
                let mut lowered = Vec::new();
                let mut ty = want;
                let mut first = None;
                // An arm that needs its type from where it is, such as `None`, takes it from a
                // later arm, so the first arm that has a type of its own goes first.
                let mut order: Vec<usize> = (0..arms.len()).collect();
                if want.is_none()
                    && let Some(first) =
                        arms.iter().position(|arm| !self.needs_context(b, &arm.body))
                {
                    order.remove(first);
                    order.insert(0, first);
                }
                for i in order {
                    let arm = &arms[i];
                    b.enter();
                    let result = (|| {
                        let pattern = self.pattern(b, &arm.pattern, scrutinee.ty, &mut None)?;
                        let body = self.expr(b, &arm.body, ty)?;
                        Ok((pattern, body))
                    })();
                    b.leave();
                    let (pattern, body) = result?;
                    if ty.is_none() {
                        first = Some(body.ty);
                        ty = Some(self.sibling_ty(body.ty));
                    }
                    lowered.push((i, pattern, body));
                }
                if let Some(first) = first {
                    let joined = self.join_siblings(first, lowered.iter().map(|(_, _, e)| e));
                    ty = Some(joined);
                    lowered = lowered
                        .into_iter()
                        .map(|(i, pattern, arm)| (i, pattern, self.coerce_expr(b, arm, joined)))
                        .collect();
                }
                lowered.sort_by_key(|(i, _, _)| *i);
                let lowered: Vec<(ir::Pattern, ir::Expr)> =
                    lowered.into_iter().map(|(_, pattern, body)| (pattern, body)).collect();
                let patterns: Vec<&ir::Pattern> = lowered.iter().map(|(p, _)| p).collect();
                self.exhaustive(scrutinee.ty, &patterns, span)?;
                let Some(ty) = ty else { return err(span, "a `match` needs an arm") };
                Ok(self.mk(K::Match { scrutinee: Box::new(scrutinee), arms: lowered }, ty, span))
            }
            ExprKind::Block(block) => self.block(b, block, want),
            ExprKind::Quant { quant: Quant::Sum, binders, body } => {
                b.enter();
                let result = (|| {
                    let Bound { binders, parts } = self.binders_over(b, binders, true)?;
                    let value = with_lets(parts, self.block(b, body, None)?);
                    if !self.is_int(value.ty) {
                        return err(
                            body.span,
                            format!(
                                "`sum` adds an `Int` or a `Nat`, not a {}{}",
                                self.show(value.ty),
                                if matches!(self.program.ty(value.ty), Type::BitVec(_)) {
                                    "; convert it with `.to_int()`"
                                } else {
                                    ""
                                }
                            ),
                        );
                    }
                    // A sum of `Nat`s is a `Nat`; of anything else, an `Int`, as `+` is.
                    let ty = if matches!(self.program.ty(value.ty), Type::Nat) {
                        value.ty
                    } else {
                        self.int_ty()
                    };
                    Ok(self.mk(K::SumOf { binders, value: Box::new(value) }, ty, span))
                })();
                b.leave();
                result
            }
            ExprKind::Quant { quant, binders, body } => {
                b.enter();
                let result = (|| {
                    let Bound { binders: lowered, parts } = self.binders(b, binders)?;
                    let bool_ty = self.bool_ty();
                    let body = with_lets(parts, self.block(b, body, Some(bool_ty))?);
                    match quant {
                        Quant::Choose => {
                            let (local, domain) = lowered.into_iter().next().expect("one binder");
                            let ty = b.ty(local);
                            Ok(self.mk(
                                K::Choose { local, domain: Box::new(domain), body: Box::new(body) },
                                ty,
                                span,
                            ))
                        }
                        Quant::Sum => unreachable!("lowered above"),
                        Quant::All | Quant::Exists => Ok(self.mk(
                            K::Quant {
                                exists: *quant == Quant::Exists,
                                binders: lowered,
                                body: Box::new(body),
                            },
                            bool_ty,
                            span,
                        )),
                    }
                })();
                b.leave();
                result
            }
            ExprKind::Any { binders, .. } if binders.is_empty() => err(
                span,
                "`any { .. }` chooses between steps, in an action; for booleans write `||`",
            ),
            ExprKind::Any { .. } => err(span, ANY_IS_A_CHOICE),
            ExprKind::Random { .. } => err(
                e.span,
                "`random` is a terminal step of the model's next action, not a pure expression",
            ),
            ExprKind::Within { .. } => {
                err(span, "within(k) bounds a temporal property, not a value")
            }
            ExprKind::Closure { .. } => {
                err(span, "a closure is a predicate of a temporal property or a fairness")
            }
        }
    }

    fn elem_want(&self, want: Option<Ty>, f: impl Fn(&Type) -> Option<Ty>) -> Option<Ty> {
        want.and_then(|w| f(self.program.ty(w)))
    }

    /// Lowers items that must have one type: `want`, or the one they share, which is the first
    /// item's with `Nat` read as `Int` where another item's type differs.
    fn same_type(
        &mut self,
        b: &mut Body,
        items: &[Expr],
        want: Option<Ty>,
    ) -> R<(Vec<ir::Expr>, Ty)> {
        let mut ty = want;
        let mut first = None;
        let mut pre = None;
        if ty.is_none()
            && let Some((idx, item)) =
                items.iter().enumerate().find(|(_, i)| !self.needs_context(b, i))
        {
            let lowered = self.expr(b, item, None)?;
            first = Some(lowered.ty);
            ty = Some(self.sibling_ty(lowered.ty));
            pre = Some((idx, lowered));
        }
        let mut lowered = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
            let item = if pre.as_ref().is_some_and(|(i, _)| *i == idx) {
                pre.take().expect("cached item").1
            } else {
                self.expr(b, item, ty)?
            };
            ty = ty.or(Some(item.ty));
            lowered.push(item);
        }
        if let Some(first) = first {
            let joined = self.join_siblings(first, lowered.iter());
            let lowered = lowered.into_iter().map(|item| self.coerce_expr(b, item, joined));
            return Ok((lowered.collect(), joined));
        }
        Ok((lowered, ty.expect("an item")))
    }

    fn path_expr(&mut self, b: &mut Body, path: &ast::Path, want: Option<Ty>) -> R<ir::Expr> {
        use ir::ExprKind as K;
        let span = path.span;
        if let [name] = path.segments.as_slice()
            && let Some(local) = b.lookup(&name.text)
        {
            let ty = b.ty(local);
            return Ok(self.mk(K::Local(local), ty, span));
        }
        if let (unit, [name]) = self.scoped(path) {
            let key = format!("{}{}", self.units[unit].prefix, name.text);
            if let Some((id, _)) = self.consts.get(&key).copied() {
                let ty = self.const_ty(&key, name.span)?;
                return Ok(self.mk(K::Const(id), ty, span));
            }
        }
        if let [name] = path.segments.as_slice()
            && matches!(b.ctx, Ctx::Const { model: true })
            && let Some(atoms) = self.atoms.get(&name.text).cloned()
        {
            let atom = match want.map(|w| self.program.ty(w).clone()) {
                Some(Type::Def(id)) => atoms.iter().find(|(t, _)| *t == id).copied(),
                _ if atoms.len() == 1 => Some(atoms[0]),
                _ => None,
            };
            if let Some((ty_id, index)) = atom {
                let ty = self.intern(Type::Def(ty_id));
                return Ok(self.mk(K::Atom(ty_id, index), ty, span));
            }
        }
        if let Some((ty_id, index)) = self.resolve_ctor(path, want)? {
            let ty = self.intern(Type::Def(ty_id));
            let ctor = &self.variant_ctors(ty).expect("a variant").1[index as usize];
            if !ctor.fields.is_empty() {
                return err(
                    span,
                    format!(
                        "{} takes fields: `{}(..)` or `{} {{ .. }}`",
                        ctor.name, ctor.name, ctor.name
                    ),
                );
            }
            return Ok(self.mk(K::Ctor(ty_id, index, Vec::new()), ty, span));
        }
        let text = path.text();
        if self.callables.contains_key(&self.qualify(path)) {
            return err(span, format!("{text} is a function; call it: `{text}(..)`"));
        }
        if path.segments.len() == 1 && self.atoms.contains_key(&text) {
            return err(span, format!("{text} is an atom of the model; a spec can't name atoms"));
        }
        if path.segments.len() == 1 && self.used_ctor(b, &text) {
            let mut paths = Vec::new();
            for unit in &self.units {
                for (id, _) in
                    self.ctors.get(&format!("{}{text}", unit.prefix)).into_iter().flatten()
                {
                    paths.push(format!("{}::{text}", self.program.def(*id).name));
                }
            }
            return err(
                span,
                format!(
                    "{text} needs a type here, such as a field's or a parameter's: it's {}",
                    paths.join(" or ")
                ),
            );
        }
        err(span, format!("there's no {text} here"))
    }

    /// The constructor `path` names, if it names one: `Read`, `Pc::Read`, `None`.
    fn resolve_ctor(&mut self, path: &ast::Path, want: Option<Ty>) -> R<Option<(TypeId, u32)>> {
        let span = path.span;
        let (unit, rest) = self.scoped(path);
        let prefix = self.units[unit].prefix.clone();
        match rest {
            [name] => {
                if let Some(w) = want
                    && let Some((id, ctors)) = self.variant_ctors(w)
                    && let Some(i) = ctors.iter().position(|c| c.name == name.text)
                {
                    return Ok(Some((id, i as u32)));
                }
                if name.text == "None" || name.text == "Some" {
                    return err(
                        span,
                        format!(
                            "{} needs a type here, such as a field's or a parameter's",
                            name.text
                        ),
                    );
                }
                match self.ctors.get(&format!("{prefix}{}", name.text)).map(Vec::as_slice) {
                    Some([one]) => Ok(Some(*one)),
                    Some(many) if many.len() > 1 => {
                        let types: Vec<String> = many
                            .iter()
                            .map(|(id, _)| format!("{}::{}", self.program.def(*id).name, name.text))
                            .collect();
                        err(
                            span,
                            format!(
                                "{} is a constructor of several types; write {}",
                                name.text,
                                types.join(" or ")
                            ),
                        )
                    }
                    _ => Ok(None),
                }
            }
            [ty, name] => {
                let key = format!("{prefix}{}", ty.text);
                let id = match self.types.get(&key).copied() {
                    Some(TypeName::Def(id)) => id,
                    // `Color::Black`, where `type Color = lib::Color;`.
                    Some(TypeName::Alias(..)) => {
                        let aliased = self.type_named(&key, ty)?;
                        match *self.program.ty(aliased) {
                            Type::Def(id) => id,
                            _ => return Ok(None),
                        }
                    }
                    None => return Ok(None),
                };
                let TypeDefKind::Variant(ctors) = &self.program.def(id).kind else {
                    return Ok(None);
                };
                match ctors.iter().position(|c| c.name == name.text) {
                    Some(i) => Ok(Some((id, i as u32))),
                    None => err(name.span, format!("{} has no constructor {}", ty.text, name.text)),
                }
            }
            _ => Ok(None),
        }
    }

    fn struct_expr(
        &mut self,
        b: &mut Body,
        path: &ast::Path,
        fields: &[(ast::Ident, Option<Expr>)],
        base: Option<&Expr>,
        want: Option<Ty>,
        span: Span,
    ) -> R<ir::Expr> {
        use ir::ExprKind as K;
        let value_of = |this: &mut Self,
                        b: &mut Body,
                        name: &ast::Ident,
                        value: &Option<Expr>,
                        ty: Ty| match value {
            Some(v) => this.expr(b, v, Some(ty)),
            None => {
                let local_path = ast::Path { segments: vec![name.clone()], span: name.span };
                let e = this.path_expr(b, &local_path, Some(ty))?;
                this.expect_ty(e.ty, ty, name.span)?;
                Ok(this.coerce_expr(b, e, ty))
            }
        };
        // `Self`: the struct of the `impl` the body is in.
        let this = match path.segments.as_slice() {
            [name] if name.text == "Self" => match b.owner.map(|ty| self.program.ty(ty).clone()) {
                Some(Type::Def(id)) => Some((id, name)),
                _ => {
                    return err(
                        path.span,
                        "`Self` is the type of an `impl`, and this isn't in one",
                    );
                }
            },
            _ => None,
        };
        // A struct.
        let named = match this {
            Some(found) => Some(found),
            None => match self.scoped(path) {
                (unit, [name]) => {
                    let key = format!("{}{}", self.units[unit].prefix, name.text);
                    match self.types.get(&key).copied() {
                        Some(TypeName::Def(id)) => Some((id, name)),
                        _ => None,
                    }
                }
                _ => None,
            },
        };
        if let Some((id, name)) = named
            && let TypeDefKind::Struct(decls) = self.program.def(id).kind.clone()
        {
            let ty = self.intern(Type::Def(id));
            let mut given: Vec<Option<ir::Expr>> = vec![None; decls.len()];
            // The fields in the order written, which an update applies them in.
            let mut order = Vec::new();
            for (field, value) in fields {
                let Some(i) = decls.iter().position(|d| d.name == field.text) else {
                    if self.derived_field(id, &field.text).is_some() {
                        let message = format!(
                            "{} is derived from {}'s other fields, so a struct doesn't give it",
                            field.text, name.text
                        );
                        return err(field.span, message);
                    }
                    return err(field.span, format!("{} has no field {}", name.text, field.text));
                };
                if given[i].is_some() {
                    return err(field.span, format!("field {} is given twice", field.text));
                }
                given[i] = Some(value_of(self, b, field, value, decls[i].ty)?);
                order.push(i);
            }
            if let Some(base) = base {
                let base = self.expr(b, base, Some(ty))?;
                let updates = order
                    .into_iter()
                    .map(|i| {
                        let value = given[i].take().expect("given");
                        (vec![ir::PathStep::Field(i as u32)], value)
                    })
                    .collect();
                return Ok(self.update(base, updates, ty, span));
            }
            if let Some(i) = given.iter().position(Option::is_none) {
                return err(
                    span,
                    format!(
                        "{} needs field {}, or `..base` for the rest: `{} {{ ..base, f: e }}`",
                        name.text, decls[i].name, name.text
                    ),
                );
            }
            return Ok(self.mk(
                K::Struct(id, given.into_iter().map(|v| v.expect("given")).collect()),
                ty,
                span,
            ));
        }
        // A constructor with named fields.
        let Some((id, index)) = self.resolve_ctor(path, want)? else {
            return err(path.span, format!("there's no struct or constructor {}", path.text()));
        };
        if base.is_some() {
            return err(span, "`..base` is for structs, not constructors");
        }
        let ty = self.intern(Type::Def(id));
        let ctor = self.variant_ctors(ty).expect("a variant").1[index as usize].clone();
        let mut given: Vec<Option<ir::Expr>> = vec![None; ctor.fields.len()];
        for (field, value) in fields {
            let Some(i) = ctor.fields.iter().position(|d| d.name == field.text) else {
                return err(field.span, format!("{} has no field {}", ctor.name, field.text));
            };
            if given[i].is_some() {
                return err(field.span, format!("field {} is given twice", field.text));
            }
            given[i] = Some(value_of(self, b, field, value, ctor.fields[i].ty)?);
        }
        if let Some(i) = given.iter().position(Option::is_none) {
            return err(span, format!("{} needs field {}", ctor.name, ctor.fields[i].name));
        }
        Ok(self.mk(
            K::Ctor(id, index, given.into_iter().map(|v| v.expect("given")).collect()),
            ty,
            span,
        ))
    }

    fn positional(&mut self, args: &[ast::Arg]) -> R<()> {
        match args.iter().find(|a| a.name.is_some()) {
            Some(a) => {
                err(a.name.as_ref().expect("named").span, "this call takes no named arguments")
            }
            None => Ok(()),
        }
    }

    fn call_args(
        &mut self,
        b: &mut Body,
        args: &[ast::Arg],
        params: &[Ty],
        name: &str,
        span: Span,
    ) -> R<Vec<ir::Expr>> {
        self.positional(args)?;
        if args.len() != params.len() {
            return err(
                span,
                format!("{name} takes {} arguments, not {}", params.len(), args.len()),
            );
        }
        args.iter().zip(params).map(|(a, p)| self.expr(b, &a.value, Some(*p))).collect()
    }

    fn call_expr(
        &mut self,
        b: &mut Body,
        callee: &Expr,
        args: &[ast::Arg],
        want: Option<Ty>,
        span: Span,
    ) -> R<ir::Expr> {
        use ir::ExprKind as K;
        let ExprKind::Path(path) = &callee.kind else {
            return err(callee.span, "only a named function can be called");
        };
        let text = path.text();
        match text.as_str() {
            "maps" => {
                self.positional(args)?;
                let [keys, values] = args else {
                    return err(span, "maps takes a set of keys and a set of values");
                };
                let keys = self.expr(b, &keys.value, None)?;
                let values = self.expr(b, &values.value, None)?;
                let (Type::Set(k), Type::Set(v)) =
                    (self.program.ty(keys.ty).clone(), self.program.ty(values.ty).clone())
                else {
                    return err(span, "maps takes a set of keys and a set of values");
                };
                let map = self.intern(Type::Map(k, v));
                let ty = self.intern(Type::Set(map));
                return Ok(self.mk(K::Builtin(ir::Builtin::Maps, vec![keys, values]), ty, span));
            }
            "enabled" => {
                self.positional(args)?;
                let [arg] = args else { return err(span, "enabled takes one action call") };
                let Some(call) = self.action_call(b, &arg.value)? else {
                    return err(
                        arg.value.span,
                        "enabled takes an action call: `enabled(self.step(p))`",
                    );
                };
                let ty = self.bool_ty();
                return Ok(self.mk(K::Enabled(call.action, call.args), ty, span));
            }
            "steps_to" => {
                self.positional(args)?;
                let [call, target] = args else {
                    return err(span, "steps_to takes an action call and a state");
                };
                let Some(call) = self.action_call(b, &call.value)? else {
                    return err(
                        call.value.span,
                        "steps_to takes an action call: `steps_to(self.step(p), next)`",
                    );
                };
                let target_span = target.value.span;
                let target = self.expr(b, &target.value, Some(call.state))?;
                self.expect_ty(target.ty, call.state, target_span)?;
                let taken =
                    make::Taken { action: call.action, params: call.params, state: call.state };
                let make = make::Make { bool_ty: self.bool_ty(), at: self.sp(span) };
                let to = self.action_to(make, &taken, None);
                let mut args = call.args;
                args.push(target);
                return Ok(self.mk(K::Enabled(to, args), make.bool_ty, span));
            }
            "one_of" => return err(span, "one_of chooses in an action: `let x = one_of(s);`"),
            "always" | "eventually" | "leads_to" | "weakly_fair" | "strongly_fair" => {
                return err(
                    span,
                    format!(
                        "{text} makes a formula, in a function to `Temporal` or a model's fairness"
                    ),
                );
            }
            _ => {}
        }
        // `Some(x)` and constructors with positional fields.
        if (text == "Some" || text == "Option::Some")
            && !matches!(want.map(|w| self.variant_ctors(w).map(|(id, _)| id)), Some(Some(id)) if self.option_inner.contains_key(&id))
        {
            self.positional(args)?;
            let [arg] = args else { return err(span, "Some takes one value") };
            let value = self.expr(b, &arg.value, None)?;
            let ty = self.option(value.ty);
            let Type::Def(id) = *self.program.ty(ty) else { unreachable!("an option is a def") };
            return Ok(self.mk(K::Ctor(id, 1, vec![value]), ty, span));
        }
        let want_for_ctor = want;
        let key = self.qualify(path);
        if !self.callables.contains_key(&key)
            && let Some((id, index)) = self.resolve_ctor(path, want_for_ctor)?
        {
            let ty = self.intern(Type::Def(id));
            let ctor = self.variant_ctors(ty).expect("a variant").1[index as usize].clone();
            let params: Vec<Ty> = ctor.fields.iter().map(|f| f.ty).collect();
            let args = self.call_args(b, args, &params, &ctor.name, span)?;
            return Ok(self.mk(K::Ctor(id, index, args), ty, span));
        }
        match self.callables.get(&key).cloned() {
            Some(Callable::Fn { id, params, ret }) => {
                let args = self.call_args(b, args, &params, &text, span)?;
                Ok(self.mk(K::Call(id, args), ret, span))
            }
            Some(Callable::Action { .. }) => {
                err(span, format!("{text} is an action: it takes a step, in an action"))
            }
            Some(Callable::Formula { .. }) => {
                err(span, format!("{text} is a formula, for a model's properties or fairness"))
            }
            None => err(path.span, format!("there's no function {text}")),
        }
    }

    fn method_expr(
        &mut self,
        b: &mut Body,
        receiver: &Expr,
        method: &ast::Ident,
        args: &[ast::Arg],
        span: Span,
    ) -> R<ir::Expr> {
        use ir::{Builtin as B, ExprKind as K};
        let recv = self.expr(b, receiver, None)?;
        let name = method.text.as_str();
        if let Type::Def(id) = *self.program.ty(recv.ty) {
            let key = format!("{}::{}", self.program.def(id).name, name);
            match self.callables.get(&key).cloned() {
                Some(Callable::Fn { id, params, ret })
                    if !params.is_empty() && params[0] == recv.ty =>
                {
                    let mut lowered = vec![recv];
                    lowered.extend(self.call_args(b, args, &params[1..], &key, span)?);
                    return Ok(self.mk(K::Call(id, lowered), ret, span));
                }
                Some(Callable::Action { .. }) => {
                    return err(
                        span,
                        format!(
                            "{key} is an action: it takes a step, in an action, `enabled(..)` \
                             or `steps_to(..)`"
                        ),
                    );
                }
                _ => {
                    return err(
                        method.span,
                        format!("{} has no method {name}", self.show(recv.ty)),
                    );
                }
            }
        }
        let builtin = |this: &mut Self,
                       b: &mut Body,
                       builtin: B,
                       params: &[Ty],
                       ret: Ty,
                       recv: ir::Expr|
         -> R<ir::Expr> {
            let mut lowered = vec![recv];
            lowered.extend(this.call_args(b, args, params, name, span)?);
            Ok(this.mk(K::Builtin(builtin, lowered), ret, span))
        };
        let int = self.int_ty();
        let bool_ty = self.bool_ty();
        let recv_ty = recv.ty;
        if let Some((op, ret, rhs)) = self.bitvec_method(recv_ty, method)? {
            return builtin(self, b, B::BitVec(op), rhs.as_slice(), ret, recv);
        }
        match (self.program.ty(recv_ty).clone(), name) {
            (Type::Set(_) | Type::Map(..) | Type::Seq(_), "len") => {
                builtin(self, b, B::Len, &[], int, recv)
            }
            (Type::Set(_) | Type::Map(..) | Type::Seq(_), "is_empty") => {
                let len = builtin(self, b, B::Len, &[], int, recv)?;
                let zero = self.mk(K::Int(0), int, span);
                Ok(self.mk(K::Binary(ir::BinOp::Eq, Box::new(len), Box::new(zero)), bool_ty, span))
            }
            (Type::Set(_), "subsets") => {
                let ty = self.intern(Type::Set(recv_ty));
                builtin(self, b, B::Subsets, &[], ty, recv)
            }
            (Type::Set(inner), "flatten") => match self.program.ty(inner).clone() {
                Type::Set(_) => builtin(self, b, B::UnionAll, &[], inner, recv),
                _ => err(method.span, "flatten is for a set of sets"),
            },
            (Type::Set(inner), "min" | "max") if self.is_int(inner) => {
                let ret = if matches!(self.program.ty(inner), Type::Nat) { inner } else { int };
                builtin(self, b, if name == "min" { B::Min } else { B::Max }, &[], ret, recv)
            }
            (Type::Int | Type::Range { .. }, "to_nat") => {
                let nat = self.nat_ty();
                builtin(self, b, B::ToNat, &[], nat, recv)
            }
            (Type::Map(k, _), "keys") => {
                let ty = self.intern(Type::Set(k));
                builtin(self, b, B::Keys, &[], ty, recv)
            }
            (Type::Map(k, _), "contains_key") => {
                let probe = self.probe_ty(k);
                builtin(self, b, B::HasKey, &[probe], bool_ty, recv)
            }
            (Type::Map(k, _), "remove") => {
                let probe = self.probe_ty(k);
                builtin(self, b, B::Remove, &[probe], recv_ty, recv)
            }
            (Type::Map(k, v), "update") => self.update_method(b, recv, args, &[k, v], span),
            (Type::Seq(t), "update") => self.update_method(b, recv, args, &[int, t], span),
            (Type::Seq(t), "push") => builtin(self, b, B::Push, &[t], recv_ty, recv),
            (Type::Seq(t), "head") => builtin(self, b, B::Head, &[], t, recv),
            (Type::Seq(_), "tail") => builtin(self, b, B::Tail, &[], recv_ty, recv),
            (Type::Seq(_), "slice") => builtin(self, b, B::Slice, &[int, int], recv_ty, recv),
            (Type::Seq(t), "elements") => {
                let ty = self.intern(Type::Set(t));
                builtin(self, b, B::Elements, &[], ty, recv)
            }
            _ => err(method.span, format!("{} has no method {name}", self.show(recv_ty))),
        }
    }

    /// `m.update(k, v)`: `m` with `k` added or its value replaced, and `s.update(i, v)`:
    /// `s` with its element at `i` replaced.
    fn update_method(
        &mut self,
        b: &mut Body,
        recv: ir::Expr,
        args: &[ast::Arg],
        params: &[Ty; 2],
        span: Span,
    ) -> R<ir::Expr> {
        let mut lowered = self.call_args(b, args, params, "update", span)?.into_iter();
        let (Some(key), Some(value)) = (lowered.next(), lowered.next()) else {
            unreachable!("call_args checks the arguments' count")
        };
        let ty = recv.ty;
        Ok(self.update(recv, vec![(vec![ir::PathStep::Index(key)], value)], ty, span))
    }

    /// `base` with each path set to its value, in order, as one [`ir::ExprKind::Update`]
    /// whose paths go as deep as they can: the engine writes a path in place.
    ///
    /// An update of an update is one update, with the inner steps first. A step whose value
    /// updates the place the step writes, as `participant: self.participant.update(i, ..)`
    /// in `Self { ..self, .. }` does, is that update's steps under the step's path, unless an
    /// earlier step may have written to the place, so that it reads what it did before them.
    fn update(
        &self,
        base: ir::Expr,
        steps: Vec<(Vec<ir::PathStep>, ir::Expr)>,
        ty: Ty,
        span: Span,
    ) -> ir::Expr {
        let (base, mut all) = match base.kind {
            ir::ExprKind::Update { base, updates } => (*base, updates),
            _ => (base, Vec::new()),
        };
        for (path, value) in steps {
            let place = place(&base, &path);
            let flat = match value.kind {
                ir::ExprKind::Update { base: inner, updates }
                    if same(&inner, &place)
                        && !all.iter().any(|(earlier, _)| overlap(earlier, &path)) =>
                {
                    updates
                        .into_iter()
                        .map(|(rest, v)| ([path.clone(), rest].concat(), v))
                        .collect()
                }
                kind => vec![(path, ir::Expr { kind, ..value })],
            };
            all.extend(flat);
        }
        self.mk(ir::ExprKind::Update { base: Box::new(base), updates: all }, ty, span)
    }

    /// Lowers a left-associated `&&` or `||` chain iteratively so long chains use O(1) stack
    /// while charging exact IR depth to the leftmost operand and every RHS.
    fn bool_chain(
        &mut self,
        b: &mut Body,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
    ) -> R<ir::Expr> {
        let bool_ty = self.bool_ty();
        let ir_op = if op == BinaryOp::And { ir::BinOp::And } else { ir::BinOp::Or };
        let mut tail = vec![(rhs, span)];
        let mut cur = lhs;
        while let ExprKind::Binary { op: op2, lhs: l2, rhs: r2 } = &cur.kind
            && *op2 == op
        {
            if self.depth + tail.len() * COST_CHAIN >= MAX_EXPR_DEPTH {
                return err(cur.span, too_deep_message());
            }
            tail.push((r2, cur.span));
            cur = l2;
        }
        let saved = self.depth;
        self.depth += tail.len() * COST_CHAIN;
        let res = (|| {
            let mut acc = self.expr(b, cur, Some(bool_ty))?;
            for (r, s) in tail.into_iter().rev() {
                self.depth -= COST_CHAIN;
                let r = self.expr(b, r, Some(bool_ty))?;
                acc = self.mk(ir::ExprKind::Binary(ir_op, Box::new(acc), Box::new(r)), bool_ty, s);
            }
            Ok(acc)
        })();
        self.depth = saved;
        res
    }

    /// Lowers a left-associated `+`/`*`/`/`/`%` chain iteratively so long chains use O(1) stack
    /// while charging exact IR depth to the leftmost operand and every RHS.
    fn int_chain(
        &mut self,
        b: &mut Body,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
    ) -> R<ir::Expr> {
        let int = self.int_ty();
        let mut tail = vec![(rhs, span)];
        let mut cur = lhs;
        while let ExprKind::Binary { op: op2, lhs: l2, rhs: r2 } = &cur.kind
            && *op2 == op
        {
            if self.depth + tail.len() * COST_CHAIN >= MAX_EXPR_DEPTH {
                return err(cur.span, too_deep_message());
            }
            tail.push((r2, cur.span));
            cur = l2;
        }
        let saved = self.depth;
        self.depth += tail.len() * COST_CHAIN;
        let res = (|| {
            let mut acc = self.expr(b, cur, None)?;
            let operand = if matches!(self.program.ty(acc.ty), Type::BitVec(_)) {
                acc.ty
            } else {
                self.expect_ty(acc.ty, int, cur.span)?;
                int
            };
            for (r, s) in tail.into_iter().rev() {
                self.depth -= COST_CHAIN;
                let r = self.expr(b, r, Some(operand))?;
                acc = self.binary_values(op, acc, r, s)?;
            }
            Ok(acc)
        })();
        self.depth = saved;
        res
    }

    /// Lowers an `if ... else if ... else ...` expression chain iteratively, preserving
    /// exact IR depth accounting, branch type soundness, and left-to-right error order.
    fn if_expr(&mut self, b: &mut Body, root: &Expr, want: Option<Ty>) -> R<ir::Expr> {
        let bool_ty = self.bool_ty();
        let mut branches: Vec<(&Expr, &ast::Block, Span)> = Vec::new();
        let mut cur = root;
        let final_else = loop {
            let ExprKind::If { cond, then, otherwise } = &cur.kind else {
                break cur;
            };
            if self.depth + branches.len() * COST_ELIF > MAX_EXPR_DEPTH {
                return err(cur.span, too_deep_message());
            }
            let Some(otherwise) = otherwise else {
                return err(cur.span, "an `if` that has a value needs an `else`");
            };
            branches.push((cond, then, cur.span));
            cur = otherwise;
        };
        let saved = self.depth;
        let res = self.lower_if_branches(b, &branches, final_else, want, bool_ty);
        self.depth = saved;
        res
    }

    fn lower_if_branches(
        &mut self,
        b: &mut Body,
        branches: &[(&Expr, &ast::Block, Span)],
        final_else: &Expr,
        want: Option<Ty>,
        bool_ty: Ty,
    ) -> R<ir::Expr> {
        let final_else = match &final_else.kind {
            ExprKind::Block(bl) if bl.stmts.is_empty() => &bl.tail,
            _ => final_else,
        };
        let saved = self.depth;
        // When `want` is unknown and the first branch needs context (e.g. `if c { None } else
        // { Some(x) }`), peek ahead to the first self-typed branch so every branch gets `ty`.
        let mut ty = want;
        let mut first = None;
        let mut lowered_then: Vec<Option<ir::Expr>> = vec![None; branches.len()];
        let mut lowered_else: Option<ir::Expr> = None;
        if ty.is_none() && self.needs_context(b, &branches[0].1.tail) {
            if let Some(i) = branches.iter().position(|(_, bl, _)| !self.needs_context(b, &bl.tail))
            {
                self.depth = saved + i * COST_ELIF;
                let e = self.block(b, branches[i].1, None)?;
                first = Some(e.ty);
                ty = Some(self.sibling_ty(e.ty));
                lowered_then[i] = Some(e);
            } else if !self.needs_context(b, final_else) {
                self.depth = saved + (branches.len() - 1) * COST_ELIF;
                let e = self.expr(b, final_else, None)?;
                first = Some(e.ty);
                ty = Some(self.sibling_ty(e.ty));
                lowered_else = Some(e);
            }
        }
        let mut conds = Vec::with_capacity(branches.len());
        for (i, (cond, bl, _)) in branches.iter().enumerate() {
            self.depth = saved + i * COST_ELIF;
            conds.push(self.expr(b, cond, Some(bool_ty))?);
            if lowered_then[i].is_none() {
                let e = self.block(b, bl, ty)?;
                if ty.is_none() {
                    first = Some(e.ty);
                    ty = Some(self.sibling_ty(e.ty));
                }
                lowered_then[i] = Some(e);
            }
        }
        self.depth = saved + (branches.len() - 1) * COST_ELIF;
        let mut acc = match lowered_else {
            Some(e) => e,
            None => self.expr(b, final_else, ty)?,
        };
        if let Some(first) = first {
            let branches = lowered_then.iter().flatten().chain(std::iter::once(&acc));
            let joined = self.join_siblings(first, branches);
            for then in lowered_then.iter_mut() {
                *then = then.take().map(|e| self.coerce_expr(b, e, joined));
            }
            acc = self.coerce_expr(b, acc, joined);
        }
        let mut out_ty = lowered_then[0].as_ref().expect("branch").ty;
        let int = self.int_ty();
        for branch in lowered_then.iter().flatten().chain(std::iter::once(&acc)) {
            if branch.ty != out_ty && self.is_int(out_ty) && self.is_int(branch.ty) {
                out_ty = int;
            }
        }
        for ((cond, then), (_, _, span)) in conds.into_iter().zip(lowered_then).zip(branches).rev()
        {
            let then = then.expect("lowered branch");
            acc = self.mk(
                ir::ExprKind::If {
                    cond: Box::new(cond),
                    then: Box::new(then),
                    otherwise: Box::new(acc),
                },
                out_ty,
                *span,
            );
        }
        Ok(acc)
    }

    fn binary(
        &mut self,
        b: &mut Body,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        want: Option<Ty>,
        span: Span,
    ) -> R<ir::Expr> {
        use ir::{BinOp as O, ExprKind as K};
        let bool_ty = self.bool_ty();
        let mk = |this: &Self, op, l: ir::Expr, r: ir::Expr, ty| {
            this.mk(K::Binary(op, Box::new(l), Box::new(r)), ty, span)
        };
        match op {
            BinaryOp::And | BinaryOp::Or => self.bool_chain(b, op, lhs, rhs, span),
            BinaryOp::Add | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem if matches!(&lhs.kind, ExprKind::Binary { op: op2, .. } if *op2 == op) => {
                self.int_chain(b, op, lhs, rhs, span)
            }
            BinaryOp::Sub | BinaryOp::Union | BinaryOp::Intersect | BinaryOp::Concat if matches!(&lhs.kind, ExprKind::Binary { op: op2, .. } if *op2 == op) => {
                self.typed_chain(b, op, lhs, rhs, want, span)
            }
            BinaryOp::Implies => {
                let l = self.expr(b, lhs, Some(bool_ty))?;
                let r = self.expr(b, rhs, Some(bool_ty))?;
                Ok(mk(self, O::Implies, l, r, bool_ty))
            }
            BinaryOp::In => {
                let (l, r) = if self.needs_context(b, rhs) {
                    let l = self.expr(b, lhs, None)?;
                    let set = self.intern(Type::Set(l.ty));
                    (l, self.expr(b, rhs, Some(set))?)
                } else {
                    let r = self.expr(b, rhs, None)?;
                    let Type::Set(elem) = *self.program.ty(r.ty) else {
                        return err(
                            rhs.span,
                            format!("`in` takes a set, not a {}", self.show(r.ty)),
                        );
                    };
                    let probe = self.probe_ty(elem);
                    (self.expr(b, lhs, Some(probe))?, r)
                };
                Ok(mk(self, O::In, l, r, bool_ty))
            }
            _ => {
                // `|`, `&`, `-` and `++` on sets and sequences give their operands' type, so
                // the expected type is the operands'. `-` and `&` only drop elements, so a
                // `Nat` they expect is checked on their result, not on what they drop.
                let keeps = matches!(
                    op,
                    BinaryOp::Union | BinaryOp::Intersect | BinaryOp::Sub | BinaryOp::Concat
                ) && want
                    .is_some_and(|w| matches!(self.program.ty(w), Type::Set(_) | Type::Seq(_)));
                let (l, r) = if keeps {
                    let left = want.map(|w| self.operand_ty(op, w));
                    let l = self.expr(b, lhs, left)?;
                    let right = self.operand_ty(op, l.ty);
                    let r = self.expr(b, rhs, Some(right))?;
                    (l, r)
                } else {
                    self.pair(b, lhs, rhs)?
                };
                self.binary_values(op, l, r, span)
            }
        }
    }

    /// Lowers a left-associated `-`/`|`/`&`/`++` chain iteratively so long chains use O(1)
    /// stack while preserving exact type inference, option coercion, and IR depth accounting.
    fn typed_chain(
        &mut self,
        b: &mut Body,
        op: BinaryOp,
        lhs: &Expr,
        rhs: &Expr,
        want: Option<Ty>,
        span: Span,
    ) -> R<ir::Expr> {
        let keeps = want.is_some_and(|w| matches!(self.program.ty(w), Type::Set(_) | Type::Seq(_)));
        let mut tail = vec![(rhs, span)];
        let mut cur = lhs;
        while let ExprKind::Binary { op: op2, lhs: l2, rhs: r2 } = &cur.kind
            && *op2 == op
        {
            if self.depth + tail.len() * COST_CHAIN >= MAX_EXPR_DEPTH {
                return err(cur.span, too_deep_message());
            }
            tail.push((r2, cur.span));
            cur = l2;
        }
        let (first_rhs, first_span) = tail.pop().expect("at least one link");
        let saved = self.depth;
        self.depth = saved + tail.len() * COST_CHAIN;
        let res = (|| {
            let (l, r) = if keeps {
                let left = want.map(|w| self.operand_ty(op, w));
                let l = self.expr(b, cur, left)?;
                let right = self.operand_ty(op, l.ty);
                let r = self.expr(b, first_rhs, Some(right))?;
                (l, r)
            } else {
                self.pair(b, cur, first_rhs)?
            };
            let mut acc = self.binary_values(op, l, r, first_span)?;
            for (r_ast, link_span) in tail.into_iter().rev() {
                self.depth -= COST_CHAIN;
                let (l, r) = if keeps {
                    let right = self.operand_ty(op, acc.ty);
                    let r = self.expr(b, r_ast, Some(right))?;
                    (acc, r)
                } else {
                    self.pair_rhs(b, acc, r_ast)?
                };
                acc = self.binary_values(op, l, r, link_span)?;
            }
            Ok(acc)
        })();
        self.depth = saved;
        res
    }

    fn binary_values(&mut self, op: BinaryOp, l: ir::Expr, r: ir::Expr, span: Span) -> R<ir::Expr> {
        if matches!(self.program.ty(l.ty), Type::BitVec(_))
            && let Some((op, comparison)) = bitvec::binary(op)
        {
            let ty = if comparison { self.bool_ty() } else { l.ty };
            return Ok(self.bv(op, vec![l, r], ty, span));
        }
        let (op, ty) = self.resolve_binary_op(op, l.ty, span)?;
        let ty = if self.is_int(ty) {
            self.arithmetic_ty(op, &l, &r, ty)
        } else if matches!(op, ir::BinOp::Union | ir::BinOp::Concat) && l.ty != r.ty {
            self.sibling_ty(ty)
        } else {
            ty
        };
        Ok(self.mk(ir::ExprKind::Binary(op, Box::new(l), Box::new(r)), ty, span))
    }

    fn resolve_binary_op(&mut self, op: BinaryOp, lty: Ty, span: Span) -> R<(ir::BinOp, Ty)> {
        use ir::BinOp as O;
        let bool_ty = self.bool_ty();
        let int = self.int_ty();
        let lt = self.program.ty(lty);
        let set = matches!(lt, Type::Set(_));
        let numeric = self.is_int(lty);
        match op {
            BinaryOp::Eq => Ok((O::Eq, bool_ty)),
            BinaryOp::Ne => Ok((O::Ne, bool_ty)),
            BinaryOp::Le if set => Ok((O::Subset, bool_ty)),
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge if numeric => Ok((
                match op {
                    BinaryOp::Lt => O::Lt,
                    BinaryOp::Le => O::Le,
                    BinaryOp::Gt => O::Gt,
                    _ => O::Ge,
                },
                bool_ty,
            )),
            BinaryOp::Sub if set => Ok((O::Diff, lty)),
            BinaryOp::Union if set => Ok((O::Union, lty)),
            BinaryOp::Intersect if set => Ok((O::Intersect, lty)),
            BinaryOp::Concat if matches!(lt, Type::Seq(_)) => Ok((O::Concat, lty)),
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Rem
                if numeric =>
            {
                Ok((
                    match op {
                        BinaryOp::Add => O::Add,
                        BinaryOp::Sub => O::Sub,
                        BinaryOp::Mul => O::Mul,
                        BinaryOp::Div => O::Div,
                        _ => O::Rem,
                    },
                    int,
                ))
            }
            _ => err(span, format!("`{}` doesn't apply to a {}", op.text(), self.show(lty))),
        }
    }

    /// Whether an expression's type comes only from where it is, alone or in a block: `None`,
    /// `{}`, `[]`, a constructor of a used file's type, which the expected type names, and
    /// `Some(..)`, sets, sequences and `if`s of those.
    fn needs_context(&self, b: &Body, e: &Expr) -> bool {
        crate::grow_stack(|| self.needs_context_inner(b, e))
    }

    fn needs_context_inner(&self, b: &Body, e: &Expr) -> bool {
        let used_ctor = |p: &ast::Path| matches!(p.segments.as_slice(), [name] if self.used_ctor(b, &name.text));
        match &e.kind {
            ExprKind::Path(p) => p.text() == "None" || used_ctor(p),
            ExprKind::Struct { path, .. } => used_ctor(path),
            ExprKind::Set(items) | ExprKind::Seq(items) => {
                items.iter().all(|item| self.needs_context(b, item))
            }
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Path(p) if p.text() == "Some" => {
                    matches!(args.as_slice(), [arg] if self.needs_context(b, &arg.value))
                }
                ExprKind::Path(p) => used_ctor(p),
                _ => false,
            },
            ExprKind::If { then, otherwise: Some(otherwise), .. } => {
                self.needs_context(b, &then.tail) && self.needs_context(b, otherwise)
            }
            ExprKind::Block(block) => block.stmts.is_empty() && self.needs_context(b, &block.tail),
            _ => false,
        }
    }

    /// Whether `name` can only be a constructor of a used file's type: here it's no local,
    /// constant or constructor, and a used file has a constructor of that name.
    fn used_ctor(&self, b: &Body, name: &str) -> bool {
        let prefix = &self.unit().prefix;
        let here = format!("{prefix}{name}");
        b.lookup(name).is_none()
            && !self.consts.contains_key(&here)
            && !self.ctors.contains_key(&here)
            && self.units.iter().any(|u| {
                u.prefix != *prefix && self.ctors.contains_key(&format!("{}{name}", u.prefix))
            })
    }

    /// Two operands of one type: the one that says its type is lowered first.
    fn pair(&mut self, b: &mut Body, lhs: &Expr, rhs: &Expr) -> R<(ir::Expr, ir::Expr)> {
        if self.needs_context(b, lhs) && !self.needs_context(b, rhs) {
            let r = self.expr(b, rhs, None)?;
            let l = self.expr(b, lhs, Some(r.ty))?;
            return Ok((l, r));
        }
        let l = self.expr(b, lhs, None)?;
        self.pair_rhs(b, l, rhs)
    }

    /// Lowers the right operand of a pair whose left operand `l` is already lowered.
    fn pair_rhs(&mut self, b: &mut Body, l: ir::Expr, rhs: &Expr) -> R<(ir::Expr, ir::Expr)> {
        let context = self.sibling_ty(l.ty);
        let r = self.expr_inner(b, rhs, Some(context))?;
        self.expect_ty(r.ty, context, rhs.span)?;
        if self.needs_coerce(r.ty, l.ty) || self.needs_coerce(l.ty, r.ty) {
            // Coerce both sides up to their erased common type (e.g. `Option<Int>`) so
            // comparing `Option<0..=3>` with `Option<Int>` never truncates an out-of-range
            // `Option<Int>` value into a narrow range's `Option` type, and comparing a `Nat`
            // with a negative `Int` is false rather than a failed boundary.
            let common = self.erase(l.ty);
            let l = self.coerce_expr(b, l, common);
            let r = self.coerce_expr(b, r, common);
            return Ok((l, r));
        }
        Ok((l, r))
    }

    /// A block as an expression: its `let`s, then its value.
    fn block(&mut self, b: &mut Body, block: &ast::Block, want: Option<Ty>) -> R<ir::Expr> {
        b.enter();
        let result = self.stmts(b, &block.stmts, &block.tail, want);
        b.leave();
        result
    }

    fn stmts(
        &mut self,
        b: &mut Body,
        stmts: &[Stmt],
        tail: &Expr,
        want: Option<Ty>,
    ) -> R<ir::Expr> {
        let mut all_lets = Vec::new();
        for stmt in stmts {
            let span = stmt_span(stmt);
            if self.depth + all_lets.len() >= MAX_EXPR_DEPTH {
                return err(span, too_deep_message());
            }
            match stmt {
                Stmt::Require { span, .. } | Stmt::RequireLet { span, .. } => {
                    return err(
                        *span,
                        "`require` is a guard of an action; a function has no guards",
                    );
                }
                Stmt::Let { pattern, ty, value, span } => {
                    let ty = match ty {
                        Some(t) => Some(self.ty(t)?),
                        None => None,
                    };
                    let value = self.expr(b, value, ty)?;
                    all_lets.extend(self.let_pattern(b, pattern, value, *span)?);
                }
            }
        }
        let added = all_lets.len();
        self.depth += added;
        let body = self.expr(b, tail, want);
        self.depth -= added;
        Ok(with_lets(all_lets, body?))
    }

    /// The bindings of `let pattern = value`, in order: a name, or a tuple of them.
    fn let_pattern(
        &mut self,
        b: &mut Body,
        pattern: &ast::Pattern,
        value: ir::Expr,
        span: Span,
    ) -> R<Vec<(LocalId, ir::Expr)>> {
        match &pattern.kind {
            PatternKind::Path(p) if p.segments.len() == 1 => {
                let local = b.bind(&p.text(), value.ty, pattern.span);
                Ok(vec![(local, value)])
            }
            PatternKind::Wild => {
                let local = b.bind("_", value.ty, pattern.span);
                Ok(vec![(local, value)])
            }
            PatternKind::Tuple(items) => {
                let Type::Tuple(types) = self.program.ty(value.ty).clone() else {
                    return err(
                        pattern.span,
                        format!(
                            "this pattern is a tuple, and the value is a {}",
                            self.show(value.ty)
                        ),
                    );
                };
                if types.len() != items.len() {
                    return err(pattern.span, format!("the tuple has {} components", types.len()));
                }
                let tuple_ty = value.ty;
                let tmp = b.bind("(tuple)", tuple_ty, pattern.span);
                let mut out = vec![(tmp, value)];
                for (i, (item, ty)) in items.iter().zip(types).enumerate() {
                    let whole = self.mk(ir::ExprKind::Local(tmp), tuple_ty, span);
                    let part =
                        self.mk(ir::ExprKind::Component(Box::new(whole), i as u32), ty, item.span);
                    out.extend(self.let_pattern(b, item, part, span)?);
                }
                Ok(out)
            }
            _ => err(
                pattern.span,
                "a `let` binds a name or a tuple of names; use `match` for the rest",
            ),
        }
    }

    fn domain(&mut self, b: &mut Body, domain: &ast::Domain) -> R<(ir::Domain, Ty)> {
        self.domain_want(b, domain, None)
    }

    fn domain_want(
        &mut self,
        b: &mut Body,
        domain: &ast::Domain,
        elem_want: Option<Ty>,
    ) -> R<(ir::Domain, Ty)> {
        match domain {
            ast::Domain::In(set) => self.set_domain(b, set, elem_want),
            ast::Domain::Type(t) => {
                let ty = self.ty(t)?;
                if matches!(self.program.ty(ty), Type::BitVec(_)) {
                    return err(
                        t.span,
                        "cannot enumerate the full fixed-width type; supply a finite set with `x in s`",
                    );
                }
                if !self.program.finite(ty) {
                    return err(
                        t.span,
                        format!(
                            "{} has infinitely many values; bind `x in s` instead",
                            self.show(ty)
                        ),
                    );
                }
                Ok((ir::Domain::Type(ty), ty))
            }
        }
    }

    fn set_domain(
        &mut self,
        b: &mut Body,
        set: &Expr,
        elem_want: Option<Ty>,
    ) -> R<(ir::Domain, Ty)> {
        self.value_domain(b, set, elem_want, false)
    }

    /// `x in e`: the elements of a set, or with `seq`, also of a sequence, in order (F0012).
    fn value_domain(
        &mut self,
        b: &mut Body,
        set: &Expr,
        elem_want: Option<Ty>,
        seq: bool,
    ) -> R<(ir::Domain, Ty)> {
        let set_want = elem_want.map(|t| self.intern(Type::Set(t)));
        let span = set.span;
        let set = self.expr(b, set, if seq { None } else { set_want })?;
        match *self.program.ty(set.ty) {
            Type::Set(elem) => Ok((ir::Domain::Set(set), elem)),
            Type::Seq(elem) if seq => Ok((ir::Domain::Seq(set), elem)),
            Type::Seq(_) => err(
                span,
                format!(
                    "`in` takes a set here, not a {}; only `sum` and `[.. for ..]` go through \
                     a sequence's elements (use `s.elements()` for its set)",
                    self.show(set.ty)
                ),
            ),
            _ => err(span, format!("`in` takes a set, not a {}", self.show(set.ty))),
        }
    }

    /// Binders, each in scope for the next: call inside `enter` and `leave`. A binder that
    /// takes a tuple apart, `(a, b) in s`, binds the whole tuple, and the `let`s of its parts
    /// go around what the binders scope.
    fn binders(&mut self, b: &mut Body, binders: &[ast::Binder]) -> R<Bound> {
        self.binders_over(b, binders, false)
    }

    /// [`Self::binders`], where with `seq` a binder may also go through a sequence's elements.
    fn binders_over(&mut self, b: &mut Body, binders: &[ast::Binder], seq: bool) -> R<Bound> {
        let mut out = Bound { binders: Vec::new(), parts: Vec::new() };
        for binder in binders {
            let (domain, ty) = match &binder.domain {
                ast::Domain::In(set) => self.value_domain(b, set, None, seq)?,
                other => self.domain(b, other)?,
            };
            if let Some(set) = domain.expr()
                && out.parts.iter().any(|(part, _)| mentions(set, *part))
            {
                return err(
                    binder.pattern.span,
                    "this binder's domain uses a part of a tuple an earlier binder takes apart; \
                     bind that tuple by name",
                );
            }
            match &binder.pattern.kind {
                PatternKind::Path(p) if p.segments.len() == 1 => {
                    out.binders.push((b.bind(&p.text(), ty, p.span), domain));
                }
                PatternKind::Tuple(_) => {
                    let whole = b.bind("(tuple)", ty, binder.pattern.span);
                    out.binders.push((whole, domain));
                    let span = binder.pattern.span;
                    let value = self.mk(ir::ExprKind::Local(whole), ty, span);
                    out.parts.extend(self.let_pattern(b, &binder.pattern, value, span)?);
                }
                _ => return err(binder.pattern.span, "a binder is a name or a tuple of names"),
            }
        }
        Ok(out)
    }

    /// `{ key -> value for binders }`. The key is the binder, `{ k -> v for k in s }`, or the
    /// binders' names in a tuple, `{ (a, b) -> v for a: A, b: B }`, whose keys are the set
    /// `{ (a, b) for a: A, b: B }` and whose value takes each key apart.
    fn map_of(
        &mut self,
        b: &mut Body,
        key: &ast::Expr,
        value: &ast::Expr,
        binders: &[ast::Binder],
        want: Option<Ty>,
        span: Span,
    ) -> R<ir::Expr> {
        use ir::ExprKind as K;
        let (key_want, value_want) = match want.map(|w| self.program.ty(w).clone()) {
            Some(Type::Map(k, v)) => (Some(k), Some(v)),
            _ => (None, None),
        };
        if let [binder] = binders
            && let (ExprKind::Path(k), PatternKind::Path(p)) = (&key.kind, &binder.pattern.kind)
            && k.segments.len() == 1
            && k.text() == p.text()
        {
            b.enter();
            let result = (|| {
                let (domain, key_ty) = self.domain_want(b, &binder.domain, key_want)?;
                let local = b.bind(&k.text(), key_ty, binder.pattern.span);
                let value = self.expr(b, value, value_want)?;
                let ty = self.intern(Type::Map(key_ty, value.ty));
                let kind = K::MapOf { local, domain: Box::new(domain), value: Box::new(value) };
                Ok(self.mk(kind, ty, span))
            })();
            b.leave();
            return result;
        }
        let bound: Vec<String> = binders.iter().flat_map(|x| pattern_names(&x.pattern)).collect();
        let key_names: Option<Vec<(String, Span)>> = match &key.kind {
            ExprKind::Tuple(items) => items
                .iter()
                .map(|item| match &item.kind {
                    ExprKind::Path(p) if p.segments.len() == 1 => Some((p.text(), item.span)),
                    _ => None,
                })
                .collect(),
            _ => None,
        };
        let Some(key_names) = key_names.filter(|names| {
            names.len() == bound.len() && names.iter().zip(&bound).all(|((n, _), m)| n == m)
        }) else {
            return err(
                key.span,
                "a map comprehension's key is its binder, `{ k -> v for k in s }`, or its \
                 binders' names in a tuple, `{ (a, b) -> v for a: A, b: B }`",
            );
        };
        b.enter();
        let result = (|| {
            b.enter();
            let keys = (|| {
                let Bound { binders, parts } = self.binders(b, binders)?;
                let lowered = with_lets(parts.clone(), self.expr(b, key, None)?);
                let key_ty = lowered.ty;
                let ty = self.intern(Type::Set(key_ty));
                let kind = K::SetOf { binders, filter: None, value: Box::new(lowered) };
                Ok((self.mk(kind, ty, key.span), key_ty))
            })();
            b.leave();
            let (keys, key_ty) = keys?;
            let Type::Tuple(parts_ty) = self.program.ty(key_ty).clone() else {
                unreachable!("a tuple of names lowers to a tuple")
            };
            let whole = b.bind("(key)", key_ty, key.span);
            let mut parts = Vec::new();
            for (i, ((name, name_span), part_ty)) in key_names.iter().zip(parts_ty).enumerate() {
                let local = b.bind(name, part_ty, *name_span);
                let whole = Box::new(self.mk(K::Local(whole), key_ty, *name_span));
                parts.push((local, self.mk(K::Component(whole, i as u32), part_ty, *name_span)));
            }
            let value = with_lets(parts, self.expr(b, value, value_want)?);
            let ty = self.intern(Type::Map(key_ty, value.ty));
            let domain = Box::new(ir::Domain::Set(keys));
            Ok(self.mk(K::MapOf { local: whole, domain, value: Box::new(value) }, ty, span))
        })();
        b.leave();
        result
    }

    /// Binders that are names, where there is no body for the `let`s of a tuple's parts.
    fn names(
        &mut self,
        b: &mut Body,
        binders: &[ast::Binder],
        whose: &str,
    ) -> R<Vec<(LocalId, ir::Domain)>> {
        let Bound { binders: lowered, parts } = self.binders(b, binders)?;
        if !parts.is_empty() {
            let tuple = binders.iter().find(|x| matches!(x.pattern.kind, PatternKind::Tuple(_)));
            let span = tuple.map_or(binders[0].pattern.span, |x| x.pattern.span);
            return err(span, format!("{whose} binder is a name"));
        }
        Ok(lowered)
    }

    // Patterns.

    fn pattern(
        &mut self,
        b: &mut Body,
        p: &ast::Pattern,
        ty: Ty,
        bound: &mut Option<HashMap<String, LocalId>>,
    ) -> R<ir::Pattern> {
        let span = p.span;
        let bind = |b: &mut Body,
                    name: &str,
                    bound: &mut Option<HashMap<String, LocalId>>|
         -> R<ir::Pattern> {
            if let Some(map) = bound {
                return match map.get(name) {
                    Some(local) if b.ty(*local) == ty => Ok(ir::Pattern::Bind(*local)),
                    _ => err(span, format!("every alternative must bind {name}, with one type")),
                };
            }
            Ok(ir::Pattern::Bind(b.bind(name, ty, span)))
        };
        match &p.kind {
            PatternKind::Wild => Ok(ir::Pattern::Wild),
            PatternKind::Int(n) => {
                if !self.is_int(ty) {
                    return err(
                        span,
                        format!("expected a {} pattern, found a number", self.show(ty)),
                    );
                }
                Ok(ir::Pattern::Int(*n))
            }
            PatternKind::BitVec(raw) => {
                let value = bitvec::literal(raw, span)?;
                let literal_ty = self.intern(Type::BitVec(value.ty()));
                self.expect_ty(literal_ty, ty, span)?;
                Ok(ir::Pattern::BitVec(value))
            }
            PatternKind::Bool(v) => {
                let bool_ty = self.bool_ty();
                self.expect_ty(bool_ty, ty, span)?;
                Ok(ir::Pattern::Bool(*v))
            }
            PatternKind::Path(path) => {
                let ctor = match self.variant_ctors(ty) {
                    Some(_) => self.resolve_ctor(path, Some(ty)).ok().flatten(),
                    None => None,
                };
                if let Some((id, index)) = ctor {
                    let ctors = self.variant_ctors(ty).expect("a variant").1;
                    if ctors.get(index as usize).is_none() || self.intern(Type::Def(id)) != ty {
                        return err(span, format!("{} isn't a {}", path.text(), self.show(ty)));
                    }
                    if !ctors[index as usize].fields.is_empty() {
                        return err(
                            span,
                            format!(
                                "{} has fields: `{}(..)` or `{} {{ .. }}`",
                                path.text(),
                                path.text(),
                                path.text()
                            ),
                        );
                    }
                    return Ok(ir::Pattern::Ctor(id, index, Vec::new()));
                }
                if path.segments.len() > 1
                    || path.last().text.starts_with(char::is_uppercase)
                        && self.ctors.contains_key(&path.text())
                {
                    return err(
                        span,
                        format!("{} isn't a constructor of {}", path.text(), self.show(ty)),
                    );
                }
                bind(b, &path.text(), bound)
            }
            PatternKind::Positional(path, items) => {
                let Some((id, index)) = self.resolve_ctor(path, Some(ty))? else {
                    return err(span, format!("there's no constructor {}", path.text()));
                };
                if self.intern(Type::Def(id)) != ty {
                    return err(span, format!("{} isn't a {}", path.text(), self.show(ty)));
                }
                let ctor = self.variant_ctors(ty).expect("a variant").1[index as usize].clone();
                if ctor.fields.len() != items.len() {
                    return err(span, format!("{} has {} fields", ctor.name, ctor.fields.len()));
                }
                let subs = items
                    .iter()
                    .zip(&ctor.fields)
                    .map(|(item, f)| self.pattern(b, item, f.ty, bound))
                    .collect::<R<Vec<_>>>()?;
                Ok(ir::Pattern::Ctor(id, index, subs))
            }
            PatternKind::Named { path, fields, rest } => {
                let Some((id, index)) = self.resolve_ctor(path, Some(ty))? else {
                    return err(span, format!("there's no constructor {}", path.text()));
                };
                if self.intern(Type::Def(id)) != ty {
                    return err(span, format!("{} isn't a {}", path.text(), self.show(ty)));
                }
                let ctor = self.variant_ctors(ty).expect("a variant").1[index as usize].clone();
                let mut subs = vec![None; ctor.fields.len()];
                for (field, sub) in fields {
                    let Some(i) = ctor.fields.iter().position(|f| f.name == field.text) else {
                        return err(
                            field.span,
                            format!("{} has no field {}", ctor.name, field.text),
                        );
                    };
                    let fty = ctor.fields[i].ty;
                    subs[i] = Some(match sub {
                        Some(sub) => self.pattern(b, sub, fty, bound)?,
                        None => {
                            let name = ast::Pattern {
                                kind: PatternKind::Path(ast::Path {
                                    segments: vec![field.clone()],
                                    span: field.span,
                                }),
                                span: field.span,
                            };
                            self.pattern(b, &name, fty, bound)?
                        }
                    });
                }
                if !rest && let Some(i) = subs.iter().position(Option::is_none) {
                    return err(
                        span,
                        format!(
                            "this pattern doesn't say field {}; add it or `..`",
                            ctor.fields[i].name
                        ),
                    );
                }
                Ok(ir::Pattern::Ctor(
                    id,
                    index,
                    subs.into_iter().map(|s| s.unwrap_or(ir::Pattern::Wild)).collect(),
                ))
            }
            PatternKind::Tuple(items) => {
                let Type::Tuple(types) = self.program.ty(ty).clone() else {
                    return err(
                        span,
                        format!("expected a {} pattern, found a tuple", self.show(ty)),
                    );
                };
                if types.len() != items.len() {
                    return err(span, format!("the tuple has {} components", types.len()));
                }
                let subs = items
                    .iter()
                    .zip(types)
                    .map(|(item, t)| self.pattern(b, item, t, bound))
                    .collect::<R<Vec<_>>>()?;
                Ok(ir::Pattern::Tuple(subs))
            }
            PatternKind::Or(alternatives) => {
                let before = b.locals.len();
                let first = self.pattern(b, &alternatives[0], ty, bound)?;
                let names: HashMap<String, LocalId> = (before..b.locals.len())
                    .map(|i| (b.locals[i].name.clone(), LocalId(i as u32)))
                    .collect();
                let mut out = vec![first];
                for alt in &alternatives[1..] {
                    let mut same = Some(names.clone());
                    out.push(self.pattern(b, alt, ty, &mut same)?);
                }
                Ok(ir::Pattern::Or(out))
            }
        }
    }

    fn exhaustive(&mut self, ty: Ty, patterns: &[&ir::Pattern], span: Span) -> R<()> {
        match self.missing(ty, patterns) {
            None => Ok(()),
            Some(missing) => {
                err(span, format!("this `match` doesn't cover {missing}; add an arm or `_`"))
            }
        }
    }

    /// A value the patterns don't cover, written as a pattern, if there is one.
    fn missing(&self, ty: Ty, patterns: &[&ir::Pattern]) -> Option<String> {
        let rows = patterns.iter().map(|p| vec![*p]).collect();
        let value = self.uncovered(&[ty], rows)?.remove(0);
        Some(if value == "_" { "every value".into() } else { format!("`{value}`") })
    }

    /// Values of `tys`, one for each column, that no row of patterns matches, written as
    /// patterns, if there are such values. This is Maranget's check that a row of wildcards is
    /// useful ("Warnings for pattern matching", 2007), keeping the constructors that make it so.
    fn uncovered(&self, tys: &[Ty], rows: Vec<Vec<&ir::Pattern>>) -> Option<Vec<String>> {
        let Some((&ty, tys)) = tys.split_first() else {
            return rows.is_empty().then(Vec::new);
        };
        let mut split = Vec::new();
        for row in rows {
            let mut alts = Vec::new();
            flatten_or(row[0], &mut alts);
            for alt in alts {
                let mut alt_row = row.clone();
                alt_row[0] = alt;
                split.push(alt_row);
            }
        }
        let wild = |p: &ir::Pattern| matches!(p, ir::Pattern::Wild | ir::Pattern::Bind(_));
        if !split.is_empty() && split.iter().all(|row| wild(row[0])) {
            let rows = split.iter().map(|row| row[1..].to_vec()).collect();
            let mut witness = crate::grow_stack(|| self.uncovered(tys, rows))?;
            witness.insert(0, "_".into());
            return Some(witness);
        }
        let Some(heads) = self.heads(ty) else {
            // Only a wildcard covers every value of a type without constructors, such as `Int`.
            let rows = split.iter().filter(|row| wild(row[0])).map(|row| row[1..].to_vec());
            let mut witness = crate::grow_stack(|| self.uncovered(tys, rows.collect()))?;
            witness.insert(0, "_".into());
            return Some(witness);
        };
        for head in heads {
            let arity = head.fields.len();
            let rows = split.iter().filter_map(|row| {
                let mut out: Vec<&ir::Pattern> = match (row[0], &head.kind) {
                    (p, _) if wild(p) => vec![&WILD; arity],
                    (ir::Pattern::Bool(b), HeadKind::Bool(h)) if b == h => Vec::new(),
                    (ir::Pattern::Ctor(_, c, subs), HeadKind::Ctor(h)) if c == h => {
                        subs.iter().collect()
                    }
                    (ir::Pattern::Tuple(items), HeadKind::Tuple) => items.iter().collect(),
                    _ => return None,
                };
                out.extend(&row[1..]);
                Some(out)
            });
            let fields: Vec<Ty> =
                head.fields.iter().map(|f| f.1).chain(tys.iter().copied()).collect();
            if let Some(mut witness) = crate::grow_stack(|| self.uncovered(&fields, rows.collect()))
            {
                let rest = witness.split_off(arity);
                return Some(std::iter::once(head.write(&witness)).chain(rest).collect());
            }
        }
        None
    }

    /// The constructors of a type's values that patterns can name, if it has any.
    fn heads(&self, ty: Ty) -> Option<Vec<Head>> {
        match self.program.ty(ty) {
            Type::Bool => Some(
                [false, true]
                    .map(|b| Head { kind: HeadKind::Bool(b), name: b.to_string(), fields: vec![] })
                    .into(),
            ),
            Type::Tuple(items) => Some(vec![Head {
                kind: HeadKind::Tuple,
                name: String::new(),
                fields: items.iter().enumerate().map(|(i, t)| (i.to_string(), *t)).collect(),
            }]),
            Type::Def(id) => match &self.program.def(*id).kind {
                TypeDefKind::Variant(ctors) => Some(
                    ctors
                        .iter()
                        .enumerate()
                        .map(|(i, c)| Head {
                            kind: HeadKind::Ctor(i as u32),
                            name: c.name.clone(),
                            fields: c.fields.iter().map(|f| (f.name.clone(), f.ty)).collect(),
                        })
                        .collect(),
                ),
                _ => None,
            },
            _ => None,
        }
    }

    // Actions.

    fn step_block(&mut self, b: &mut Body, block: &ast::Block, state: Ty) -> R<ir::Step> {
        b.enter();
        let result = self.step_stmts(b, &block.stmts, &block.tail, state);
        b.leave();
        result
    }

    fn step_stmts(&mut self, b: &mut Body, stmts: &[Stmt], tail: &Expr, state: Ty) -> R<ir::Step> {
        let mut prefixes = Vec::new();
        for stmt in stmts {
            let span = stmt_span(stmt);
            if self.depth + prefixes.len() * COST_STEP_STMT >= MAX_EXPR_DEPTH {
                return err(span, too_deep_message());
            }
            self.lower_step_stmt(b, stmt, &mut prefixes)?;
        }
        let added = prefixes.len() * COST_STEP_STMT;
        self.depth += added;
        let then = self.step(b, tail, state);
        self.depth -= added;
        let mut out = then?;
        for prefix in prefixes.into_iter().rev() {
            out = prefix.wrap(out);
        }
        Ok(out)
    }

    fn lower_step_stmt(&mut self, b: &mut Body, stmt: &Stmt, out: &mut Vec<StepPrefix>) -> R<()> {
        match stmt {
            Stmt::Require { cond, .. } => {
                let bool_ty = self.bool_ty();
                let cond = self.expr(b, cond, Some(bool_ty))?;
                out.push(StepPrefix::If(cond));
            }
            Stmt::RequireLet { pattern, value, .. } => {
                let scrutinee = self.expr(b, value, None)?;
                let pattern = self.pattern(b, pattern, scrutinee.ty, &mut None)?;
                if self.missing(scrutinee.ty, &[&pattern]).is_none() {
                    return err(
                        value.span,
                        "this pattern matches every value, so it guards nothing; write `let`",
                    );
                }
                out.push(StepPrefix::Match(scrutinee, pattern));
            }
            Stmt::Let { pattern, ty, value, span } => {
                let want = match ty {
                    Some(t) => Some(self.ty(t)?),
                    None => None,
                };
                if let ExprKind::Call { callee, args } = &value.kind
                    && matches!(&callee.kind, ExprKind::Path(p) if p.text() == "one_of")
                {
                    self.positional(args)?;
                    let [set] = args.as_slice() else { return err(*span, "one_of takes a set") };
                    let set_want = want.map(|w| self.intern(Type::Set(w)));
                    let set = self.expr(b, &set.value, set_want)?;
                    let Type::Set(elem) = *self.program.ty(set.ty) else {
                        return err(
                            value.span,
                            format!("one_of takes a set, not a {}", self.show(set.ty)),
                        );
                    };
                    let PatternKind::Path(name) = &pattern.kind else {
                        return err(pattern.span, "one_of binds a name");
                    };
                    let local = b.bind(&name.text(), elem, pattern.span);
                    out.push(StepPrefix::OneOf(local, set));
                    return Ok(());
                }
                if let Some(call) = self.action_call(b, value)? {
                    let PatternKind::Path(name) = &pattern.kind else {
                        return err(pattern.span, "a step binds a name");
                    };
                    let local = b.bind(&name.text(), call.state, pattern.span);
                    out.push(StepPrefix::Bind(local, call.action, call.args));
                    return Ok(());
                }
                let value = self.expr(b, value, want)?;
                for (local, value) in self.let_pattern(b, pattern, value, *span)? {
                    out.push(StepPrefix::Let(local, value));
                }
            }
        }
        Ok(())
    }

    fn step_branch(&mut self, b: &mut Body, e: &Expr, state: Ty) -> R<ir::Step> {
        match &e.kind {
            ExprKind::Block(block) => self.step_block(b, block, state),
            _ => self.step(b, e, state),
        }
    }

    /// The step `e` takes: a state, an action call, or a choice of steps.
    fn step(&mut self, b: &mut Body, e: &Expr, state: Ty) -> R<ir::Step> {
        if self.depth + COST_EXPR > MAX_EXPR_DEPTH {
            return err(e.span, too_deep_message());
        }
        self.depth += COST_EXPR;
        let res = crate::grow_stack(|| self.step_inner(b, e, state));
        self.depth -= COST_EXPR;
        res
    }

    /// Lowers an `if ... else if ... else ...` step chain iteratively so long `else if`
    /// chains use O(1) stack while propagating exact IR depth to nested blocks and `else`.
    fn if_step(&mut self, b: &mut Body, root: &Expr, state: Ty) -> R<ir::Step> {
        let bool_ty = self.bool_ty();
        let saved = self.depth;
        let res = (|| {
            let mut branches: Vec<(ir::Expr, ir::Step)> = Vec::new();
            let mut cur = root;
            let final_else = loop {
                let ExprKind::If { cond, then, otherwise } = &cur.kind else {
                    break cur;
                };
                if !branches.is_empty() {
                    if self.depth + COST_ELIF > MAX_EXPR_DEPTH {
                        return err(cur.span, too_deep_message());
                    }
                    self.depth += COST_ELIF;
                }
                let cond = self.expr(b, cond, Some(bool_ty))?;
                let then = self.step_block(b, then, state)?;
                let Some(otherwise) = otherwise else {
                    return err(
                        cur.span,
                        "an action's `if` needs an `else`; for a guard, write `require`",
                    );
                };
                branches.push((cond, then));
                cur = otherwise;
            };
            let mut acc = self.step_branch(b, final_else, state)?;
            for (cond, then) in branches.into_iter().rev() {
                acc = ir::Step::If { cond, then: Box::new(then), otherwise: Box::new(acc) };
            }
            Ok(acc)
        })();
        self.depth = saved;
        res
    }

    fn step_inner(&mut self, b: &mut Body, e: &Expr, state: Ty) -> R<ir::Step> {
        match &e.kind {
            ExprKind::Random { name, set, outcome } => {
                self.random_step(b, name, set, outcome, state)
            }
            ExprKind::Any { binders, body } => {
                b.enter();
                let result = (|| {
                    let Bound { binders, parts } = self.binders(b, binders)?;
                    let then = self.any_body(b, body, state)?;
                    let then = parts.into_iter().rev().fold(then, |then, (local, value)| {
                        ir::Step::Let { local, value, then: Box::new(then) }
                    });
                    Ok(binders.into_iter().rev().fold(then, |then, (local, domain)| {
                        ir::Step::OneOf { local, domain, then: Box::new(then) }
                    }))
                })();
                b.leave();
                result
            }
            ExprKind::Quant { quant: quant @ (Quant::All | Quant::Exists), .. } => err(
                e.span,
                format!(
                    "`{}` is a Boolean quantifier, not a step; to take a step for each \
                     binding write `any x: T {{ .. }}`",
                    if *quant == Quant::All { "all" } else { "exists" }
                ),
            ),
            ExprKind::If { .. } => self.if_step(b, e, state),
            ExprKind::Match { scrutinee, arms } => {
                let scrutinee = self.expr(b, scrutinee, None)?;
                let mut lowered = Vec::new();
                for arm in arms {
                    b.enter();
                    let result = (|| {
                        let pattern = self.pattern(b, &arm.pattern, scrutinee.ty, &mut None)?;
                        let step = self.step_branch(b, &arm.body, state)?;
                        Ok((pattern, step))
                    })();
                    b.leave();
                    lowered.push(result?);
                }
                let patterns: Vec<&ir::Pattern> = lowered.iter().map(|(p, _)| p).collect();
                self.exhaustive(scrutinee.ty, &patterns, e.span)?;
                Ok(ir::Step::Match { scrutinee, arms: lowered })
            }
            ExprKind::Block(block) => self.step_block(b, block, state),
            _ => {
                if let Some(call) = self.action_call(b, e)? {
                    self.expect_ty(call.state, state, e.span)?;
                    let local = b.bind("(step)", call.state, e.span);
                    let yielded = self.mk(ir::ExprKind::Local(local), call.state, e.span);
                    return Ok(ir::Step::Bind {
                        local,
                        action: call.action,
                        args: call.args,
                        then: Box::new(ir::Step::Yield(yielded)),
                    });
                }
                Ok(ir::Step::Yield(self.expr(b, e, Some(state))?))
            }
        }
    }

    /// What an `any` chooses between, for one binding of its binders: every arm's step, all
    /// from the same state, or its block's step. Arms are a choice even when there is one, so
    /// `any x: X { a(x), b(x) }` is the step tree of `any x: X { any { a(x), b(x) } }`.
    fn any_body(&mut self, b: &mut Body, body: &ast::AnyBody, state: Ty) -> R<ir::Step> {
        match body {
            ast::AnyBody::Arms(arms) => Ok(ir::Step::Any(
                arms.iter().map(|arm| self.step_branch(b, arm, state)).collect::<R<_>>()?,
            )),
            ast::AnyBody::Block(block) => self.step_block(b, block, state),
        }
    }

    /// `e` as a call of an action: `self.step(p)`, `s.step(p)`, `State::step(s, p)`, `step(p)`.
    fn action_call(&mut self, b: &mut Body, e: &Expr) -> R<Option<ActionCall>> {
        match &e.kind {
            ExprKind::Method { receiver, method, args } => {
                // Lower the receiver only if its type could have the action.
                let recv = self.expr(b, receiver, None)?;
                let Type::Def(id) = *self.program.ty(recv.ty) else { return Ok(None) };
                let key = format!("{}::{}", self.program.def(id).name, method.text);
                let Some(Callable::Action { id, params, ret }) = self.callables.get(&key).cloned()
                else {
                    return Ok(None);
                };
                if params.first() != Some(&recv.ty) {
                    return err(
                        method.span,
                        format!("{key} doesn't take `self`; call it as `{key}(..)`"),
                    );
                }
                let mut lowered = vec![recv];
                lowered.extend(self.call_args(b, args, &params[1..], &key, e.span)?);
                Ok(Some(ActionCall { action: id, args: lowered, params, state: ret }))
            }
            ExprKind::Call { callee, args } => {
                let ExprKind::Path(path) = &callee.kind else { return Ok(None) };
                let key = self.qualify(path);
                let Some(Callable::Action { id, params, ret }) = self.callables.get(&key).cloned()
                else {
                    return Ok(None);
                };
                let args = self.call_args(b, args, &params, &key, e.span)?;
                Ok(Some(ActionCall { action: id, args, params, state: ret }))
            }
            _ => Ok(None),
        }
    }

    // The model.

    fn callable(&self, e: &Expr, what: &str) -> R<(String, Callable<'a>)> {
        let ExprKind::Path(path) = &e.kind else {
            return err(e.span, format!("{what} names a function: `State::{what}`"));
        };
        let key = self.qualify(path);
        match self.callables.get(&key) {
            Some(c) => Ok((key, c.clone())),
            None => err(path.span, format!("there's no function {}", path.text())),
        }
    }

    fn list<'e>(&self, e: &'e Expr) -> Vec<&'e Expr> {
        match &e.kind {
            ExprKind::Seq(items) => items.iter().collect(),
            _ => vec![e],
        }
    }

    /// The spec a path names, and its unit.
    fn find_spec(&self, path: &ast::Path) -> R<(&'a ast::SpecItem, usize)> {
        match self.specs.get(&self.qualify(path)) {
            Some(found) => Ok(*found),
            None => err(path.span, format!("there's no spec {}", path.text())),
        }
    }

    /// A spec's settings, by name.
    fn spec_settings(&self, spec: &'a ast::SpecItem, unit: usize) -> R<HashMap<&'a str, &'a Expr>> {
        let in_spec = |d: Diagnostic| d.in_file(&self.units[unit].path);
        let mut settings = HashMap::new();
        for entry in &spec.entries {
            let ast::ModelEntry::Set { key, value, .. } = entry else { continue };
            if !["init", "next", "fairness"].contains(&key.text.as_str()) {
                let message =
                    format!("a spec has init, next and fairness; {} is a model's", key.text);
                return Err(in_spec(Diagnostic::new(key.span, message)));
            }
            if settings.insert(key.text.as_str(), value).is_some() {
                let message = format!("{} is set twice", key.text);
                return Err(in_spec(Diagnostic::new(key.span, message)));
            }
        }
        Ok(settings)
    }

    /// The initial states and the next-state relation `settings` give, in the current unit,
    /// and the state type; `owner` is the model or spec, for errors.
    fn behavior(
        &mut self,
        settings: &HashMap<&str, &'a Expr>,
        owner: &str,
        name: &ast::Ident,
    ) -> R<(ActionId, ActionId, Ty)> {
        let Some(init) = settings.get("init") else {
            return err(name.span, format!("{owner} {} needs `init = State::init;`", name.text));
        };
        let (key, Callable::Action { id: init_id, params, ret }) = self.callable(init, "init")?
        else {
            return err(init.span, "init is an action");
        };
        if !params.is_empty() {
            return err(init.span, format!("{key} takes parameters, and init can't"));
        }
        let Some(next) = settings.get("next") else {
            return err(name.span, format!("{owner} {} needs `next = State::next;`", name.text));
        };
        let (key, Callable::Action { id: next_id, params, ret: next_ret }) =
            self.callable(next, "next")?
        else {
            return err(next.span, "next is an action");
        };
        if params != [ret] || next_ret != ret {
            return err(
                next.span,
                format!("{key} must take only `self` and return the state init returns"),
            );
        }
        Ok((init_id, next_id, ret))
    }

    /// The actions `next` reaches that a system doesn't log (RFD0008): each an action of the
    /// state, once, that `next` takes steps of, directly or through other actions.
    fn hidden(&self, value: &Expr, init: ActionId, next: ActionId, state: Ty) -> R<Vec<ActionId>> {
        self.actions_of(value, "hidden", init, next, state)
    }

    /// The actions a model setting lists, `hidden`, `inputs` or `environment`: each an action
    /// of the state, once, that `next` takes steps of, directly or through other actions.
    fn actions_of(
        &self,
        value: &Expr,
        key: &str,
        init: ActionId,
        next: ActionId,
        state: Ty,
    ) -> R<Vec<ActionId>> {
        let actions = &self.program.actions;
        let mut reached = vec![false; actions.len()];
        let mut todo = vec![next];
        while let Some(id) = todo.pop() {
            actions[id.index()].body.visit(&mut |_| {}, &mut |a| {
                if !std::mem::replace(&mut reached[a.index()], true) {
                    todo.push(a);
                }
            });
        }
        let mut ids = Vec::new();
        for e in self.list(value) {
            if !matches!(e.kind, ExprKind::Path(_)) {
                return err(e.span, format!("{key} lists actions: `{key} = [State::lose]`"));
            }
            let (name, callable) = self.callable(e, key)?;
            let Callable::Action { id, params, ret } = callable else {
                return err(e.span, format!("{name} isn't an action, and {key} lists actions"));
            };
            let problem = if id == init {
                Some(format!("{name} makes initial states, so it is no step for {key}"))
            } else if id == next {
                Some(format!("{name} is next; {key} lists actions next takes steps of"))
            } else if params.first() != Some(&state) || ret != state {
                Some(format!("{name} must take `self` and return the state, as {key} lists steps"))
            } else if !reached[id.index()] {
                Some(format!(
                    "next never takes a step of {name}, so listing it in {key} says nothing"
                ))
            } else if ids.contains(&id) {
                Some(format!("{key} lists {name} twice"))
            } else {
                None
            };
            if let Some(message) = problem {
                return err(e.span, message);
            }
            ids.push(id);
        }
        Ok(ids)
    }

    /// The action that maps a line of the system's own log to the steps it stands for
    /// (RFD0008 Slice 2): an action of the state with one more parameter, the line, that
    /// returns the state. Each of its paths stutters or calls one action: a call on a state
    /// another call gave is two steps, which a line can't map to yet.
    fn log_action(&self, value: &Expr, init: ActionId, next: ActionId, state: Ty) -> R<ActionId> {
        let shape = "log names an action that maps a line to a step: `log = State::from_log`, \
                     with `action from_log(self, line: Line) -> State`";
        if !matches!(value.kind, ExprKind::Path(_)) {
            return err(value.span, shape);
        }
        let (name, callable) = self.callable(value, "log")?;
        let Callable::Action { id, params, ret } = callable else {
            return err(value.span, format!("{name} isn't an action; {shape}"));
        };
        let problem = if id == init || id == next {
            Some(format!(
                "{name} is the model's {}; {shape}",
                if id == init { "init" } else { "next" }
            ))
        } else if params.len() != 2 || params[0] != state || ret != state {
            Some(format!("{name} must take `self` and one line, and return the state; {shape}"))
        } else {
            None
        };
        if let Some(message) = problem {
            return err(value.span, message);
        }
        // Each call is a step of the line, so a path's calls form one chain: the first on
        // `self`, each one after on the state the call before it gave (RFD0008 slice 2,
        // phase B). A call on any other state would be a branch, not a step after the last.
        let mut todo = vec![(&self.program.actions[id.index()].body, None)];
        while let Some((step, last)) = todo.pop() {
            match step {
                ir::Step::Yield(_) | ir::Step::Stop | ir::Step::Random { .. } => {}
                ir::Step::Let { then, .. } | ir::Step::OneOf { then, .. } => {
                    todo.push((then, last))
                }
                ir::Step::Any(branches) => todo.extend(branches.iter().map(|b| (b, last))),
                ir::Step::If { then, otherwise, .. } => {
                    todo.push((otherwise, last));
                    todo.push((then, last));
                }
                ir::Step::Match { arms, .. } => todo.extend(arms.iter().map(|(_, b)| (b, last))),
                ir::Step::Bind { local, action, args, then } => {
                    let on = args.first().and_then(|a| match a.kind {
                        ir::ExprKind::Local(l) => Some(l),
                        _ => None,
                    });
                    let callee_self = self.program.actions[action.index()]
                        .locals
                        .first()
                        .is_some_and(|l| l.name == "self");
                    let expected = last.unwrap_or(ir::LocalId(0));
                    if callee_self && on != Some(expected) {
                        let callee = &self.program.actions[action.index()].name;
                        let after = match last {
                            None => "a line's first step is a call on `self`".to_owned(),
                            Some(l) => format!(
                                "a line's next step is a call on `{}`, the state the call before \
                                 it gave",
                                self.program.actions[id.index()].locals[l.index()].name
                            ),
                        };
                        return err(
                            value.span,
                            format!("{name} calls {callee} on another state: {after}"),
                        );
                    }
                    todo.push((then, Some(*local)));
                }
            }
        }
        Ok(id)
    }

    /// The behavior of a model that checks only its assumptions: `init` yields nothing, so it
    /// has no states. They are the file's `State`s, or those of an empty struct if it has
    /// none. Any other setting would check nothing, so it is an error.
    fn no_states(
        &mut self,
        settings: &HashMap<&str, &'a Expr>,
        refinements: &[ast::Refinement],
    ) -> R<(ActionId, ActionId, Ty)> {
        let (model_text, model_span) = {
            let model = self.require_model()?;
            (model.name.text.clone(), model.span)
        };
        for key in SETTINGS.iter().filter(|key| **key != "assumptions" && **key != "expect") {
            if let Some(e) = settings.get(key) {
                return err(
                    e.span,
                    format!(
                        "model {model_text} has no states without init and next, so its {key} \
                         would check nothing"
                    ),
                );
            }
        }
        if let Some(r) = refinements.first() {
            return err(
                r.span,
                format!(
                    "model {model_text} has no states without init and next, so refines would \
                     check nothing"
                ),
            );
        }
        let span = self.sp(model_span);
        let state = match self.types.get("State") {
            Some(TypeName::Def(id))
                if matches!(self.program.def(*id).kind, TypeDefKind::Struct(_)) =>
            {
                *id
            }
            _ => {
                let id = TypeId(self.program.types.len() as u32);
                let kind = TypeDefKind::Struct(Vec::new());
                self.program.types.push(ir::TypeDef { name: "State".into(), kind, span });
                id
            }
        };
        let ret = self.program.intern(Type::Def(state));
        let mut action = |name: &str, locals: Vec<ir::Local>| {
            let id = ActionId(self.program.actions.len() as u32);
            let params = locals.len() as u32;
            let name = format!("{name} (no states)");
            self.program.actions.push(ir::Action {
                name,
                params,
                locals,
                body: ir::Step::Stop,
                span,
            });
            id
        };
        let init = action("init", Vec::new());
        let next = action("next", vec![ir::Local { name: "self".into(), ty: ret, span }]);
        Ok((init, next, ret))
    }

    /// The fairness `settings` give, in the current unit, of behaviors of `state`s.
    fn behavior_fairness(
        &mut self,
        settings: &HashMap<&str, &'a Expr>,
        state: Ty,
    ) -> R<Vec<ir::Fairness>> {
        let mut fairness = Vec::new();
        if let Some(value) = settings.get("fairness") {
            for e in self.list(value) {
                self.fairness(e, state, &mut fairness, 0)?;
            }
        }
        Ok(fairness)
    }

    fn lower_model(&mut self) -> R<()> {
        let (model_name, model_span, entries) = {
            let model = self.require_model()?;
            (model.name, model.span, model.entries.clone())
        };
        let mut settings: HashMap<&'a str, &'a Expr> = HashMap::new();
        let mut spec = None;
        let mut refinements: &'a [ast::Refinement] = &[];
        for &entry in &entries {
            match entry {
                ast::ModelEntry::Set { key, value, .. } => {
                    if !SETTINGS.contains(&key.text.as_str()) {
                        return err(
                            key.span,
                            format!(
                                "a model has no setting {}; it has {}, spec and refines",
                                key.text,
                                SETTINGS.join(", ")
                            ),
                        );
                    }
                    if settings.insert(&key.text, value).is_some() {
                        return err(key.span, format!("{} is set twice", key.text));
                    }
                }
                ast::ModelEntry::Spec { spec: path, span } => {
                    if spec.replace(path).is_some() {
                        return err(*span, "spec is set twice");
                    }
                }
                ast::ModelEntry::Refines { refinements: these, span } => {
                    if !refinements.is_empty() {
                        return err(*span, "refines is set twice");
                    }
                    refinements = these;
                }
                ast::ModelEntry::Atoms { .. } | ast::ModelEntry::Const { .. } => {}
            }
        }
        let mut m = ir::Model {
            name: model_name.text.clone(),
            deadlock: true,
            span: self.sp(model_span),
            ..ir::Model::default()
        };
        // The behaviors: the model's own, or its spec's.
        let behavior = match spec {
            Some(path) => {
                for key in ["init", "next", "fairness"] {
                    if let Some(e) = settings.get(key) {
                        return err(
                            e.span,
                            format!("the model's spec, {}, gives its {key}", path.text()),
                        );
                    }
                }
                let (spec, unit) = self.find_spec(path)?;
                Some((self.spec_settings(spec, unit)?, unit, spec))
            }
            None => None,
        };
        // A model with assumptions and neither init nor next checks only the assumptions, as
        // a TLA+ model of ASSUMEs alone does.
        let assumes = settings.get("assumptions").is_some_and(|e| !self.list(e).is_empty());
        let no_states = spec.is_none()
            && assumes
            && !settings.contains_key("init")
            && !settings.contains_key("next");
        let (init, next, ret) = match &behavior {
            Some((settings, unit, spec)) => {
                self.in_unit(*unit, |this| this.behavior(settings, "spec", &spec.name))?
            }
            None if no_states => self.no_states(&settings, refinements)?,
            None => self.behavior(&settings, "model", model_name)?,
        };
        m.init = init;
        m.next = next;
        if let Some(value) = settings.get("hidden") {
            m.hidden = self.hidden(value, init, next, ret)?;
        }
        if let Some(value) = settings.get("inputs") {
            let inputs = self.actions_of(value, "inputs", init, next, ret)?;
            if let Some(&id) = inputs.iter().find(|id| m.hidden.contains(id)) {
                let name = &self.program.actions[id.index()].name;
                return err(
                    value.span,
                    format!("{name} is hidden, and inputs lists what a test gives and sees"),
                );
            }
            m.inputs = Some(inputs);
        }
        if let Some(value) = settings.get("environment") {
            if m.inputs.is_none() {
                return err(
                    value.span,
                    "environment says whose hidden steps are the environment's, and needs inputs: `inputs = [State::submit]`",
                );
            }
            let environment = self.actions_of(value, "environment", init, next, ret)?;
            if let Some(&id) = environment.iter().find(|id| !m.hidden.contains(id)) {
                let name = &self.program.actions[id.index()].name;
                return err(
                    value.span,
                    format!(
                        "{name} isn't hidden, and environment lists hidden actions; a test gives the environment's other steps, so list them in inputs"
                    ),
                );
            }
            m.environment = Some(environment);
        }
        if let Some(value) = settings.get("log") {
            m.log = Some(self.log_action(value, init, next, ret)?);
        }
        if let Some(value) = settings.get("assumptions") {
            let bool_ty = self.program.intern(Type::Bool);
            for e in self.list(value) {
                let (name, callable) = self.callable(e, "assumptions")?;
                match callable {
                    Callable::Fn { id, params, ret } if params.is_empty() && ret == bool_ty => {
                        m.assumptions.push(id)
                    }
                    _ => {
                        return err(
                            e.span,
                            format!("{name} must be fn() -> Bool to be one of the assumptions"),
                        );
                    }
                }
            }
        }
        let Type::Def(state) = *self.program.ty(ret) else {
            unreachable!("actions return structs")
        };
        self.program.state = state;
        let predicates = |this: &Self, key: &str, states: usize| -> R<Vec<FnId>> {
            let Some(value) = settings.get(key) else { return Ok(Vec::new()) };
            let mut ids = Vec::new();
            for e in this.list(value) {
                let (name, callable) = this.callable(e, key)?;
                match callable {
                    Callable::Fn { id, params, .. }
                        if params.len() == states && params.iter().all(|p| *p == ret) =>
                    {
                        ids.push(id)
                    }
                    _ => {
                        let shape = if states == 1 {
                            "fn(self) -> Bool"
                        } else {
                            "fn(self, next: State) -> Bool"
                        };
                        return err(
                            e.span,
                            format!("{name} must be {shape} to be one of the {key}"),
                        );
                    }
                }
            }
            Ok(ids)
        };
        m.invariants = predicates(self, "invariants", 1)?;
        m.inductive = predicates(self, "inductive", 1)?;
        m.constraints = predicates(self, "constraints", 1)?;
        m.step_properties = predicates(self, "step_properties", 2)?;
        m.step_constraints = predicates(self, "step_constraints", 2)?;
        if let Some(view) = settings.get("view") {
            let (name, callable) = self.callable(view, "view")?;
            match callable {
                Callable::Fn { id, params, .. } if params == [ret] => m.view = Some(id),
                _ => return err(view.span, format!("{name} must be fn(self) -> T to be the view")),
            }
        }
        if let Some(value) = settings.get("symmetry") {
            for e in self.list(value) {
                let ExprKind::Path(p) = &e.kind else {
                    return err(e.span, "symmetry lists abstract types");
                };
                match self.types.get(&self.qualify(p)) {
                    Some(TypeName::Def(id))
                        if matches!(self.program.def(*id).kind, TypeDefKind::Atoms(_)) =>
                    {
                        m.symmetry.push(*id)
                    }
                    _ => return err(e.span, format!("{} isn't an abstract type", p.text())),
                }
            }
        }
        if let Some(value) = settings.get("deadlock") {
            let ExprKind::Bool(v) = value.kind else {
                return err(value.span, "deadlock is `true` or `false`");
            };
            m.deadlock = v;
        }
        if let Some(value) = settings.get("terminal") {
            if !m.deadlock {
                return err(
                    value.span,
                    "the model has `deadlock = false`, so `terminal` does nothing",
                );
            }
            let bool_ty = self.program.intern(Type::Bool);
            let (name, callable) = self.callable(value, "terminal")?;
            match callable {
                Callable::Fn { id, params, ret: fn_ret }
                    if params == [ret] && fn_ret == bool_ty =>
                {
                    m.terminal = Some(id);
                }
                _ => {
                    return err(
                        value.span,
                        format!("{name} must be fn(self) -> Bool to be terminal"),
                    );
                }
            }
        }
        if let Some(value) = settings.get("properties") {
            for e in self.list(value) {
                let mut body = self.body(Ctx::Formula);
                let (name, formula) = match &e.kind {
                    ExprKind::Path(p) => match self.callables.get(&self.qualify(p)).cloned() {
                        Some(Callable::Formula { item, fairness, unit }) => {
                            let formula = self.in_unit(unit, |this| match fairness {
                                false => this.temporal(
                                    &mut body,
                                    &item.body.tail,
                                    ret,
                                    0,
                                    Around::Nothing,
                                ),
                                true => this.fair(&mut body, &item.body.tail, ret, 0),
                            })?;
                            (p.text(), formula)
                        }
                        Some(Callable::Fn { .. }) => {
                            return err(
                                e.span,
                                format!(
                                    "{} is a predicate; a property is a fn to `Temporal` or \
                                     `Fairness`",
                                    p.text()
                                ),
                            );
                        }
                        _ => {
                            return err(
                                e.span,
                                format!(
                                    "{} isn't a function to `Temporal` or `Fairness`",
                                    p.text()
                                ),
                            );
                        }
                    },
                    _ => (
                        format!("property {}", m.properties.len() + 1),
                        self.temporal(&mut body, e, ret, 0, Around::Nothing)?,
                    ),
                };
                probability::check_root(&formula, e.span)?;
                if let ir::Temporal::Branch(tree) = &formula {
                    tree.check_depth().map_err(|message| Diagnostic::new(e.span, message))?;
                } else if let Some(tree) = formula.past_safety() {
                    tree.check_depth().map_err(|message| Diagnostic::new(e.span, message))?;
                } else if formula.contains_past() {
                    return err(
                        e.span,
                        "past-time predicates need a whole property of the form always(history)",
                    );
                }
                m.properties.push(ir::Property {
                    name,
                    locals: body.locals,
                    formula,
                    span: self.sp(e.span),
                });
            }
        }
        m.fairness = match &behavior {
            Some((settings, unit, _)) => {
                self.in_unit(*unit, |this| this.behavior_fairness(settings, ret))?
            }
            None => self.behavior_fairness(&settings, ret)?,
        };
        for r in refinements {
            self.refinement(r, ret, &mut m)?;
        }
        if let Some(value) = settings.get("expect") {
            self.expect = self.expect_setting(value, &m)?;
        }
        self.program.model = m;
        Ok(())
    }

    /// `expect = ok | deadlock | assumption[(f)] | invariant[(f)] | step_property[(f)]
    /// | property[(f)]`: what a suite (`spock check`, `spock prove`) expects the model to produce.
    fn expect_setting(&self, value: &Expr, m: &ir::Model) -> R<crate::Expect> {
        let help = "expect is `ok`, `deadlock`, `assumption`, `invariant`, `step_property` or \
                    `property`";
        let (kind, arg) = match &value.kind {
            ExprKind::Path(p) if p.segments.len() == 1 => (p.segments[0].text.as_str(), None),
            ExprKind::Call { callee, args } => match &callee.kind {
                ExprKind::Path(p) if p.segments.len() == 1 => {
                    let kind = p.segments[0].text.as_str();
                    if matches!(kind, "ok" | "deadlock") {
                        return err(value.span, format!("`{kind}` takes no name"));
                    }
                    if !matches!(kind, "assumption" | "invariant" | "step_property" | "property") {
                        return err(value.span, help);
                    }
                    if args.len() != 1 || args[0].name.is_some() {
                        return err(
                            value.span,
                            format!("`{kind}(name)` names one item of the model"),
                        );
                    }
                    let ExprKind::Path(target) = &args[0].value.kind else {
                        return err(
                            args[0].value.span,
                            format!("`{kind}(..)` takes a name, such as `State::safe`"),
                        );
                    };
                    (kind, Some(target))
                }
                _ => return err(value.span, help),
            },
            _ => return err(value.span, help),
        };
        let has_fn = |ids: &[FnId], target: &ast::Path| -> Option<String> {
            let q = self.qualify(target);
            ids.iter().find(|id| self.program.fns[id.index()].name == q).map(|_| q)
        };
        match (kind, arg) {
            ("ok", None) => Ok(crate::Expect::Ok),
            ("deadlock", None) => {
                if !m.deadlock {
                    return err(
                        value.span,
                        "the model has `deadlock = false`, so it can't deadlock",
                    );
                }
                Ok(crate::Expect::Deadlock)
            }
            ("assumption", None) => {
                if m.assumptions.is_empty() {
                    return err(value.span, "the model has no assumptions");
                }
                Ok(crate::Expect::Assumption(None))
            }
            ("assumption", Some(target)) => match has_fn(&m.assumptions, target) {
                Some(name) => Ok(crate::Expect::Assumption(Some(name))),
                None => err(
                    target.span,
                    format!("{} isn't one of the model's assumptions", target.text()),
                ),
            },
            ("invariant", None) => Ok(crate::Expect::Invariant(None)),
            ("invariant", Some(target)) => {
                match has_fn(&m.invariants, target).or_else(|| has_fn(&m.inductive, target)) {
                    Some(name) => Ok(crate::Expect::Invariant(Some(name))),
                    None => err(
                        target.span,
                        format!("{} isn't one of the model's invariants", target.text()),
                    ),
                }
            }
            ("step_property", None) => {
                if m.step_properties.is_empty() {
                    return err(value.span, "the model has no step properties");
                }
                Ok(crate::Expect::StepProperty(None))
            }
            ("step_property", Some(target)) => match has_fn(&m.step_properties, target) {
                Some(name) => Ok(crate::Expect::StepProperty(Some(name))),
                None => err(
                    target.span,
                    format!("{} isn't one of the model's step properties", target.text()),
                ),
            },
            ("property", None) => {
                if m.properties.is_empty() {
                    return err(value.span, "the model has no properties");
                }
                Ok(crate::Expect::Property(None))
            }
            ("property", Some(target)) => {
                let text = target.text();
                let qual = self.qualify(target);
                match m.properties.iter().find(|p| p.name == text || p.name == qual) {
                    Some(found) => Ok(crate::Expect::Property(Some(found.name.clone()))),
                    None => err(
                        target.span,
                        format!("{} isn't one of the model's properties", target.text()),
                    ),
                }
            }
            _ => err(value.span, help),
        }
    }

    /// A temporal formula, `around` which is what encloses it.
    fn temporal(
        &mut self,
        b: &mut Body,
        e: &Expr,
        state: Ty,
        depth: u32,
        around: Around,
    ) -> R<ir::Temporal> {
        self.temporal_in(b, e, state, depth, around, None)
    }

    /// `changes` is the nearest enclosing within(k); named formulas expand in that scope.
    fn temporal_in(
        &mut self,
        b: &mut Body,
        e: &Expr,
        state: Ty,
        depth: u32,
        around: Around,
        changes: Option<u32>,
    ) -> R<ir::Temporal> {
        if self.depth + COST_EXPR > MAX_EXPR_DEPTH {
            return err(e.span, too_deep_message());
        }
        self.depth += COST_EXPR;
        let result = crate::grow_stack(|| self.temporal_expr(b, e, state, depth, around, changes));
        self.depth -= COST_EXPR;
        result
    }

    fn temporal_expr(
        &mut self,
        b: &mut Body,
        e: &Expr,
        state: Ty,
        depth: u32,
        around: Around,
        changes: Option<u32>,
    ) -> R<ir::Temporal> {
        use ir::{BranchFormula as B, BranchOp as Op, Temporal as T};
        if depth > 32 {
            return err(e.span, "this formula refers to itself");
        }
        match &e.kind {
            ExprKind::Within { changes: k, body } => {
                if !body.stmts.is_empty() {
                    return err(body.span, "within(k) encloses a formula, not statements");
                }
                let p = self.temporal_in(b, &body.tail, state, depth, around, Some(*k))?;
                Ok(T::Branch(branching::state_formula(p, body.tail.span)?))
            }
            ExprKind::Call { callee, args } => {
                let ExprKind::Path(path) = &callee.kind else {
                    return err(e.span, "not a temporal formula");
                };
                let name = path.text();
                self.positional(args)?;
                let arg = |this: &mut Self, b: &mut Body, i: usize| {
                    this.temporal_in(b, &args[i].value, state, depth, Around::Operator, changes)
                };
                if let Some(op) = probability::operator(&name)
                    && !(args.is_empty()
                        && matches!(
                            self.callables.get(&self.qualify(path)),
                            Some(Callable::Formula { .. })
                        ))
                {
                    if changes.is_some() {
                        return err(e.span, "within(k) does not bound probability properties");
                    }
                    return self.probability_property(b, op, args, state, depth, e.span);
                }
                if let Some(op) = history::operator(&name) {
                    if changes.is_some() {
                        return err(
                            e.span,
                            format!("bounded past operator {name} is not supported yet"),
                        );
                    }
                    let history_arg = |this: &mut Self, b: &mut Body, i| {
                        history::predicate(arg(this, b, i)?, args[i].value.span)
                    };
                    let p = match (op, args.len()) {
                        (history::Operator::Unary(op), 1) => op(history_arg(self, b, 0)?),
                        (history::Operator::Since, 2) => ir::PastFormula::Since(
                            history_arg(self, b, 0)?,
                            history_arg(self, b, 1)?,
                        ),
                        (history::Operator::Since, _) => {
                            return err(e.span, "since takes two history predicates");
                        }
                        _ => return err(e.span, format!("{name} takes one history predicate")),
                    };
                    return Ok(T::Past(Box::new(p)));
                }
                if let Some(op) = branching::operator(&name, changes, e.span)? {
                    if args.len() != 1 {
                        return err(e.span, format!("{name} takes one formula"));
                    }
                    let p = branching::state_formula(arg(self, b, 0)?, args[0].value.span)?;
                    return Ok(T::Branch(Box::new(B::Paths(op, p))));
                }
                match (name.as_str(), args.len()) {
                    ("always", 1) => match arg(self, b, 0)? {
                        T::Branch(p) => Ok(T::Branch(Box::new(B::Paths(Op::Always(None), p)))),
                        p => Ok(T::Always(Box::new(p))),
                    },
                    ("eventually", 1) => {
                        let p = arg(self, b, 0)?;
                        if changes.is_some() || matches!(p, T::Branch(_)) {
                            return err(
                                e.span,
                                "eventually is linear-time; use inevitably for all progressing paths, or possibly for some path",
                            );
                        }
                        Ok(T::Eventually(Box::new(p)))
                    }
                    ("leads_to", 2) => {
                        let p = arg(self, b, 0)?;
                        let q = arg(self, b, 1)?;
                        if let Some(k) = changes {
                            // leadsToWithin_iff_dp: the trigger is checked at *every* reachable state.
                            let p = branching::state_formula(p, args[0].value.span)?;
                            let q = branching::state_formula(q, args[1].value.span)?;
                            let af = B::Paths(Op::Inevitably(Some(k)), q);
                            Ok(T::Branch(Box::new(B::Paths(
                                Op::Always(None),
                                Box::new(B::Implies(p, Box::new(af))),
                            ))))
                        } else if matches!(p, T::Branch(_)) || matches!(q, T::Branch(_)) {
                            err(e.span, "leads_to takes linear-time formulas outside within(k)")
                        } else {
                            Ok(T::LeadsTo(Box::new(p), Box::new(q)))
                        }
                    }
                    ("always" | "eventually", _) => {
                        err(e.span, format!("{name} takes one formula"))
                    }
                    ("leads_to", _) => err(e.span, "leads_to takes two formulas"),
                    ("weakly_fair" | "strongly_fair", _) => self.fair(b, e, state, depth),
                    _ => match self.callables.get(&self.qualify(path)).cloned() {
                        Some(Callable::Formula { item, fairness: false, unit })
                            if args.is_empty() =>
                        {
                            self.in_unit(unit, |this| {
                                this.temporal_in(
                                    b,
                                    &item.body.tail,
                                    state,
                                    depth + 1,
                                    around,
                                    changes,
                                )
                            })
                        }
                        Some(Callable::Formula { item, fairness: true, unit })
                            if args.is_empty() =>
                        {
                            self.in_unit(unit, |this| {
                                this.fair(b, &item.body.tail, state, depth + 1)
                            })
                        }
                        _ => err(e.span, format!("{name} isn't a temporal formula")),
                    },
                }
            }
            ExprKind::Unary { op: ast::UnaryOp::Not, operand } => {
                match self.temporal_in(b, operand, state, depth, around, changes)? {
                    T::Branch(p) => Ok(T::Branch(Box::new(B::Not(p)))),
                    T::Past(p) => Ok(T::Past(Box::new(ir::PastFormula::Not(p)))),
                    p => Ok(T::Not(Box::new(p))),
                }
            }
            ExprKind::Binary {
                op: op @ (BinaryOp::And | BinaryOp::Or | BinaryOp::Implies),
                lhs,
                rhs,
            } => {
                let l = self.temporal_in(b, lhs, state, depth, around, changes)?;
                let r = self.temporal_in(b, rhs, state, depth, around, changes)?;
                if matches!(l, T::Branch(_)) || matches!(r, T::Branch(_)) {
                    let l = branching::state_formula(l, lhs.span)?;
                    let r = branching::state_formula(r, rhs.span)?;
                    return Ok(T::Branch(Box::new(match op {
                        BinaryOp::And => B::And(l, r),
                        BinaryOp::Or => B::Or(l, r),
                        _ => B::Implies(l, r),
                    })));
                }
                if matches!(l, T::Past(_)) || matches!(r, T::Past(_)) {
                    let p = history::predicate(l, lhs.span)?;
                    let q = history::predicate(r, rhs.span)?;
                    return Ok(T::Past(Box::new(match op {
                        BinaryOp::And => ir::PastFormula::And(p, q),
                        BinaryOp::Or => ir::PastFormula::Or(p, q),
                        _ => ir::PastFormula::Implies(p, q),
                    })));
                }
                Ok(match op {
                    BinaryOp::And => T::And(vec![l, r]),
                    BinaryOp::Or => T::Or(vec![l, r]),
                    _ => T::Implies(Box::new(l), Box::new(r)),
                })
            }
            ExprKind::Quant { quant: quant @ (Quant::All | Quant::Exists), binders, body } => {
                if !body.stmts.is_empty() {
                    return err(body.span, "a formula's quantifier has no `let`s");
                }
                b.enter();
                let result = (|| {
                    let lowered = self.names(b, binders, "a formula's")?;
                    let inner = self.temporal_in(b, &body.tail, state, depth, around, changes)?;
                    if matches!(inner, T::Branch(_)) {
                        return err(
                            e.span,
                            "a domain quantifier over branching-time formulas isn't supported; quantify inside a state predicate instead",
                        );
                    }
                    Ok(lowered.into_iter().rev().fold(
                        inner,
                        |inner, (local, domain)| match quant {
                            Quant::All => T::All(local, domain, Box::new(inner)),
                            _ => T::Any(local, domain, Box::new(inner)),
                        },
                    ))
                })();
                b.leave();
                result
            }
            ExprKind::Any { binders, .. } if !binders.is_empty() => err(e.span, ANY_IS_A_CHOICE),
            ExprKind::Block(block) if block.stmts.is_empty() => {
                self.temporal_in(b, &block.tail, state, depth, around, changes)
            }
            ExprKind::Closure { params, body } => {
                if params.len() == 2 {
                    step_predicate(e.span, around)?;
                }
                let bool_ty = self.bool_ty();
                let (id, args) =
                    self.lift_fn(b, params, body, state, Some(bool_ty), "predicate")?;
                Ok(if params.len() == 1 { T::State(id, args) } else { T::Step(id, args) })
            }
            ExprKind::Path(path) => match self.callables.get(&self.qualify(path)).cloned() {
                Some(Callable::Fn { id, params, ret })
                    if self.program.ty(ret) == &Type::Bool
                        && params.iter().all(|p| *p == state) =>
                {
                    match params.len() {
                        1 => Ok(T::State(id, Vec::new())),
                        2 => {
                            step_predicate(e.span, around)?;
                            Ok(T::Step(id, Vec::new()))
                        }
                        _ => err(
                            e.span,
                            format!("{} isn't a predicate of a state or a step", path.text()),
                        ),
                    }
                }
                Some(Callable::Formula { item, fairness: false, unit }) => self
                    .in_unit(unit, |this| {
                        this.temporal_in(b, &item.body.tail, state, depth + 1, around, changes)
                    }),
                Some(Callable::Formula { item, fairness: true, unit }) => {
                    self.in_unit(unit, |this| this.fair(b, &item.body.tail, state, depth + 1))
                }
                _ => err(e.span, format!("{} isn't a predicate or a formula", path.text())),
            },
            _ => err(
                e.span,
                "a temporal formula is always, eventually, leads_to, weakly_fair, strongly_fair, \
                 a predicate, or these combined",
            ),
        }
    }

    /// A fairness in a temporal formula: that behaviors are fair to the actions it names.
    fn fair(&mut self, b: &mut Body, e: &Expr, state: Ty, depth: u32) -> R<ir::Temporal> {
        let mut fairness = Vec::new();
        self.fairness_in(b, Vec::new(), e, state, &mut fairness, depth)?;
        Ok(self.fairness_property(&fairness, state, self.sp(e.span)))
    }

    /// The enclosing locals that `body` may use, which a lifted closure takes as parameters.
    fn captures(&self, b: &Body, body: &Expr) -> Vec<(String, LocalId)> {
        let mut names = HashSet::new();
        names_in(body, &mut names);
        let mut out: Vec<(String, LocalId)> = Vec::new();
        for scope in &b.scopes {
            for (name, id) in scope {
                if names.contains(name.as_str()) {
                    out.retain(|(n, _)| n != name);
                    out.push((name.clone(), *id));
                }
            }
        }
        out
    }

    /// Lifts a closure over states into a function, with its captures as parameters after the
    /// states: the function, and the captures as arguments.
    fn lift_fn(
        &mut self,
        b: &mut Body,
        params: &[ast::Param],
        body: &Expr,
        state: Ty,
        ret: Option<Ty>,
        what: &str,
    ) -> R<(FnId, Vec<ir::Expr>)> {
        if params.is_empty() || params.len() > 2 {
            return err(body.span, format!("a {what} takes one state, or two for a step"));
        }
        let captures = self.captures(b, body);
        let mut inner = self.body(Ctx::Fn);
        for p in params {
            let ty = self.ty(&p.ty)?;
            self.expect_ty(ty, state, p.ty.span)?;
            inner.bind(&p.name.text, ty, p.name.span);
        }
        for (name, id) in &captures {
            inner.bind(name, b.ty(*id), body.span);
        }
        // The parameters are the states and the captures; the body may bind more locals.
        let params = inner.locals.len() as u32;
        let value = self.expr(&mut inner, body, ret)?;
        self.closures += 1;
        let id = FnId(self.program.fns.len() as u32);
        self.program.fns.push(ir::Function {
            name: format!("{} {}", what, self.closures),
            params,
            locals: inner.locals,
            ret: value.ty,
            body: value,
            recursive: false,
            span: self.sp(body.span),
        });
        let args = captures
            .iter()
            .map(|(_, id)| self.mk(ir::ExprKind::Local(*id), b.ty(*id), body.span))
            .collect();
        Ok((id, args))
    }

    fn fairness(&mut self, e: &Expr, state: Ty, out: &mut Vec<ir::Fairness>, depth: u32) -> R<()> {
        let mut body = self.body(Ctx::Formula);
        self.fairness_in(&mut body, Vec::new(), e, state, out, depth)
    }

    fn fairness_in(
        &mut self,
        b: &mut Body,
        binders: Vec<(LocalId, ir::Domain)>,
        e: &Expr,
        state: Ty,
        out: &mut Vec<ir::Fairness>,
        depth: u32,
    ) -> R<()> {
        if depth > 32 {
            return err(e.span, "this fairness refers to itself");
        }
        match &e.kind {
            ExprKind::Seq(items) => {
                for item in items {
                    self.fairness_in(b, binders.clone(), item, state, out, depth)?;
                }
                Ok(())
            }
            ExprKind::Quant { quant: Quant::All, binders: more, body } => {
                if !body.stmts.is_empty() {
                    return err(body.span, "a fairness's quantifier has no `let`s");
                }
                let mut all = binders;
                all.extend(self.names(b, more, "a fairness's")?);
                self.fairness_in(b, all, &body.tail, state, out, depth)
            }
            ExprKind::Path(path) => match self.callables.get(&self.qualify(path)).cloned() {
                Some(Callable::Formula { item, fairness: true, unit }) => self
                    .in_unit(unit, |this| {
                        this.fairness_in(b, binders, &item.body.tail, state, out, depth + 1)
                    }),
                _ => err(e.span, format!("{} isn't a function to `Fairness`", path.text())),
            },
            ExprKind::Call { callee, args } => {
                let ExprKind::Path(path) = &callee.kind else {
                    return err(e.span, "not a fairness");
                };
                let strong = match path.text().as_str() {
                    "weakly_fair" => false,
                    "strongly_fair" => true,
                    _ => {
                        return match self.callables.get(&self.qualify(path)).cloned() {
                            Some(Callable::Formula { item, fairness: true, unit })
                                if args.is_empty() =>
                            {
                                self.in_unit(unit, |this| {
                                    this.fairness_in(
                                        b,
                                        binders,
                                        &item.body.tail,
                                        state,
                                        out,
                                        depth + 1,
                                    )
                                })
                            }
                            _ => err(e.span, "a fairness is weakly_fair(..) or strongly_fair(..)"),
                        };
                    }
                };
                let mut action_arg = None;
                let mut changes_arg = None;
                for arg in args {
                    match arg.name.as_ref().map(|n| n.text.as_str()) {
                        None if action_arg.is_none() => action_arg = Some(&arg.value),
                        Some("changes") if changes_arg.is_none() => changes_arg = Some(&arg.value),
                        _ => {
                            return err(
                                arg.value.span,
                                "a fairness takes an action and, optionally, `changes: |s: State| ..`",
                            );
                        }
                    }
                }
                let Some(action_arg) = action_arg else {
                    return err(e.span, "a fairness takes an action");
                };
                let (action, args) = match &action_arg.kind {
                    ExprKind::Path(p) => match self.callables.get(&self.qualify(p)).cloned() {
                        Some(Callable::Action { id, params, .. }) if params == [state] => {
                            (id, Vec::new())
                        }
                        _ => {
                            return err(
                                action_arg.span,
                                format!("{} isn't an action of `self` alone", p.text()),
                            );
                        }
                    },
                    ExprKind::Closure { params, body } => {
                        self.lift_action(b, params, body, state)?
                    }
                    _ => {
                        return err(
                            action_arg.span,
                            "a fairness takes an action: `State::next` or `|s: State| s.step(p)`",
                        );
                    }
                };
                let changes = match changes_arg {
                    Some(arg) => {
                        let ExprKind::Closure { params, body } = &arg.kind else {
                            return err(
                                arg.span,
                                "changes takes a closure: `|s: State| (s.x, s.y)`",
                            );
                        };
                        if params.len() != 1 {
                            return err(arg.span, "changes takes one state");
                        }
                        let (id, captured) = self.lift_fn(
                            &mut self.body(Ctx::Formula),
                            params,
                            body,
                            state,
                            None,
                            "view",
                        )?;
                        debug_assert!(captured.is_empty());
                        Some(id)
                    }
                    None => None,
                };
                out.push(ir::Fairness {
                    strong,
                    locals: b.locals.clone(),
                    binders,
                    action,
                    args,
                    changes,
                    span: self.sp(e.span),
                });
                Ok(())
            }
            _ => err(e.span, "a fairness is weakly_fair(..), strongly_fair(..), or `all` of them"),
        }
    }

    fn lift_action(
        &mut self,
        b: &mut Body,
        params: &[ast::Param],
        body: &Expr,
        state: Ty,
    ) -> R<(ActionId, Vec<ir::Expr>)> {
        let [param] = params else { return err(body.span, "a fairness's action takes one state") };
        let captures = self.captures(b, body);
        let mut inner = self.body(Ctx::Action);
        let ty = self.ty(&param.ty)?;
        self.expect_ty(ty, state, param.ty.span)?;
        inner.bind(&param.name.text, ty, param.name.span);
        for (name, id) in &captures {
            inner.bind(name, b.ty(*id), body.span);
        }
        let params_count = inner.locals.len() as u32;
        let step = self.step_branch(&mut inner, body, state)?;
        self.closures += 1;
        let id = ActionId(self.program.actions.len() as u32);
        self.program.actions.push(ir::Action {
            name: format!("action {}", self.closures),
            params: params_count,
            locals: inner.locals,
            body: step,
            span: self.sp(body.span),
        });
        let args = captures
            .iter()
            .map(|(_, id)| self.mk(ir::ExprKind::Local(*id), b.ty(*id), body.span))
            .collect();
        Ok((id, args))
    }
}

/// For each node of a graph, whether it can reach itself.
/// Lowered binders, and the `let`s of the parts of the tuples they take apart, in order.
struct Bound {
    binders: Vec<(LocalId, ir::Domain)>,
    parts: Vec<(LocalId, ir::Expr)>,
}

/// A file's constants, in order.
fn const_items(file: &ast::File) -> impl Iterator<Item = &ast::ConstItem> {
    file.items.iter().filter_map(|i| match i {
        Item::Const(c) => Some(c),
        _ => None,
    })
}

/// The names a binder's pattern binds, in order.
fn pattern_names(p: &ast::Pattern) -> Vec<String> {
    match &p.kind {
        PatternKind::Path(path) if path.segments.len() == 1 => vec![path.text()],
        PatternKind::Tuple(items) => items.iter().flat_map(pattern_names).collect(),
        _ => Vec::new(),
    }
}

/// `body` inside `let`s, the first outermost.
enum StepPrefix {
    If(ir::Expr),
    Match(ir::Expr, ir::Pattern),
    OneOf(LocalId, ir::Expr),
    Bind(LocalId, ActionId, Vec<ir::Expr>),
    Let(LocalId, ir::Expr),
}

impl StepPrefix {
    fn wrap(self, then: ir::Step) -> ir::Step {
        match self {
            StepPrefix::If(cond) => {
                ir::Step::If { cond, then: Box::new(then), otherwise: Box::new(ir::Step::Stop) }
            }
            StepPrefix::Match(scrutinee, pattern) => ir::Step::Match {
                scrutinee,
                arms: vec![(pattern, then), (ir::Pattern::Wild, ir::Step::Stop)],
            },
            StepPrefix::OneOf(local, set) => {
                ir::Step::OneOf { local, domain: ir::Domain::Set(set), then: Box::new(then) }
            }
            StepPrefix::Bind(local, action, args) => {
                ir::Step::Bind { local, action, args, then: Box::new(then) }
            }
            StepPrefix::Let(local, value) => ir::Step::Let { local, value, then: Box::new(then) },
        }
    }
}

fn stmt_span(stmt: &Stmt) -> Span {
    match stmt {
        Stmt::Let { span, .. } | Stmt::Require { span, .. } | Stmt::RequireLet { span, .. } => {
            *span
        }
    }
}

fn with_lets(lets: Vec<(LocalId, ir::Expr)>, body: ir::Expr) -> ir::Expr {
    lets.into_iter().rev().fold(body, |body, (local, value)| {
        let (ty, span) = (body.ty, body.span);
        ir::Expr {
            kind: ir::ExprKind::Let { local, value: Box::new(value), body: Box::new(body) },
            ty,
            span,
        }
    })
}

/// Whether `e` reads `local`.
fn mentions(e: &ir::Expr, local: LocalId) -> bool {
    let mut found = false;
    e.visit(&mut |e| found |= matches!(e.kind, ir::ExprKind::Local(l) if l == local));
    found
}

fn reaches_itself(edges: &[Vec<usize>]) -> Vec<bool> {
    (0..edges.len())
        .map(|start| {
            let mut seen = vec![false; edges.len()];
            let mut stack: Vec<usize> = edges[start].clone();
            while let Some(node) = stack.pop() {
                if node == start {
                    return true;
                }
                if !seen[node] {
                    seen[node] = true;
                    stack.extend(&edges[node]);
                }
            }
            false
        })
        .collect()
}

fn flatten_or<'p>(p: &'p ir::Pattern, out: &mut Vec<&'p ir::Pattern>) {
    match p {
        ir::Pattern::Or(alts) => alts.iter().for_each(|a| flatten_or(a, out)),
        _ => out.push(p),
    }
}

static WILD: ir::Pattern = ir::Pattern::Wild;

/// A constructor of a type's values, as exhaustiveness checking sees it.
struct Head {
    kind: HeadKind,
    name: String,
    /// The name and type of each field, in order. Positional fields are named `0`, `1`, ...
    fields: Vec<(String, Ty)>,
}

enum HeadKind {
    Bool(bool),
    Ctor(u32),
    Tuple,
}

impl Head {
    /// This constructor applied to patterns for its fields, as a pattern.
    fn write(&self, fields: &[String]) -> String {
        match self.kind {
            HeadKind::Bool(_) => self.name.clone(),
            HeadKind::Tuple => format!("({})", fields.join(", ")),
            HeadKind::Ctor(_) if fields.is_empty() => self.name.clone(),
            HeadKind::Ctor(_) if self.fields[0].0 == "0" => {
                format!("{}({})", self.name, fields.join(", "))
            }
            HeadKind::Ctor(_) => {
                let named: Vec<String> = (self.fields.iter().zip(fields))
                    .filter(|(_, w)| *w != "_")
                    .map(|((name, _), w)| format!("{name}: {w}"))
                    .chain((fields.iter().any(|w| w == "_")).then(|| "..".to_string()))
                    .collect();
                format!("{} {{ {} }}", self.name, named.join(", "))
            }
        }
    }
}

/// Every one-segment name in `e`.
fn names_in<'e>(e: &'e Expr, out: &mut HashSet<&'e str>) {
    crate::grow_stack(|| names_in_inner(e, out));
}

fn names_in_inner<'e>(e: &'e Expr, out: &mut HashSet<&'e str>) {
    let mut walk = |e: &'e Expr| names_in(e, out);
    match &e.kind {
        ExprKind::Path(p) => {
            if p.segments.len() == 1 {
                out.insert(&p.segments[0].text);
            }
        }
        ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::BitVec(_)
        | ExprKind::SelfValue
        | ExprKind::Hole => {}
        ExprKind::Tuple(items) | ExprKind::Set(items) | ExprKind::Seq(items) => {
            items.iter().for_each(walk)
        }
        ExprKind::SetOf { value, binders, filter } | ExprKind::SeqOf { value, binders, filter } => {
            walk(value);
            binders.iter().for_each(|bi| binder_names(bi, out));
            if let Some(f) = filter {
                names_in(f, out);
            }
        }
        ExprKind::Map(pairs) => pairs.iter().for_each(|(k, v)| {
            names_in(k, out);
            names_in(v, out);
        }),
        ExprKind::MapOf { key, value, binders } => {
            walk(key);
            names_in(value, out);
            binders.iter().for_each(|bi| binder_names(bi, out));
        }
        ExprKind::Struct { fields, base, .. } => {
            for (name, value) in fields {
                match value {
                    Some(v) => names_in(v, out),
                    None => {
                        out.insert(&name.text);
                    }
                }
            }
            if let Some(base) = base {
                names_in(base, out);
            }
        }
        ExprKind::Call { callee, args } => {
            walk(callee);
            args.iter().for_each(|a| names_in(&a.value, out));
        }
        ExprKind::Method { receiver, args, .. } => {
            walk(receiver);
            args.iter().for_each(|a| names_in(&a.value, out));
        }
        ExprKind::Field { base, .. } | ExprKind::Component { base, .. } => walk(base),
        ExprKind::Index { base, index } => {
            walk(base);
            names_in(index, out);
        }
        ExprKind::Unary { operand, .. } => walk(operand),
        ExprKind::Binary { lhs, rhs, .. } | ExprKind::Range { lo: lhs, hi: rhs, .. } => {
            walk(lhs);
            names_in(rhs, out);
        }
        ExprKind::If { cond, then, otherwise } => {
            walk(cond);
            block_names(then, out);
            if let Some(o) = otherwise {
                names_in(o, out);
            }
        }
        ExprKind::Match { scrutinee, arms } => {
            walk(scrutinee);
            arms.iter().for_each(|a| names_in(&a.body, out));
        }
        ExprKind::Block(block) | ExprKind::Within { body: block, .. } => block_names(block, out),
        ExprKind::Random { set, outcome, .. } => {
            walk(set);
            block_names(outcome, out);
        }
        ExprKind::Quant { binders, body, .. } => {
            binders.iter().for_each(|bi| binder_names(bi, out));
            block_names(body, out);
        }
        ExprKind::Any { binders, body } => {
            binders.iter().for_each(|bi| binder_names(bi, out));
            match body {
                ast::AnyBody::Arms(arms) => arms.iter().for_each(|arm| names_in(arm, out)),
                ast::AnyBody::Block(block) => block_names(block, out),
            }
        }
        ExprKind::Closure { body, .. } => walk(body),
    }
}

fn binder_names<'e>(b: &'e ast::Binder, out: &mut HashSet<&'e str>) {
    if let ast::Domain::In(e) = &b.domain {
        names_in(e, out);
    }
}

fn block_names<'e>(b: &'e ast::Block, out: &mut HashSet<&'e str>) {
    for stmt in &b.stmts {
        match stmt {
            Stmt::Let { value, .. } => names_in(value, out),
            Stmt::Require { cond, .. } => names_in(cond, out),
            Stmt::RequireLet { value, .. } => names_in(value, out),
        }
    }
    names_in(&b.tail, out);
}

/// A range's bound as spock writes it, for its constant's name: `N - 1` for the end of `0..N`.
fn bound_text(e: &Expr, minus: Option<i64>) -> String {
    fn text(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Int(n) => n.to_string(),
            ExprKind::Path(p) => p.text(),
            ExprKind::Unary { op: ast::UnaryOp::Neg, operand } => format!("-{}", text(operand)),
            ExprKind::Binary { op, lhs, rhs } => {
                let side = |e: &Expr| match e.kind {
                    ExprKind::Binary { .. } => format!("({})", text(e)),
                    _ => text(e),
                };
                format!("{} {} {}", side(lhs), op.text(), side(rhs))
            }
            _ => "..".to_owned(),
        }
    }
    match (&e.kind, minus) {
        (ExprKind::Int(n), Some(m)) => match n.checked_sub(m) {
            Some(v) => v.to_string(),
            None => format!("{n} - {m}"),
        },
        (ExprKind::Binary { .. }, Some(m)) => format!("({}) - {m}", text(e)),
        (_, Some(m)) => format!("{} - {m}", text(e)),
        (_, None) => text(e),
    }
}

fn strip_expr_spans(e: &mut ir::Expr) {
    crate::grow_stack(|| strip_expr_spans_inner(e));
}

fn strip_expr_spans_inner(e: &mut ir::Expr) {
    e.span = ir::Span::default();
    match &mut e.kind {
        ir::ExprKind::Bool(_)
        | ir::ExprKind::Int(_)
        | ir::ExprKind::BitVec(_)
        | ir::ExprKind::Atom(_, _)
        | ir::ExprKind::Const(_)
        | ir::ExprKind::Local(_) => {}
        ir::ExprKind::Field(inner, _)
        | ir::ExprKind::Component(inner, _)
        | ir::ExprKind::Unary(_, inner) => strip_expr_spans(inner),
        ir::ExprKind::Index(a, b) | ir::ExprKind::Binary(_, a, b) => {
            strip_expr_spans(a);
            strip_expr_spans(b);
        }
        ir::ExprKind::Builtin(_, args)
        | ir::ExprKind::Call(_, args)
        | ir::ExprKind::Struct(_, args)
        | ir::ExprKind::Ctor(_, _, args)
        | ir::ExprKind::Tuple(args)
        | ir::ExprKind::Set(args)
        | ir::ExprKind::Seq(args)
        | ir::ExprKind::Enabled(_, args) => {
            for a in args {
                strip_expr_spans(a);
            }
        }
        ir::ExprKind::If { cond, then, otherwise } => {
            strip_expr_spans(cond);
            strip_expr_spans(then);
            strip_expr_spans(otherwise);
        }
        ir::ExprKind::Match { scrutinee, arms } => {
            strip_expr_spans(scrutinee);
            for (_, body) in arms {
                strip_expr_spans(body);
            }
        }
        ir::ExprKind::Let { value, body, .. } => {
            strip_expr_spans(value);
            strip_expr_spans(body);
        }
        ir::ExprKind::Map(entries) => {
            for (k, v) in entries {
                strip_expr_spans(k);
                strip_expr_spans(v);
            }
        }
        ir::ExprKind::Update { base, updates } => {
            strip_expr_spans(base);
            for (path, val) in updates {
                for step in path {
                    if let ir::PathStep::Index(idx) = step {
                        strip_expr_spans(idx);
                    }
                }
                strip_expr_spans(val);
            }
        }
        ir::ExprKind::Quant { binders, body, .. } => {
            for (_, d) in binders {
                if let Some(s) = d.expr_mut() {
                    strip_expr_spans(s);
                }
            }
            strip_expr_spans(body);
        }
        ir::ExprKind::Choose { domain, body, .. }
        | ir::ExprKind::MapOf { domain, value: body, .. } => {
            if let Some(s) = domain.expr_mut() {
                strip_expr_spans(s);
            }
            strip_expr_spans(body);
        }
        ir::ExprKind::SetOf { binders, filter, value }
        | ir::ExprKind::SeqOf { binders, filter, value } => {
            for (_, d) in binders {
                if let Some(s) = d.expr_mut() {
                    strip_expr_spans(s);
                }
            }
            if let Some(f) = filter {
                strip_expr_spans(f);
            }
            strip_expr_spans(value);
        }
        ir::ExprKind::SumOf { binders, value } => {
            for (_, d) in binders {
                if let Some(s) = d.expr_mut() {
                    strip_expr_spans(s);
                }
            }
            strip_expr_spans(value);
        }
    }
}

trait IntoSyntax {
    fn into_syntax(self) -> Span;
}

impl IntoSyntax for ir::Span {
    fn into_syntax(self) -> Span {
        Span { lo: self.lo, hi: self.hi }
    }
}

/// The expression that reads `path` of `base`: `base.f[k]`, for an update's step to compare.
fn place(base: &ir::Expr, path: &[ir::PathStep]) -> ir::Expr {
    let mut out = base.clone();
    for step in path {
        let kind = match step {
            ir::PathStep::Field(i) => ir::ExprKind::Field(Box::new(out.clone()), *i),
            ir::PathStep::Component(i) => ir::ExprKind::Component(Box::new(out.clone()), *i),
            ir::PathStep::Index(key) => {
                ir::ExprKind::Index(Box::new(out.clone()), Box::new(key.clone()))
            }
        };
        // The types don't matter here: `same` compares the reads, which the types follow.
        out = ir::Expr { kind, ty: out.ty, span: out.span };
    }
    out
}

/// Whether two expressions are the same but for where they are written and, for a place
/// [`place`] built, its types.
fn same(a: &ir::Expr, b: &ir::Expr) -> bool {
    fn shape(e: &ir::Expr) -> serde_json::Value {
        fn strip(v: &mut serde_json::Value) {
            match v {
                serde_json::Value::Object(map) => {
                    map.remove("span");
                    map.remove("ty");
                    map.values_mut().for_each(strip);
                }
                serde_json::Value::Array(items) => items.iter_mut().for_each(strip),
                _ => {}
            }
        }
        let mut v = serde_json::to_value(e).expect("an expression serializes");
        strip(&mut v);
        v
    }
    shape(a) == shape(b)
}

/// Whether two paths of one update may write the same place, or one a part of the other's:
/// two keys that aren't the same expression may be equal, but for two different literals.
fn overlap(a: &[ir::PathStep], b: &[ir::PathStep]) -> bool {
    for (x, y) in a.iter().zip(b) {
        match (x, y) {
            (ir::PathStep::Field(i), ir::PathStep::Field(j))
            | (ir::PathStep::Component(i), ir::PathStep::Component(j)) => {
                if i != j {
                    return false;
                }
            }
            (ir::PathStep::Index(k), ir::PathStep::Index(l)) => {
                if same(k, l) {
                    continue;
                }
                let literal = |e: &ir::Expr| {
                    matches!(
                        e.kind,
                        ir::ExprKind::Int(_) | ir::ExprKind::Bool(_) | ir::ExprKind::Atom(..)
                    )
                };
                return !(literal(k) && literal(l));
            }
            _ => return true,
        }
    }
    true
}

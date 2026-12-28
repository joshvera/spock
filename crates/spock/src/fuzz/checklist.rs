//! Exhaustive semantic language/IR coverage scoreboard for `spock x fuzz`.
//!
//! Uses exhaustive `match` arms over `spock_ir` enums so every new type, expression, operator,
//! step, pattern, builtin, temporal/branching/past/probabilistic formula, or model clause is
//! automatically tracked as an exact `hit / total (%)` checklist with named uncovered items.

use std::collections::BTreeSet;

use serde::Serialize;
use spock_ir::{
    BinOp, BranchFormula, BranchOp, Builtin, ContractOwner, Expr, ExprKind, Model, PastFormula,
    Pattern, ProbabilityOp, Program, RationalOp, Step, Temporal, TextOp, Type, UnOp, bitvec::BvOp,
    float::FloatOp,
};

const ALL_TYPES: &[&str] = &[
    "Bool", "Int", "Range", "Nat", "Def", "Set", "Map", "Seq", "Tuple", "BitVec", "Float",
    "Rational", "Char", "String",
];

const ALL_EXPRS: &[&str] = &[
    "Bool",
    "Int",
    "Atom",
    "Const",
    "Local",
    "Field",
    "Component",
    "Index",
    "Unary",
    "Binary",
    "Builtin",
    "Call",
    "If",
    "Match",
    "Let",
    "Struct",
    "Ctor",
    "Tuple",
    "Set",
    "Seq",
    "Map",
    "Update",
    "Quant",
    "Choose",
    "SetOf",
    "MapOf",
    "Enabled",
    "BitVec",
    "Float",
    "Rational",
    "Char",
    "Str",
];

const ALL_OPS: &[&str] = &[
    "UnOp::Not",
    "UnOp::Neg",
    "BinOp::And",
    "BinOp::Or",
    "BinOp::Implies",
    "BinOp::Eq",
    "BinOp::Ne",
    "BinOp::Lt",
    "BinOp::Le",
    "BinOp::Gt",
    "BinOp::Ge",
    "BinOp::Add",
    "BinOp::Sub",
    "BinOp::Mul",
    "BinOp::Div",
    "BinOp::Rem",
    "BinOp::Union",
    "BinOp::Intersect",
    "BinOp::Diff",
    "BinOp::In",
    "BinOp::Subset",
    "BinOp::Concat",
];

const ALL_STEPS: &[&str] =
    &["Yield", "Stop", "Let", "OneOf", "Any", "If", "Match", "Bind", "Random"];

const ALL_PATTERNS: &[&str] = &[
    "Wild", "Bind", "Bool", "Int", "Ctor", "Struct", "Tuple", "Or", "BitVec", "Float", "Rational",
    "Char", "Str",
];

const ALL_BUILTINS: &[&str] = &[
    "Contract::FunctionRequires",
    "Contract::FunctionEnsures",
    "Contract::ActionRequires",
    "Contract::ActionEnsures",
    // Core (17)
    "Len",
    "Keys",
    "HasKey",
    "Remove",
    "RangeSet",
    "RangeSetExcl",
    "UnionAll",
    "Subsets",
    "Maps",
    "Push",
    "Head",
    "Tail",
    "Slice",
    "Elements",
    "Min",
    "Max",
    "ToNat",
    // BitVec (11)
    "BitVec::Arith",
    "BitVec::DivRem",
    "BitVec::Bits",
    "BitVec::Not",
    "BitVec::Neg",
    "BitVec::Lt",
    "BitVec::Le",
    "BitVec::Gt",
    "BitVec::Ge",
    "BitVec::Cast",
    "BitVec::ToInt",
    // Float (32)
    "Float::Add",
    "Float::Sub",
    "Float::Mul",
    "Float::Div",
    "Float::Rem",
    "Float::Neg",
    "Float::Abs",
    "Float::Min",
    "Float::Max",
    "Float::Floor",
    "Float::Ceil",
    "Float::Round",
    "Float::Trunc",
    "Float::Sqrt",
    "Float::Eq",
    "Float::Ne",
    "Float::Lt",
    "Float::Le",
    "Float::Gt",
    "Float::Ge",
    "Float::TotalEq",
    "Float::IsNan",
    "Float::IsInfinite",
    "Float::IsFinite",
    "Float::ToBits",
    "Float::FromBits",
    "Float::Cast",
    "Float::FromInt",
    "Float::ToInt",
    // Rational (19)
    "Rational::New",
    "Rational::FromInt",
    "Rational::Num",
    "Rational::Den",
    "Rational::Add",
    "Rational::Sub",
    "Rational::Mul",
    "Rational::Div",
    "Rational::Neg",
    "Rational::Abs",
    "Rational::Lt",
    "Rational::Le",
    "Rational::Gt",
    "Rational::Ge",
    "Rational::Floor",
    "Rational::Ceil",
    "Rational::Trunc",
    "Rational::Round",
    "Rational::IsInt",
    // Text (20)
    "Text::CharCode",
    "Text::CharFromCode",
    "Text::CharLenUtf8",
    "Text::CharIsAscii",
    "Text::CharToString",
    "Text::StrLen",
    "Text::StrByteLen",
    "Text::StrConcat",
    "Text::StrIndex",
    "Text::StrSlice",
    "Text::StrChars",
    "Text::StrBytes",
    "Text::StrFromChars",
    "Text::StrContains",
    "Text::StrStartsWith",
    "Text::StrEndsWith",
    "Text::Lt",
    "Text::Le",
    "Text::Gt",
    "Text::Ge",
];

const ALL_TEMPORAL: &[&str] = &[
    // LTL (11)
    "LTL::State",
    "LTL::Step",
    "LTL::Not",
    "LTL::And",
    "LTL::Or",
    "LTL::Implies",
    "LTL::Always",
    "LTL::Eventually",
    "LTL::LeadsTo",
    "LTL::All",
    "LTL::Any",
    // Branching (6)
    "Branch::Possibly",
    "Branch::Always",
    "Branch::Inevitably",
    "Branch::PotentiallyAlways",
    "Branch::PossiblyNext",
    "Branch::PossiblyFair",
    // Past (6)
    "Past::Once",
    "Past::Historically",
    "Past::Since",
    "Past::Previously",
    "Past::WeakPreviously",
    "Past::PrevDistinct",
    // Probability (3)
    "Prob::AlmostSurely",
    "Prob::PositivelyAll",
    "Prob::PositivelyExists",
    // Fairness (2)
    "Fair::Weak",
    "Fair::Strong",
];

const ALL_MODEL: &[&str] = &[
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
    "recursive_fn",
];

#[derive(Debug, Default)]
pub struct SemanticChecklist {
    types: BTreeSet<&'static str>,
    exprs: BTreeSet<&'static str>,
    ops: BTreeSet<&'static str>,
    steps: BTreeSet<&'static str>,
    patterns: BTreeSet<&'static str>,
    builtins: BTreeSet<&'static str>,
    temporal: BTreeSet<&'static str>,
    model: BTreeSet<&'static str>,
}

#[derive(Debug, Default, Serialize)]
pub struct CategoryScore {
    pub hit: usize,
    pub total: usize,
    pub pct: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<&'static str>,
}

#[derive(Debug, Default, Serialize)]
pub struct SemanticReport {
    pub hit: usize,
    pub total: usize,
    pub pct: f64,
    pub types: CategoryScore,
    pub exprs: CategoryScore,
    pub ops: CategoryScore,
    pub steps: CategoryScore,
    pub patterns: CategoryScore,
    pub builtins: CategoryScore,
    pub temporal: CategoryScore,
    pub model: CategoryScore,
}

fn score_category(hit_set: &BTreeSet<&'static str>, all: &[&'static str]) -> CategoryScore {
    let total = all.len();
    let hit = all.iter().filter(|name| hit_set.contains(**name)).count();
    let missing: Vec<&'static str> =
        all.iter().copied().filter(|name| !hit_set.contains(*name)).collect();
    let pct =
        if total == 0 { 100.0 } else { ((hit as f64) * 1000.0 / (total as f64)).round() / 10.0 };
    CategoryScore { hit, total, pct, missing }
}

impl SemanticChecklist {
    pub fn record_program(&mut self, program: &Program) {
        for ty in &program.tys {
            self.types.insert(type_name(ty));
        }
        for c in &program.consts {
            if let Some(v) = &c.value {
                self.walk_expr(v);
            }
        }
        for f in &program.fns {
            if f.recursive {
                self.model.insert("recursive_fn");
            }
            self.walk_expr(&f.body);
        }
        for a in &program.actions {
            self.walk_step(&a.body);
        }
        self.record_model(&program.model);
    }

    pub fn report(&self) -> SemanticReport {
        let types = score_category(&self.types, ALL_TYPES);
        let exprs = score_category(&self.exprs, ALL_EXPRS);
        let ops = score_category(&self.ops, ALL_OPS);
        let steps = score_category(&self.steps, ALL_STEPS);
        let patterns = score_category(&self.patterns, ALL_PATTERNS);
        let builtins = score_category(&self.builtins, ALL_BUILTINS);
        let temporal = score_category(&self.temporal, ALL_TEMPORAL);
        let model = score_category(&self.model, ALL_MODEL);

        let hit = types.hit
            + exprs.hit
            + ops.hit
            + steps.hit
            + patterns.hit
            + builtins.hit
            + temporal.hit
            + model.hit;
        let total = types.total
            + exprs.total
            + ops.total
            + steps.total
            + patterns.total
            + builtins.total
            + temporal.total
            + model.total;
        let pct = if total == 0 {
            100.0
        } else {
            ((hit as f64) * 1000.0 / (total as f64)).round() / 10.0
        };

        SemanticReport {
            hit,
            total,
            pct,
            types,
            exprs,
            ops,
            steps,
            patterns,
            builtins,
            temporal,
            model,
        }
    }

    fn record_model(&mut self, m: &Model) {
        if !m.assumptions.is_empty() {
            self.model.insert("assumptions");
        }
        if !m.invariants.is_empty() {
            self.model.insert("invariants");
        }
        if !m.inductive.is_empty() {
            self.model.insert("inductive");
        }
        if !m.step_properties.is_empty() {
            self.model.insert("step_properties");
        }
        if !m.constraints.is_empty() {
            self.model.insert("constraints");
        }
        if !m.step_constraints.is_empty() {
            self.model.insert("step_constraints");
        }
        if !m.properties.is_empty() {
            self.model.insert("properties");
        }
        if !m.fairness.is_empty() {
            self.model.insert("fairness");
        }
        if !m.symmetry.is_empty() {
            self.model.insert("symmetry");
        }
        if m.view.is_some() {
            self.model.insert("view");
        }
        if m.deadlock {
            self.model.insert("deadlock");
        }
        if m.terminal.is_some() {
            self.model.insert("terminal");
        }
        if !m.hidden.is_empty() {
            self.model.insert("hidden");
        }
        for p in &m.properties {
            self.walk_temporal(&p.formula);
        }
        for f in &m.fairness {
            if f.strong {
                self.temporal.insert("Fair::Strong");
            } else {
                self.temporal.insert("Fair::Weak");
            }
        }
    }

    fn walk_temporal(&mut self, t: &Temporal) {
        match t {
            Temporal::State(_, args) | Temporal::Step(_, args) => {
                self.temporal.insert(if matches!(t, Temporal::State(..)) {
                    "LTL::State"
                } else {
                    "LTL::Step"
                });
                for a in args {
                    self.walk_expr(a);
                }
            }
            Temporal::Not(inner) => {
                self.temporal.insert("LTL::Not");
                self.walk_temporal(inner);
            }
            Temporal::And(xs) => {
                self.temporal.insert("LTL::And");
                for x in xs {
                    self.walk_temporal(x);
                }
            }
            Temporal::Or(xs) => {
                self.temporal.insert("LTL::Or");
                for x in xs {
                    self.walk_temporal(x);
                }
            }
            Temporal::Implies(a, b) => {
                self.temporal.insert("LTL::Implies");
                self.walk_temporal(a);
                self.walk_temporal(b);
            }
            Temporal::Always(inner) => {
                self.temporal.insert("LTL::Always");
                self.walk_temporal(inner);
            }
            Temporal::Eventually(inner) => {
                self.temporal.insert("LTL::Eventually");
                self.walk_temporal(inner);
            }
            Temporal::LeadsTo(a, b) => {
                self.temporal.insert("LTL::LeadsTo");
                self.walk_temporal(a);
                self.walk_temporal(b);
            }
            Temporal::Guarantees(a, b) => {
                self.temporal.insert("LTL::Guarantees");
                self.walk_temporal(a);
                self.walk_temporal(b);
            }
            Temporal::All(_, _, inner) => {
                self.temporal.insert("LTL::All");
                self.walk_temporal(inner);
            }
            Temporal::Any(_, _, inner) => {
                self.temporal.insert("LTL::Any");
                self.walk_temporal(inner);
            }
            Temporal::ExistsVar { body, .. } => {
                self.temporal.insert("LTL::ExistsVar");
                self.walk_temporal(body);
            }
            Temporal::ForallVar { body, .. } => {
                self.temporal.insert("LTL::ForallVar");
                self.walk_temporal(body);
            }
            Temporal::Branch(bf) => self.walk_branch(bf),
            Temporal::Past(pf) => self.walk_past(pf),
            Temporal::Probability(op, _) => {
                self.temporal.insert(match op {
                    ProbabilityOp::AlmostSurely => "Prob::AlmostSurely",
                    ProbabilityOp::PositivelyAll => "Prob::PositivelyAll",
                    ProbabilityOp::PositivelyExists => "Prob::PositivelyExists",
                });
            }
        }
    }

    fn walk_branch(&mut self, bf: &BranchFormula) {
        match bf {
            BranchFormula::State(_) => {}
            BranchFormula::Not(p) => self.walk_branch(p),
            BranchFormula::And(a, b) | BranchFormula::Or(a, b) | BranchFormula::Implies(a, b) => {
                self.walk_branch(a);
                self.walk_branch(b);
            }
            BranchFormula::Paths(op, inner) => {
                self.temporal.insert(match op {
                    BranchOp::Possibly(_) => "Branch::Possibly",
                    BranchOp::Always(_) => "Branch::Always",
                    BranchOp::Inevitably(_) => "Branch::Inevitably",
                    BranchOp::PotentiallyAlways => "Branch::PotentiallyAlways",
                    BranchOp::PossiblyNext => "Branch::PossiblyNext",
                    BranchOp::PossiblyFair(_) => "Branch::PossiblyFair",
                });
                self.walk_branch(inner);
            }
        }
    }

    fn walk_past(&mut self, pf: &PastFormula) {
        match pf {
            PastFormula::State(_) => {}
            PastFormula::Not(p) => self.walk_past(p),
            PastFormula::And(a, b) | PastFormula::Or(a, b) | PastFormula::Implies(a, b) => {
                self.walk_past(a);
                self.walk_past(b);
            }
            PastFormula::Once(p) => {
                self.temporal.insert("Past::Once");
                self.walk_past(p);
            }
            PastFormula::Historically(p) => {
                self.temporal.insert("Past::Historically");
                self.walk_past(p);
            }
            PastFormula::Since(a, b) => {
                self.temporal.insert("Past::Since");
                self.walk_past(a);
                self.walk_past(b);
            }
            PastFormula::Previously(p) => {
                self.temporal.insert("Past::Previously");
                self.walk_past(p);
            }
            PastFormula::WeakPreviously(p) => {
                self.temporal.insert("Past::WeakPreviously");
                self.walk_past(p);
            }
            PastFormula::PrevDistinct(p) => {
                self.temporal.insert("Past::PrevDistinct");
                self.walk_past(p);
            }
        }
    }

    fn walk_step(&mut self, step: &Step) {
        match step {
            Step::Yield(e) => {
                self.steps.insert("Yield");
                self.walk_expr(e);
            }
            Step::Stop => {
                self.steps.insert("Stop");
            }
            Step::Let { value, then, .. } => {
                self.steps.insert("Let");
                self.walk_expr(value);
                self.walk_step(then);
            }
            Step::OneOf { domain, then, .. } => {
                self.steps.insert("OneOf");
                self.walk_domain(domain);
                self.walk_step(then);
            }
            Step::Any(arms) => {
                self.steps.insert("Any");
                for a in arms {
                    self.walk_step(a);
                }
            }
            Step::If { cond, then, otherwise } => {
                self.steps.insert("If");
                self.walk_expr(cond);
                self.walk_step(then);
                self.walk_step(otherwise);
            }
            Step::Match { scrutinee, arms } => {
                self.steps.insert("Match");
                self.walk_expr(scrutinee);
                for (pat, s) in arms {
                    self.walk_pattern(pat);
                    self.walk_step(s);
                }
            }
            Step::Bind { args, then, .. } => {
                self.steps.insert("Bind");
                for a in args {
                    self.walk_expr(a);
                }
                self.walk_step(then);
            }
            Step::Random { domain, outcome, .. } => {
                self.steps.insert("Random");
                self.walk_domain(domain);
                self.walk_expr(outcome);
            }
        }
    }

    fn walk_domain(&mut self, domain: &spock_ir::Domain) {
        match domain {
            spock_ir::Domain::Set(e) | spock_ir::Domain::Seq(e) => self.walk_expr(e),
            spock_ir::Domain::Type(_) => {}
        }
    }

    fn walk_pattern(&mut self, pat: &Pattern) {
        match pat {
            Pattern::Wild => {
                self.patterns.insert("Wild");
            }
            Pattern::Bind(_) => {
                self.patterns.insert("Bind");
            }
            Pattern::Bool(_) => {
                self.patterns.insert("Bool");
            }
            Pattern::Int(_) => {
                self.patterns.insert("Int");
            }
            Pattern::Atom(..) => {
                self.patterns.insert("Atom");
            }
            Pattern::Ctor(_, _, ps) => {
                self.patterns.insert("Ctor");
                for p in ps {
                    self.walk_pattern(p);
                }
            }
            Pattern::Struct(_, ps) => {
                self.patterns.insert("Struct");
                for p in ps {
                    self.walk_pattern(p);
                }
            }
            Pattern::Tuple(ps) => {
                self.patterns.insert("Tuple");
                for p in ps {
                    self.walk_pattern(p);
                }
            }
            Pattern::Or(ps) => {
                self.patterns.insert("Or");
                for p in ps {
                    self.walk_pattern(p);
                }
            }
            Pattern::BitVec(_) => {
                self.patterns.insert("BitVec");
            }
            Pattern::Float(_) => {
                self.patterns.insert("Float");
            }
            Pattern::Rational(_) => {
                self.patterns.insert("Rational");
            }
            Pattern::Char(_) => {
                self.patterns.insert("Char");
            }
            Pattern::Str(_) => {
                self.patterns.insert("Str");
            }
        }
    }

    fn walk_expr(&mut self, expr: &Expr) {
        match &expr.kind {
            ExprKind::Bool(_) => {
                self.exprs.insert("Bool");
            }
            ExprKind::Int(_) => {
                self.exprs.insert("Int");
            }
            ExprKind::Atom(..) => {
                self.exprs.insert("Atom");
            }
            ExprKind::Const(_) => {
                self.exprs.insert("Const");
            }
            ExprKind::Local(_) => {
                self.exprs.insert("Local");
            }
            ExprKind::Field(base, _) => {
                self.exprs.insert("Field");
                self.walk_expr(base);
            }
            ExprKind::Component(base, _) => {
                self.exprs.insert("Component");
                self.walk_expr(base);
            }
            ExprKind::Index(base, idx) => {
                self.exprs.insert("Index");
                self.walk_expr(base);
                self.walk_expr(idx);
            }
            ExprKind::Unary(op, inner) => {
                self.exprs.insert("Unary");
                self.ops.insert(match op {
                    UnOp::Not => "UnOp::Not",
                    UnOp::Neg => "UnOp::Neg",
                });
                self.walk_expr(inner);
            }
            ExprKind::Binary(op, lhs, rhs) => {
                self.exprs.insert("Binary");
                self.ops.insert(binop_name(*op));
                self.walk_expr(lhs);
                self.walk_expr(rhs);
            }
            ExprKind::Builtin(b, args) => {
                self.exprs.insert("Builtin");
                self.builtins.insert(builtin_name(*b));
                for a in args {
                    self.walk_expr(a);
                }
            }
            ExprKind::Call(_, args) => {
                self.exprs.insert("Call");
                for a in args {
                    self.walk_expr(a);
                }
            }
            ExprKind::If { cond, then, otherwise } => {
                self.exprs.insert("If");
                self.walk_expr(cond);
                self.walk_expr(then);
                self.walk_expr(otherwise);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.exprs.insert("Match");
                self.walk_expr(scrutinee);
                for (pat, body) in arms {
                    self.walk_pattern(pat);
                    self.walk_expr(body);
                }
            }
            ExprKind::Let { value, body, .. } => {
                self.exprs.insert("Let");
                self.walk_expr(value);
                self.walk_expr(body);
            }
            ExprKind::Struct(_, fields) => {
                self.exprs.insert("Struct");
                for f in fields {
                    self.walk_expr(f);
                }
            }
            ExprKind::Ctor(_, _, args) => {
                self.exprs.insert("Ctor");
                for a in args {
                    self.walk_expr(a);
                }
            }
            ExprKind::Tuple(xs) => {
                self.exprs.insert("Tuple");
                for x in xs {
                    self.walk_expr(x);
                }
            }
            ExprKind::Set(xs) => {
                self.exprs.insert("Set");
                for x in xs {
                    self.walk_expr(x);
                }
            }
            ExprKind::Seq(xs) => {
                self.exprs.insert("Seq");
                for x in xs {
                    self.walk_expr(x);
                }
            }
            ExprKind::Map(pairs) => {
                self.exprs.insert("Map");
                for (k, v) in pairs {
                    self.walk_expr(k);
                    self.walk_expr(v);
                }
            }
            ExprKind::Update { base, updates } => {
                self.exprs.insert("Update");
                self.walk_expr(base);
                for (path, val) in updates {
                    for step in path {
                        if let spock_ir::PathStep::Index(ix) = step {
                            self.walk_expr(ix);
                        }
                    }
                    self.walk_expr(val);
                }
            }
            ExprKind::Quant { binders, body, .. } => {
                self.exprs.insert("Quant");
                for (_, dom) in binders {
                    self.walk_domain(dom);
                }
                self.walk_expr(body);
            }
            ExprKind::Choose { domain, body, .. } => {
                self.exprs.insert("Choose");
                self.walk_domain(domain);
                self.walk_expr(body);
            }
            ExprKind::SetOf { binders, filter, value } => {
                self.exprs.insert("SetOf");
                for (_, dom) in binders {
                    self.walk_domain(dom);
                }
                if let Some(f) = filter {
                    self.walk_expr(f);
                }
                self.walk_expr(value);
            }
            ExprKind::MapOf { domain, value, .. } => {
                self.exprs.insert("MapOf");
                self.walk_domain(domain);
                self.walk_expr(value);
            }
            ExprKind::Enabled(_, args) => {
                self.exprs.insert("Enabled");
                for a in args {
                    self.walk_expr(a);
                }
            }
            ExprKind::BitVec(_) => {
                self.exprs.insert("BitVec");
            }
            ExprKind::Float(_) => {
                self.exprs.insert("Float");
            }
            ExprKind::Rational(_) => {
                self.exprs.insert("Rational");
            }
            ExprKind::Char(_) => {
                self.exprs.insert("Char");
            }
            ExprKind::Str(_) => {
                self.exprs.insert("Str");
            }
            ExprKind::SeqOf { binders, filter, value } => {
                self.exprs.insert("SeqOf");
                for (_, d) in binders {
                    self.walk_domain(d);
                }
                if let Some(f) = filter {
                    self.walk_expr(f);
                }
                self.walk_expr(value);
            }
            ExprKind::SumOf { binders, value } => {
                self.exprs.insert("SumOf");
                for (_, d) in binders {
                    self.walk_domain(d);
                }
                self.walk_expr(value);
            }
        }
    }
}

fn type_name(ty: &Type) -> &'static str {
    match ty {
        Type::Bool => "Bool",
        Type::Int => "Int",
        Type::Range { .. } => "Range",
        Type::Nat => "Nat",
        Type::Def(_) => "Def",
        Type::Set(_) => "Set",
        Type::Map(_, _) => "Map",
        Type::Seq(_) => "Seq",
        Type::Tuple(_) => "Tuple",
        Type::BitVec(_) => "BitVec",
        Type::Float(_) => "Float",
        Type::Rational => "Rational",
        Type::Char => "Char",
        Type::String => "String",
    }
}

fn binop_name(op: BinOp) -> &'static str {
    match op {
        BinOp::And => "BinOp::And",
        BinOp::Or => "BinOp::Or",
        BinOp::Implies => "BinOp::Implies",
        BinOp::Eq => "BinOp::Eq",
        BinOp::Ne => "BinOp::Ne",
        BinOp::Lt => "BinOp::Lt",
        BinOp::Le => "BinOp::Le",
        BinOp::Gt => "BinOp::Gt",
        BinOp::Ge => "BinOp::Ge",
        BinOp::Add => "BinOp::Add",
        BinOp::Sub => "BinOp::Sub",
        BinOp::Mul => "BinOp::Mul",
        BinOp::Div => "BinOp::Div",
        BinOp::Rem => "BinOp::Rem",
        BinOp::Union => "BinOp::Union",
        BinOp::Intersect => "BinOp::Intersect",
        BinOp::Diff => "BinOp::Diff",
        BinOp::In => "BinOp::In",
        BinOp::Subset => "BinOp::Subset",
        BinOp::Concat => "BinOp::Concat",
    }
}

fn builtin_name(b: Builtin) -> &'static str {
    match b {
        Builtin::Contract { owner, post } => match (owner, post) {
            (ContractOwner::Function(_), false) => "Contract::FunctionRequires",
            (ContractOwner::Function(_), true) => "Contract::FunctionEnsures",
            (ContractOwner::Action(_), false) => "Contract::ActionRequires",
            (ContractOwner::Action(_), true) => "Contract::ActionEnsures",
        },
        Builtin::Len => "Len",
        Builtin::Keys => "Keys",
        Builtin::HasKey => "HasKey",
        Builtin::Remove => "Remove",
        Builtin::RangeSet => "RangeSet",
        Builtin::RangeSetExcl => "RangeSetExcl",
        Builtin::UnionAll => "UnionAll",
        Builtin::Subsets => "Subsets",
        Builtin::Maps => "Maps",
        Builtin::Push => "Push",
        Builtin::Head => "Head",
        Builtin::Tail => "Tail",
        Builtin::Slice => "Slice",
        Builtin::Elements => "Elements",
        Builtin::Min => "Min",
        Builtin::Max => "Max",
        Builtin::ToNat => "ToNat",
        Builtin::BitVec(bv) => match bv {
            BvOp::Arith(..) => "BitVec::Arith",
            BvOp::DivRem(_) => "BitVec::DivRem",
            BvOp::Bits(_) => "BitVec::Bits",
            BvOp::Not => "BitVec::Not",
            BvOp::Neg => "BitVec::Neg",
            BvOp::Lt => "BitVec::Lt",
            BvOp::Le => "BitVec::Le",
            BvOp::Gt => "BitVec::Gt",
            BvOp::Ge => "BitVec::Ge",
            BvOp::Cast(_) => "BitVec::Cast",
            BvOp::ToInt => "BitVec::ToInt",
        },
        Builtin::Float(fl) => match fl {
            FloatOp::Add => "Float::Add",
            FloatOp::Sub => "Float::Sub",
            FloatOp::Mul => "Float::Mul",
            FloatOp::Div => "Float::Div",
            FloatOp::Rem => "Float::Rem",
            FloatOp::Neg => "Float::Neg",
            FloatOp::Abs => "Float::Abs",
            FloatOp::Min => "Float::Min",
            FloatOp::Max => "Float::Max",
            FloatOp::Floor => "Float::Floor",
            FloatOp::Ceil => "Float::Ceil",
            FloatOp::Round => "Float::Round",
            FloatOp::Trunc => "Float::Trunc",
            FloatOp::Sqrt => "Float::Sqrt",
            FloatOp::Eq => "Float::Eq",
            FloatOp::Ne => "Float::Ne",
            FloatOp::Lt => "Float::Lt",
            FloatOp::Le => "Float::Le",
            FloatOp::Gt => "Float::Gt",
            FloatOp::Ge => "Float::Ge",
            FloatOp::TotalEq => "Float::TotalEq",
            FloatOp::IsNan => "Float::IsNan",
            FloatOp::IsInfinite => "Float::IsInfinite",
            FloatOp::IsFinite => "Float::IsFinite",
            FloatOp::ToBits => "Float::ToBits",
            FloatOp::FromBits(_) => "Float::FromBits",
            FloatOp::Cast(_) => "Float::Cast",
            FloatOp::FromInt(_) => "Float::FromInt",
            FloatOp::ToInt => "Float::ToInt",
            FloatOp::Nan(_) => "Float::Nan",
            FloatOp::Inf(_) => "Float::Inf",
            FloatOp::NegInf(_) => "Float::NegInf",
        },
        Builtin::Rational(r) => match r {
            RationalOp::New => "Rational::New",
            RationalOp::FromInt => "Rational::FromInt",
            RationalOp::Num => "Rational::Num",
            RationalOp::Den => "Rational::Den",
            RationalOp::Add => "Rational::Add",
            RationalOp::Sub => "Rational::Sub",
            RationalOp::Mul => "Rational::Mul",
            RationalOp::Div => "Rational::Div",
            RationalOp::Neg => "Rational::Neg",
            RationalOp::Abs => "Rational::Abs",
            RationalOp::Lt => "Rational::Lt",
            RationalOp::Le => "Rational::Le",
            RationalOp::Gt => "Rational::Gt",
            RationalOp::Ge => "Rational::Ge",
            RationalOp::Floor => "Rational::Floor",
            RationalOp::Ceil => "Rational::Ceil",
            RationalOp::Trunc => "Rational::Trunc",
            RationalOp::Round => "Rational::Round",
            RationalOp::IsInt => "Rational::IsInt",
        },
        Builtin::Text(t) => match t {
            TextOp::CharCode => "Text::CharCode",
            TextOp::CharFromCode => "Text::CharFromCode",
            TextOp::CharLenUtf8 => "Text::CharLenUtf8",
            TextOp::CharIsAscii => "Text::CharIsAscii",
            TextOp::CharToString => "Text::CharToString",
            TextOp::StrLen => "Text::StrLen",
            TextOp::StrByteLen => "Text::StrByteLen",
            TextOp::StrConcat => "Text::StrConcat",
            TextOp::StrIndex => "Text::StrIndex",
            TextOp::StrSlice => "Text::StrSlice",
            TextOp::StrChars => "Text::StrChars",
            TextOp::StrBytes => "Text::StrBytes",
            TextOp::StrFromChars => "Text::StrFromChars",
            TextOp::StrContains => "Text::StrContains",
            TextOp::StrStartsWith => "Text::StrStartsWith",
            TextOp::StrEndsWith => "Text::StrEndsWith",
            TextOp::Lt => "Text::Lt",
            TextOp::Le => "Text::Le",
            TextOp::Gt => "Text::Gt",
            TextOp::Ge => "Text::Ge",
        },
        Builtin::Defined => "Defined",
    }
}

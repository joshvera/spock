//! AFL / AFLFast 64 KiB edge-coverage bitmap, IR structural edge instrumentation, and
//! coverage-guided energy-scheduled corpus queue.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use spock_engine::cov::MAP_SIZE;
use spock_ir::{
    Builtin, Expr, ExprKind, Fairness, Model, Pattern, Program, Step, Temporal, Type, TypeDefKind,
};

/// AFL-style hit-count bucket table: maps raw 8-bit hit counts to 8 power-of-two bit buckets
/// (`1, 2, 3, 4..7, 8..15, 16..31, 32..127, 128..255`).
const COUNT_CLASS_LOOKUP: [u8; 256] = {
    let mut table = [0u8; 256];
    let mut i = 1usize;
    while i < 256 {
        table[i] = match i {
            1 => 1,
            2 => 2,
            3 => 4,
            4..=7 => 8,
            8..=15 => 16,
            16..=31 => 32,
            32..=127 => 64,
            _ => 128,
        };
        i += 1;
    }
    table
};

/// One execution's 64 KiB edge-coverage bitmap (reused across iterations to avoid allocation).
pub struct TraceBits {
    pub bits: Box<[u8; MAP_SIZE]>,
    prev_ir_loc: u32,
}

impl Default for TraceBits {
    fn default() -> Self {
        Self { bits: Box::new([0u8; MAP_SIZE]), prev_ir_loc: 0 }
    }
}

impl TraceBits {
    pub fn clear(&mut self) {
        self.bits.fill(0);
        self.prev_ir_loc = 0;
    }

    #[inline]
    pub fn record_edge(&mut self, cur_loc: u32) {
        let cur = cur_loc & (MAP_SIZE as u32 - 1);
        let idx = ((self.prev_ir_loc ^ cur) as usize) & (MAP_SIZE - 1);
        self.bits[idx] = self.bits[idx].saturating_add(1);
        self.prev_ir_loc = cur >> 1;
    }

    #[inline]
    pub fn record_feature(&mut self, domain: u16, tag: u64) {
        let mut h = DefaultHasher::new();
        domain.hash(&mut h);
        tag.hash(&mut h);
        let v = h.finish();
        let loc = ((v as u32) ^ ((v >> 16) as u32)) & (MAP_SIZE as u32 - 1);
        self.record_edge(loc);
    }

    /// Converts raw edge hit counts into AFL bucketed bitmasks in-place.
    pub fn classify_counts(&mut self) {
        for b in self.bits.iter_mut() {
            *b = COUNT_CLASS_LOOKUP[*b as usize];
        }
    }

    /// Walks the lowered `Program` IR to record AST/IR/type/temporal structural edge coverage.
    pub fn record_program(&mut self, program: &Program) {
        self.prev_ir_loc = 0x1337;
        for ty in &program.tys {
            let tag = type_tag(ty);
            self.record_feature(1, tag);
        }
        for td in &program.types {
            let tag = match &td.kind {
                TypeDefKind::Atoms(_) => 1,
                TypeDefKind::Struct(fields) => 2 + (fields.len().min(15) as u64) * 16,
                TypeDefKind::Variant(ctors) => 3 + (ctors.len().min(15) as u64) * 16,
                TypeDefKind::Abstract => 4,
            };
            self.record_feature(2, tag);
        }
        for f in &program.fns {
            self.record_feature(3, f.params as u64);
            self.walk_expr(&f.body);
        }
        for a in &program.actions {
            self.record_feature(4, a.params as u64);
            self.walk_step(&a.body);
        }
        self.record_model(&program.model);
    }

    fn record_model(&mut self, m: &Model) {
        let flags = (u64::from(!m.assumptions.is_empty()))
            | (u64::from(!m.invariants.is_empty()) << 1)
            | (u64::from(!m.inductive.is_empty()) << 2)
            | (u64::from(!m.step_properties.is_empty()) << 3)
            | (u64::from(!m.constraints.is_empty()) << 4)
            | (u64::from(!m.step_constraints.is_empty()) << 5)
            | (u64::from(!m.properties.is_empty()) << 6)
            | (u64::from(!m.fairness.is_empty()) << 7)
            | (u64::from(!m.symmetry.is_empty()) << 8)
            | (u64::from(m.view.is_some()) << 9)
            | (u64::from(m.deadlock) << 10)
            | (u64::from(m.terminal.is_some()) << 11);
        self.record_feature(5, flags);
        for p in &m.properties {
            self.walk_temporal(&p.formula);
        }
        for f in &m.fairness {
            self.record_fairness(f);
        }
    }

    fn record_fairness(&mut self, f: &Fairness) {
        let tag = (u64::from(f.strong))
            | (u64::from(!f.binders.is_empty()) << 1)
            | (u64::from(f.changes.is_some()) << 2);
        self.record_feature(6, tag);
    }

    fn walk_temporal(&mut self, t: &Temporal) {
        let tag = match t {
            Temporal::State(..) => 1,
            Temporal::Step(..) => 2,
            Temporal::Not(inner) => {
                self.record_feature(7, 3);
                self.walk_temporal(inner);
                return;
            }
            Temporal::And(xs) => {
                self.record_feature(7, 4);
                for x in xs {
                    self.walk_temporal(x);
                }
                return;
            }
            Temporal::Or(xs) => {
                self.record_feature(7, 5);
                for x in xs {
                    self.walk_temporal(x);
                }
                return;
            }
            Temporal::Implies(a, b) => {
                self.record_feature(7, 6);
                self.walk_temporal(a);
                self.walk_temporal(b);
                return;
            }
            Temporal::Always(inner) => {
                self.record_feature(7, 7);
                self.walk_temporal(inner);
                return;
            }
            Temporal::Eventually(inner) => {
                self.record_feature(7, 8);
                self.walk_temporal(inner);
                return;
            }
            Temporal::LeadsTo(a, b) => {
                self.record_feature(7, 9);
                self.walk_temporal(a);
                self.walk_temporal(b);
                return;
            }
            Temporal::All(_, _, inner) => {
                self.record_feature(7, 10);
                self.walk_temporal(inner);
                return;
            }
            Temporal::Any(_, _, inner) => {
                self.record_feature(7, 11);
                self.walk_temporal(inner);
                return;
            }
            Temporal::Branch(_) => 12,
            Temporal::Past(_) => 13,
            Temporal::Probability(_, _) => 14,
            Temporal::Guarantees(a, b) => {
                self.record_feature(7, 15);
                self.walk_temporal(a);
                self.walk_temporal(b);
                return;
            }
            Temporal::ExistsVar { body, .. } => {
                self.record_feature(7, 16);
                self.walk_temporal(body);
                return;
            }
            Temporal::ForallVar { body, .. } => {
                self.record_feature(7, 17);
                self.walk_temporal(body);
                return;
            }
        };
        self.record_feature(7, tag);
    }

    fn walk_step(&mut self, step: &Step) {
        for node in step.nodes() {
            let tag = match node {
                Step::Yield(e) => {
                    self.walk_expr(e);
                    1
                }
                Step::Stop => 2,
                Step::Let { value, .. } => {
                    self.walk_expr(value);
                    3
                }
                Step::OneOf { .. } => 4,
                Step::Bind { args, .. } => {
                    for a in args {
                        self.walk_expr(a);
                    }
                    5
                }
                Step::Any(arms) => 6 + (arms.len().min(8) as u64) * 16,
                Step::Match { scrutinee, arms } => {
                    self.walk_expr(scrutinee);
                    for (pat, _) in arms {
                        self.walk_pattern(pat);
                    }
                    7
                }
                Step::If { cond, .. } => {
                    self.walk_expr(cond);
                    8
                }
                Step::Random { outcome, .. } => {
                    self.walk_expr(outcome);
                    9
                }
            };
            self.record_feature(8, tag);
        }
    }

    fn walk_pattern(&mut self, pat: &Pattern) {
        let tag = match pat {
            Pattern::Wild => 1,
            Pattern::Bind(_) => 2,
            Pattern::Bool(_) => 3,
            Pattern::Int(_) => 4,
            Pattern::Atom(_, _) => 5,
            Pattern::Ctor(_, _, subs) => {
                for p in subs {
                    self.walk_pattern(p);
                }
                6
            }
            Pattern::Struct(_, subs) => {
                for p in subs {
                    self.walk_pattern(p);
                }
                7
            }
            Pattern::Tuple(subs) => {
                for p in subs {
                    self.walk_pattern(p);
                }
                8
            }
            Pattern::Or(subs) => {
                for p in subs {
                    self.walk_pattern(p);
                }
                9
            }
            Pattern::BitVec(_) => 10,
            Pattern::Float(_) => 11,
            Pattern::Rational(_) => 12,
            Pattern::Char(_) => 13,
            Pattern::Str(_) => 14,
        };
        self.record_feature(9, tag);
    }

    fn walk_expr(&mut self, expr: &Expr) {
        let tag = match &expr.kind {
            ExprKind::Bool(b) => 1 + u64::from(*b),
            ExprKind::Int(n) => 3 + if *n < 0 { 1 } else { 0 },
            ExprKind::Atom(_, _) => 5,
            ExprKind::Const(_) => 6,
            ExprKind::Local(_) => 7,
            ExprKind::Field(e, _) => {
                self.walk_expr(e);
                8
            }
            ExprKind::Component(e, _) => {
                self.walk_expr(e);
                9
            }
            ExprKind::Index(a, b) => {
                self.walk_expr(a);
                self.walk_expr(b);
                10
            }
            ExprKind::Unary(op, e) => {
                self.walk_expr(e);
                11 + (*op as u64)
            }
            ExprKind::Binary(op, a, b) => {
                self.walk_expr(a);
                self.walk_expr(b);
                20 + (*op as u64)
            }
            ExprKind::Builtin(b, args) => {
                for a in args {
                    self.walk_expr(a);
                }
                100 + builtin_tag(*b)
            }
            ExprKind::Call(_, args) => {
                for a in args {
                    self.walk_expr(a);
                }
                50
            }
            ExprKind::If { cond, then, otherwise } => {
                self.walk_expr(cond);
                self.walk_expr(then);
                self.walk_expr(otherwise);
                51
            }
            ExprKind::Match { scrutinee, arms } => {
                self.walk_expr(scrutinee);
                for (p, e) in arms {
                    self.walk_pattern(p);
                    self.walk_expr(e);
                }
                52
            }
            ExprKind::Let { value, body, .. } => {
                self.walk_expr(value);
                self.walk_expr(body);
                53
            }
            ExprKind::Struct(_, fields) => {
                for e in fields {
                    self.walk_expr(e);
                }
                54
            }
            ExprKind::Ctor(_, _, fields) => {
                for e in fields {
                    self.walk_expr(e);
                }
                55
            }
            ExprKind::Tuple(xs) => {
                for e in xs {
                    self.walk_expr(e);
                }
                56
            }
            ExprKind::Set(xs) => {
                for e in xs {
                    self.walk_expr(e);
                }
                57
            }
            ExprKind::Seq(xs) => {
                for e in xs {
                    self.walk_expr(e);
                }
                58
            }
            ExprKind::Map(pairs) => {
                for (k, v) in pairs {
                    self.walk_expr(k);
                    self.walk_expr(v);
                }
                59
            }
            ExprKind::Update { base, updates } => {
                self.walk_expr(base);
                for (_, v) in updates {
                    self.walk_expr(v);
                }
                60 + (updates.len().min(8) as u64)
            }
            ExprKind::Quant { exists, body, .. } => {
                self.walk_expr(body);
                70 + u64::from(*exists)
            }
            ExprKind::Choose { body, .. } => {
                self.walk_expr(body);
                72
            }
            ExprKind::SetOf { filter, value, .. } => {
                if let Some(f) = filter {
                    self.walk_expr(f);
                }
                self.walk_expr(value);
                73 + u64::from(filter.is_some())
            }
            ExprKind::MapOf { value, .. } => {
                self.walk_expr(value);
                75
            }
            ExprKind::Enabled(_, args) => {
                for a in args {
                    self.walk_expr(a);
                }
                76
            }
            ExprKind::BitVec(bv) => 77 + (bv.ty().width as u64),
            ExprKind::Float(fv) => 85 + (fv.ty as u64),
            ExprKind::Rational(_) => 90,
            ExprKind::Char(_) => 91,
            ExprKind::Str(_) => 92,
            ExprKind::SeqOf { filter, value, .. } => {
                if let Some(f) = filter {
                    self.walk_expr(f);
                }
                self.walk_expr(value);
                93 + u64::from(filter.is_some())
            }
            ExprKind::SumOf { value, .. } => {
                self.walk_expr(value);
                95
            }
        };
        self.record_feature(10, tag);
    }
}

fn type_tag(ty: &Type) -> u64 {
    match ty {
        Type::Bool => 1,
        Type::Int => 2,
        Type::Nat => 3,
        Type::Range { .. } => 4,
        Type::Def(_) => 5,
        Type::Tuple(xs) => 8 + (xs.len().min(8) as u64) * 16,
        Type::Set(_) => 9,
        Type::Seq(_) => 10,
        Type::Map(_, _) => 11,
        Type::BitVec(bv) => 20 + (bv.width as u64) * 2 + (bv.signedness as u64),
        Type::Float(ft) => 40 + (*ft as u64),
        Type::Rational => 50,
        Type::Char => 51,
        Type::String => 52,
    }
}

fn builtin_tag(b: Builtin) -> u64 {
    let mut h = DefaultHasher::new();
    b.hash(&mut h);
    h.finish() & 0xFFFF
}

/// Novelty report returned when ingesting an execution's coverage bitmap into the AFL queue.
#[derive(Debug, Clone, Copy, Default)]
pub struct Novelty {
    /// Brand-new edge indices never hit by any previous input.
    pub new_edges: usize,
    /// Previously-seen edges hit with a brand-new AFL hit-count bucket.
    pub new_buckets: usize,
}

impl Novelty {
    pub fn is_interesting(self) -> bool {
        self.new_edges > 0 || self.new_buckets > 0
    }
}

/// One seed / evolved `.spock` spec retained in the AFL coverage-guided corpus queue.
#[derive(Clone, Debug)]
pub struct CorpusEntry {
    pub origin: String,
    pub source: String,
    /// Number of times this entry has been selected for fuzzing.
    pub fuzz_count: u32,
    /// Minimum global hit frequency among edges covered by this entry (AFLFast rarity).
    pub rarest_edge_freq: u32,
    /// Number of edges covered by this entry.
    pub edge_count: usize,
    /// Whether this entry is currently `top_rated` for at least one edge.
    pub favored: bool,
}

/// AFL / AFLFast greybox fuzzing corpus manager.
pub struct AflQueue {
    /// Virgin bits bitmap (initialized to `0xFF`; bit cleared once `(edge, bucket)` is seen).
    virgin_bits: Box<[u8; MAP_SIZE]>,
    /// Number of corpus executions that hit each edge (for AFLFast energy scaling).
    edge_freq: Box<[u32; MAP_SIZE]>,
    /// Best (shortest source) corpus index covering each edge. AFL also weighs how long an input
    /// takes to run; that is left out so that the seed alone decides what is fuzzed.
    top_rated: Vec<Option<usize>>,
    /// All interesting inputs kept in the queue.
    pub entries: Vec<CorpusEntry>,
    /// Total distinct edge indices covered across the entire fuzz run.
    pub total_edges: usize,
    /// Total distinct `(edge, hit_bucket)` pairs covered.
    pub total_buckets: usize,
    /// Last iteration index that discovered new coverage.
    pub last_new_cov_iter: usize,
}

impl Default for AflQueue {
    fn default() -> Self {
        Self {
            virgin_bits: Box::new([0xFFu8; MAP_SIZE]),
            edge_freq: Box::new([0u32; MAP_SIZE]),
            top_rated: vec![None; MAP_SIZE],
            entries: Vec::new(),
            total_edges: 0,
            total_buckets: 0,
            last_new_cov_iter: 0,
        }
    }
}

impl AflQueue {
    /// Evaluates `trace` against `virgin_bits`; if it discovers new edges or new hit-count
    /// buckets (or if `force_keep` is true, e.g. user-provided seed corpus), inserts it into the
    /// queue and updates AFL `top_rated` / favored flags.
    pub fn ingest(
        &mut self,
        origin: String,
        source: String,
        trace: &mut TraceBits,
        iter: usize,
        force_keep: bool,
    ) -> Novelty {
        trace.classify_counts();
        let mut novelty = Novelty::default();
        let mut edge_count = 0usize;
        let mut rarest = u32::MAX;

        for (idx, &cls) in trace.bits.iter().enumerate() {
            if cls == 0 {
                continue;
            }
            edge_count += 1;
            let virgin = self.virgin_bits[idx];
            let fresh_bits = cls & virgin;
            if fresh_bits != 0 {
                if virgin == 0xFF {
                    novelty.new_edges += 1;
                    self.total_edges += 1;
                }
                let newly_set = fresh_bits.count_ones() as usize;
                novelty.new_buckets += newly_set;
                self.total_buckets += newly_set;
                self.virgin_bits[idx] = virgin & !cls;
            }
            self.edge_freq[idx] = self.edge_freq[idx].saturating_add(1);
            rarest = rarest.min(self.edge_freq[idx]);
        }

        if novelty.is_interesting() {
            self.last_new_cov_iter = iter;
        }

        if novelty.is_interesting() || force_keep {
            let new_idx = self.entries.len();
            let mut became_favored = false;

            for (idx, &cls) in trace.bits.iter().enumerate() {
                if cls == 0 {
                    continue;
                }
                let replace = match self.top_rated[idx] {
                    None => true,
                    Some(old_idx) => source.len() < self.entries[old_idx].source.len(),
                };
                if replace {
                    self.top_rated[idx] = Some(new_idx);
                    became_favored = true;
                }
            }

            self.entries.push(CorpusEntry {
                origin,
                source,
                fuzz_count: 0,
                rarest_edge_freq: if rarest == u32::MAX { 1 } else { rarest },
                edge_count,
                favored: became_favored,
            });

            if became_favored && self.entries.len().is_multiple_of(32) {
                self.recompute_favored();
            }
        }

        novelty
    }

    fn recompute_favored(&mut self) {
        for e in &mut self.entries {
            e.favored = false;
        }
        for slot in &self.top_rated {
            if let Some(i) = *slot {
                self.entries[i].favored = true;
            }
        }
    }

    pub fn favored_count(&self) -> usize {
        self.entries.iter().filter(|e| e.favored).count()
    }

    pub fn bitmap_density_pct(&self) -> f64 {
        (self.total_edges as f64) * 100.0 / (MAP_SIZE as f64)
    }

    /// Selects the next corpus entry to mutate using AFLFast-style energy weighting:
    /// strongly favors `favored` entries with rare edges and low `fuzz_count`.
    pub fn pick_weighted(&mut self, rand_u64: u64) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let mut total_weight: u64 = 0;
        for e in &self.entries {
            total_weight = total_weight.saturating_add(entry_energy(e));
        }
        if total_weight == 0 {
            let idx = (rand_u64 as usize) % self.entries.len();
            self.entries[idx].fuzz_count = self.entries[idx].fuzz_count.saturating_add(1);
            return Some(idx);
        }
        let mut target = rand_u64 % total_weight;
        for (i, e) in self.entries.iter_mut().enumerate() {
            let w = entry_energy(e);
            if target < w {
                e.fuzz_count = e.fuzz_count.saturating_add(1);
                return Some(i);
            }
            target -= w;
        }
        let last = self.entries.len() - 1;
        self.entries[last].fuzz_count = self.entries[last].fuzz_count.saturating_add(1);
        Some(last)
    }
}

/// AFLFast-inspired energy score: boosts `favored` entries, rare edges, and less-fuzzed entries.
fn entry_energy(e: &CorpusEntry) -> u64 {
    let base: u64 = if e.favored { 40 } else { 10 };
    // Exponential rarity boost for edges hit only a few times, plus slight edge-count reward.
    let rarity_boost = 16u64 / (e.rarest_edge_freq.max(1) as u64).min(16);
    let edge_bonus = (e.edge_count as u64 / 32).min(8);
    // Decay gently as an entry is fuzzed repeatedly so queue explores broadly.
    let decay = (e.fuzz_count as u64 / 4).min(12) + 1;
    ((base + rarity_boost * 4 + edge_bonus) / decay).max(1)
}

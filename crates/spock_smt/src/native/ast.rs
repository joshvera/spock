//! Hash-consed SMT-LIB2 sorts, terms, and symbol declarations.

use rustc_hash::FxHashMap;

use crate::native::rational::{BigInt, BigRat};

/// SMT-LIB2 S-expression distinguishing string literals `"..."` from symbols.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawSexp {
    Atom(String),
    Str(String),
    List(Vec<RawSexp>),
}

impl RawSexp {
    pub fn as_atom(&self) -> Option<&str> {
        match self {
            RawSexp::Atom(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            RawSexp::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_list(&self) -> Option<&[RawSexp]> {
        match self {
            RawSexp::List(items) => Some(items),
            _ => None,
        }
    }
}

/// Interned sort identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SortId(pub u32);

/// Interned term identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TermId(pub u32);

/// An SMT-LIB2 sort.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Sort {
    Bool,
    Int,
    Real,
    BitVec(u32),
    FloatingPoint { eb: u32, sb: u32 },
    RoundingMode,
    String,
    Seq(SortId),
    Array(SortId, SortId),
    Uninterpreted(String),
    Datatype(String),
}

/// A declared algebraic datatype constructor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CtorDef {
    pub name: String,
    pub fields: Vec<(String, SortId)>,
}

/// A declared algebraic datatype.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatatypeDef {
    pub name: String,
    pub sort: SortId,
    pub ctors: Vec<CtorDef>,
}

/// Signature of a declared function or constant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuncSig {
    pub params: Vec<SortId>,
    pub ret: SortId,
}

/// A `define-fun` macro definition expanded on demand during parsing.
#[derive(Debug, Clone)]
pub struct DefinedFun {
    pub params: Vec<(String, SortId)>,
    pub ret: SortId,
    pub body: RawSexp,
}

/// Unary / indexed fixed-width bit-vector operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BvUnaryOp {
    Not,
    Neg,
    Extract { hi: u32, lo: u32 },
    ZeroExtend(u32),
    SignExtend(u32),
    RotateLeft(u32),
    RotateRight(u32),
    Repeat(u32),
}

/// Binary fixed-width bit-vector operator returning a bit-vector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BvBinOp {
    And,
    Or,
    Xor,
    Nand,
    Nor,
    Xnor,
    Add,
    Sub,
    Mul,
    Udiv,
    Urem,
    Sdiv,
    Srem,
    Smod,
    Shl,
    Lshr,
    Ashr,
    Concat,
}

/// Binary fixed-width bit-vector comparison returning `Bool` (or `(_ BitVec 1)` for `Comp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BvCmpOp {
    Ult,
    Ule,
    Ugt,
    Uge,
    Slt,
    Sle,
    Sgt,
    Sge,
    Comp,
}

/// IEEE-754 rounding mode (`RoundingMode` sort in SMT-LIB2 `QF_FP`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoundingMode {
    /// Round to nearest, ties to even (`RNE` / `roundNearestTiesToEven`).
    Rne,
    /// Round to nearest, ties away from zero (`RNA` / `roundNearestTiesToAway`).
    Rna,
    /// Round toward +infinity (`RTP` / `roundTowardPositive`).
    Rtp,
    /// Round toward -infinity (`RTN` / `roundTowardNegative`).
    Rtn,
    /// Round toward zero (`RTZ` / `roundTowardZero`).
    Rtz,
}

/// Unary IEEE-754 floating-point predicate returning `Bool`.
#[allow(clippy::enum_variant_names)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FpPredOp {
    IsNan,
    IsInf,
    IsZero,
    IsNormal,
    IsSubnormal,
    IsPos,
    IsNeg,
}

/// Binary IEEE-754 floating-point comparison returning `Bool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FpCmpOp {
    Eq,
    Lt,
    Leq,
    Gt,
    Geq,
}

/// Unary IEEE-754 floating-point operator returning a `FloatingPoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FpUnaryOp {
    Neg,
    Abs,
    Sqrt(RoundingMode),
    RoundToIntegral(RoundingMode),
    ToFp { eb: u32, sb: u32, rm: RoundingMode },
}

/// Binary IEEE-754 floating-point operator returning a `FloatingPoint`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FpBinOp {
    Add(RoundingMode),
    Sub(RoundingMode),
    Mul(RoundingMode),
    Div(RoundingMode),
    Min,
    Max,
}

/// Hash-consed SMT-LIB2 term.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Term {
    BoolConst(bool),
    IntConst(BigInt),
    RealConst(BigRat),
    BvConst {
        value: BigInt,
        width: u32,
    },
    StrConst(String),
    Var {
        name: String,
        sort: SortId,
    },

    // Core Boolean / Equality
    Not(TermId),
    And(Vec<TermId>),
    Or(Vec<TermId>),
    Xor(TermId, TermId),
    Implies(TermId, TermId),
    Eq(TermId, TermId),
    Distinct(Vec<TermId>),
    Ite(TermId, TermId, TermId),

    // Arithmetic (LIA / LRA / LIRA)
    Neg(TermId),
    Add(Vec<TermId>),
    Sub(Vec<TermId>),
    Mul(Vec<TermId>),
    RealDiv(TermId, TermId),
    IntDiv(TermId, TermId),
    IntMod(TermId, TermId),
    Abs(TermId),
    Lt(TermId, TermId),
    Le(TermId, TermId),
    Gt(TermId, TermId),
    Ge(TermId, TermId),
    ToReal(TermId),
    ToInt(TermId),
    IsInt(TermId),

    // Theory of Fixed-Size Bit-Vectors (`QF_BV`)
    BvUnary {
        op: BvUnaryOp,
        arg: TermId,
        width: u32,
    },
    BvBinary {
        op: BvBinOp,
        lhs: TermId,
        rhs: TermId,
        width: u32,
    },
    BvCmp {
        op: BvCmpOp,
        lhs: TermId,
        rhs: TermId,
    },
    /// Unsigned bit-vector to non-negative integer conversion (`bv2nat` / `ubv_to_int`).
    BvToNat(TermId),
    /// Integer modulo `2^width` to fixed-width bit-vector conversion (`(_ int2bv width)`).
    IntToBv {
        arg: TermId,
        width: u32,
    },

    // Theory of IEEE-754 Floating-Point Arithmetic (`QF_FP`)
    RoundingModeConst(RoundingMode),
    FpConst {
        eb: u32,
        sb: u32,
        bits: BigInt,
    },
    FpFromParts {
        sign: TermId,
        exp: TermId,
        sig: TermId,
        eb: u32,
        sb: u32,
    },
    FpPred {
        op: FpPredOp,
        arg: TermId,
    },
    FpCmp {
        op: FpCmpOp,
        lhs: TermId,
        rhs: TermId,
    },
    FpUnary {
        op: FpUnaryOp,
        arg: TermId,
        eb: u32,
        sb: u32,
    },
    FpBinary {
        op: FpBinOp,
        lhs: TermId,
        rhs: TermId,
        eb: u32,
        sb: u32,
    },
    FpFromReal {
        rm: RoundingMode,
        arg: TermId,
        eb: u32,
        sb: u32,
    },
    FpFromBv {
        arg: TermId,
        eb: u32,
        sb: u32,
        signed: Option<RoundingMode>,
        unsigned: Option<RoundingMode>,
    },
    FpToBv {
        rm: RoundingMode,
        arg: TermId,
        width: u32,
        signed: bool,
    },
    FpToReal(TermId),

    // Theory of Arrays
    Select(TermId, TermId),
    Store(TermId, TermId, TermId),
    ConstArray {
        sort: SortId,
        value: TermId,
    },
    MapArray {
        op: String,
        args: Vec<TermId>,
        sort: SortId,
    },

    // Theory of Sequences (`Seq<E>`) and Strings (`String` = `Seq<Unicode scalar>`)
    SeqEmpty(SortId),
    SeqUnit(TermId, SortId),
    SeqConcat(TermId, TermId),
    SeqLen(TermId),
    SeqNth(TermId, TermId),
    SeqExtract(TermId, TermId, TermId),
    StrFromCode(TermId),
    StrToCode(TermId),
    StrPrefixOf(TermId, TermId),
    StrSuffixOf(TermId, TermId),
    StrContains(TermId, TermId),
    StrLt(TermId, TermId),
    StrLe(TermId, TermId),
    StrInCharRanges {
        str_term: TermId,
        ranges: Vec<(u32, u32)>,
    },

    // Uninterpreted functions, datatype constructors/selectors, and generic ops
    App {
        func: String,
        args: Vec<TermId>,
        sort: SortId,
    },
    Tester {
        ctor: String,
        arg: TermId,
    },

    // Quantifiers and lambdas
    Forall {
        vars: Vec<(String, SortId)>,
        body: TermId,
        patterns: Vec<Vec<TermId>>,
    },
    Exists {
        vars: Vec<(String, SortId)>,
        body: TermId,
        patterns: Vec<Vec<TermId>>,
    },
    Lambda {
        vars: Vec<(String, SortId)>,
        body: TermId,
        sort: SortId,
    },
}

/// Hash-consed arena storing all sorts, terms, and SMT-LIB2 symbol declarations.
#[derive(Debug)]
pub struct TermArena {
    sorts: Vec<Sort>,
    sort_map: FxHashMap<Sort, SortId>,
    terms: Vec<Term>,
    term_sorts: Vec<SortId>,
    term_map: FxHashMap<Term, TermId>,

    pub bool_sort: SortId,
    pub int_sort: SortId,
    pub real_sort: SortId,
    pub string_sort: SortId,

    pub true_term: TermId,
    pub false_term: TermId,

    // Declarations
    pub named_sorts: FxHashMap<String, SortId>,
    pub funcs: FxHashMap<String, FuncSig>,
    pub defined_funs: FxHashMap<String, DefinedFun>,
    pub datatypes: FxHashMap<String, DatatypeDef>,
    /// Constructor name -> (datatype name, ctor index).
    pub ctor_lookup: FxHashMap<String, (String, usize)>,
    /// Selector name -> (datatype name, ctor index, field index).
    pub selector_lookup: FxHashMap<String, (String, usize, usize)>,
}

impl Default for TermArena {
    fn default() -> Self {
        Self::new()
    }
}

impl TermArena {
    pub fn new() -> Self {
        let mut arena = Self {
            sorts: Vec::new(),
            sort_map: FxHashMap::default(),
            terms: Vec::new(),
            term_sorts: Vec::new(),
            term_map: FxHashMap::default(),
            bool_sort: SortId(0),
            int_sort: SortId(0),
            real_sort: SortId(0),
            string_sort: SortId(0),
            true_term: TermId(0),
            false_term: TermId(0),
            named_sorts: FxHashMap::default(),
            funcs: FxHashMap::default(),
            defined_funs: FxHashMap::default(),
            datatypes: FxHashMap::default(),
            ctor_lookup: FxHashMap::default(),
            selector_lookup: FxHashMap::default(),
        };
        arena.bool_sort = arena.intern_sort(Sort::Bool);
        arena.int_sort = arena.intern_sort(Sort::Int);
        arena.real_sort = arena.intern_sort(Sort::Real);
        arena.string_sort = arena.intern_sort(Sort::String);
        arena.named_sorts.insert("Bool".to_owned(), arena.bool_sort);
        arena.named_sorts.insert("Int".to_owned(), arena.int_sort);
        arena.named_sorts.insert("Real".to_owned(), arena.real_sort);
        arena.named_sorts.insert("String".to_owned(), arena.string_sort);
        arena.true_term = arena.intern_term(Term::BoolConst(true), arena.bool_sort);
        arena.false_term = arena.intern_term(Term::BoolConst(false), arena.bool_sort);
        arena
    }

    pub fn intern_sort(&mut self, sort: Sort) -> SortId {
        if let Some(&id) = self.sort_map.get(&sort) {
            return id;
        }
        let id = SortId(self.sorts.len() as u32);
        self.sorts.push(sort.clone());
        self.sort_map.insert(sort, id);
        id
    }

    #[inline]
    pub fn sort(&self, id: SortId) -> &Sort {
        &self.sorts[id.0 as usize]
    }

    pub fn format_sort(&self, id: SortId) -> String {
        match self.sort(id) {
            Sort::Bool => "Bool".to_owned(),
            Sort::Int => "Int".to_owned(),
            Sort::Real => "Real".to_owned(),
            Sort::BitVec(w) => format!("(_ BitVec {w})"),
            Sort::FloatingPoint { eb, sb } => format!("(_ FloatingPoint {eb} {sb})"),
            Sort::RoundingMode => "RoundingMode".to_owned(),
            Sort::String => "String".to_owned(),
            Sort::Seq(e) => format!("(Seq {})", self.format_sort(*e)),
            Sort::Array(k, v) => {
                format!("(Array {} {})", self.format_sort(*k), self.format_sort(*v))
            }
            Sort::Uninterpreted(name) | Sort::Datatype(name) => name.clone(),
        }
    }

    pub fn declare_sort(&mut self, name: String) -> SortId {
        let id = self.intern_sort(Sort::Uninterpreted(name.clone()));
        self.named_sorts.insert(name, id);
        id
    }

    pub fn declare_fun(&mut self, name: String, params: Vec<SortId>, ret: SortId) {
        self.funcs.insert(name, FuncSig { params, ret });
    }

    pub fn declare_datatype(&mut self, def: DatatypeDef) {
        let dt_name = def.name.clone();
        let dt_sort = def.sort;
        self.named_sorts.insert(dt_name.clone(), dt_sort);
        for (ci, ctor) in def.ctors.iter().enumerate() {
            let param_sorts: Vec<SortId> = ctor.fields.iter().map(|(_, s)| *s).collect();
            self.funcs.insert(ctor.name.clone(), FuncSig { params: param_sorts, ret: dt_sort });
            self.ctor_lookup.insert(ctor.name.clone(), (dt_name.clone(), ci));
            for (fi, (sel, fsort)) in ctor.fields.iter().enumerate() {
                self.funcs.insert(sel.clone(), FuncSig { params: vec![dt_sort], ret: *fsort });
                self.selector_lookup.insert(sel.clone(), (dt_name.clone(), ci, fi));
            }
        }
        self.datatypes.insert(dt_name, def);
    }

    /// Returns the existing `TermId` if `term` is already interned, without allocating a new term.
    pub fn lookup_term(&self, term: &Term) -> Option<TermId> {
        self.term_map.get(term).copied()
    }

    pub fn intern_term(&mut self, term: Term, sort: SortId) -> TermId {
        if let Some(&id) = self.term_map.get(&term) {
            return id;
        }
        let id = TermId(self.terms.len() as u32);
        self.terms.push(term.clone());
        self.term_sorts.push(sort);
        self.term_map.insert(term, id);
        id
    }

    #[inline]
    pub fn term(&self, id: TermId) -> &Term {
        &self.terms[id.0 as usize]
    }

    #[inline]
    pub fn term_sort(&self, id: TermId) -> SortId {
        self.term_sorts[id.0 as usize]
    }

    #[inline]
    pub fn num_terms(&self) -> usize {
        self.terms.len()
    }

    // --- Smart constructors with local simplification ---

    pub fn mk_bool(&mut self, b: bool) -> TermId {
        if b { self.true_term } else { self.false_term }
    }

    pub fn mk_int(&mut self, v: BigInt) -> TermId {
        self.intern_term(Term::IntConst(v), self.int_sort)
    }

    pub fn mk_real(&mut self, v: BigRat) -> TermId {
        self.intern_term(Term::RealConst(v), self.real_sort)
    }

    pub fn mk_var(&mut self, name: String, sort: SortId) -> TermId {
        self.intern_term(Term::Var { name, sort }, sort)
    }

    pub fn mk_not(&mut self, a: TermId) -> TermId {
        if a == self.true_term {
            return self.false_term;
        }
        if a == self.false_term {
            return self.true_term;
        }
        if let Term::Not(inner) = *self.term(a) {
            return inner;
        }
        self.intern_term(Term::Not(a), self.bool_sort)
    }

    pub fn mk_and(&mut self, args: Vec<TermId>) -> TermId {
        let mut flat = Vec::with_capacity(args.len());
        for a in args {
            if a == self.false_term {
                return self.false_term;
            }
            if a == self.true_term {
                continue;
            }
            flat.push(a);
        }
        flat.sort_unstable();
        flat.dedup();
        match flat.len() {
            0 => self.true_term,
            1 => flat[0],
            _ => self.intern_term(Term::And(flat), self.bool_sort),
        }
    }

    pub fn mk_or(&mut self, args: Vec<TermId>) -> TermId {
        let mut flat = Vec::with_capacity(args.len());
        for a in args {
            if a == self.true_term {
                return self.true_term;
            }
            if a == self.false_term {
                continue;
            }
            flat.push(a);
        }
        flat.sort_unstable();
        flat.dedup();
        match flat.len() {
            0 => self.false_term,
            1 => flat[0],
            _ => self.intern_term(Term::Or(flat), self.bool_sort),
        }
    }

    pub fn mk_implies(&mut self, a: TermId, b: TermId) -> TermId {
        if a == self.false_term || b == self.true_term {
            return self.true_term;
        }
        if a == self.true_term {
            return b;
        }
        if b == self.false_term {
            return self.mk_not(a);
        }
        self.intern_term(Term::Implies(a, b), self.bool_sort)
    }

    pub fn mk_eq(&mut self, a: TermId, b: TermId) -> TermId {
        if a == b {
            return self.true_term;
        }
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        if let Some(eq) = self.const_eq(a, b, 0) {
            return self.mk_bool(eq);
        }
        self.intern_term(Term::Eq(a, b), self.bool_sort)
    }

    /// Exact constant-folding equality for ground constants (`Bool`, `Int`, `Real`, `String`,
    /// ground ADT constructors, and ground `ConstArray`/`Store` chains). Returns `None` if
    /// either side is non-constant or undecidable without full sort cardinality.
    pub fn const_eq(&self, a: TermId, b: TermId, depth: usize) -> Option<bool> {
        if a == b {
            return Some(true);
        }
        if depth > 16 {
            return None;
        }
        match (self.term(a), self.term(b)) {
            (Term::BoolConst(va), Term::BoolConst(vb)) => Some(va == vb),
            (Term::IntConst(va), Term::IntConst(vb)) => Some(va == vb),
            (Term::RealConst(va), Term::RealConst(vb)) => Some(va == vb),
            (Term::StrConst(va), Term::StrConst(vb)) => Some(va == vb),
            (Term::App { func: fa, args: aa, .. }, Term::App { func: fb, args: ab, .. })
                if self.ctor_lookup.contains_key(fa.as_str())
                    && self.ctor_lookup.contains_key(fb.as_str()) =>
            {
                if fa != fb {
                    return Some(false);
                }
                if aa.len() != ab.len() {
                    return Some(false);
                }
                let mut all_known_eq = true;
                for (&xa, &xb) in aa.iter().zip(ab) {
                    match self.const_eq(xa, xb, depth + 1) {
                        Some(false) => return Some(false),
                        Some(true) => {}
                        None => all_known_eq = false,
                    }
                }
                if all_known_eq { Some(true) } else { None }
            }
            (
                Term::ConstArray { .. } | Term::Store(_, _, _),
                Term::ConstArray { .. } | Term::Store(_, _, _),
            ) => self.const_array_eq(a, b, depth + 1),
            _ => None,
        }
    }

    fn unpack_const_array(&self, mut t: TermId) -> Option<(TermId, Vec<(TermId, TermId)>)> {
        let mut writes = Vec::new();
        for _ in 0..64 {
            match *self.term(t) {
                Term::ConstArray { value, .. } => {
                    writes.reverse();
                    return Some((value, writes));
                }
                Term::Store(base, k, v) => {
                    writes.push((k, v));
                    t = base;
                }
                _ => return None,
            }
        }
        None
    }

    fn const_array_lookup(
        &self,
        def: TermId,
        writes: &[(TermId, TermId)],
        key: TermId,
        depth: usize,
    ) -> Option<TermId> {
        for &(wk, wv) in writes.iter().rev() {
            if self.const_eq(wk, key, depth + 1)? {
                return Some(wv);
            }
        }
        Some(def)
    }

    fn const_array_eq(&self, a: TermId, b: TermId, depth: usize) -> Option<bool> {
        let (def_a, writes_a) = self.unpack_const_array(a)?;
        let (def_b, writes_b) = self.unpack_const_array(b)?;
        // Check all keys written in either chain.
        for &(k, _) in writes_a.iter().chain(writes_b.iter()) {
            let va = self.const_array_lookup(def_a, &writes_a, k, depth)?;
            let vb = self.const_array_lookup(def_b, &writes_b, k, depth)?;
            if !self.const_eq(va, vb, depth + 1)? {
                return Some(false);
            }
        }
        match self.const_eq(def_a, def_b, depth + 1)? {
            true => Some(true),
            false => {
                // Distinct defaults differ on infinitely many keys when key sort is infinite.
                let Sort::Array(ks, _) = *self.sort(self.term_sort(a)) else {
                    return None;
                };
                if matches!(self.sort(ks), Sort::Int | Sort::Real | Sort::String | Sort::Seq(_)) {
                    Some(false)
                } else {
                    None
                }
            }
        }
    }

    pub fn mk_ite(&mut self, c: TermId, t: TermId, f: TermId) -> TermId {
        if c == self.true_term {
            return t;
        }
        if c == self.false_term {
            return f;
        }
        if t == f {
            return t;
        }
        let sort = self.term_sort(t);
        self.intern_term(Term::Ite(c, t, f), sort)
    }

    pub fn mk_select(&mut self, arr: TermId, idx: TermId) -> TermId {
        let val_sort = match *self.sort(self.term_sort(arr)) {
            Sort::Array(_, v) => v,
            _ => self.int_sort,
        };
        self.intern_term(Term::Select(arr, idx), val_sort)
    }

    pub fn mk_store(&mut self, arr: TermId, idx: TermId, val: TermId) -> TermId {
        let arr_sort = self.term_sort(arr);
        self.intern_term(Term::Store(arr, idx, val), arr_sort)
    }

    pub fn mk_str(&mut self, s: String) -> TermId {
        let sort = self.string_sort;
        self.intern_term(Term::StrConst(s), sort)
    }

    pub fn seq_elem_sort(&self, seq_sort: SortId) -> Option<SortId> {
        match *self.sort(seq_sort) {
            Sort::Seq(e) => Some(e),
            Sort::String => Some(self.int_sort),
            _ => None,
        }
    }

    pub fn mk_seq_empty(&mut self, seq_sort: SortId) -> TermId {
        if seq_sort == self.string_sort {
            return self.mk_str(String::new());
        }
        self.intern_term(Term::SeqEmpty(seq_sort), seq_sort)
    }

    pub fn mk_seq_unit(&mut self, elem: TermId, seq_sort: SortId) -> TermId {
        self.intern_term(Term::SeqUnit(elem, seq_sort), seq_sort)
    }

    pub fn mk_seq_concat(&mut self, a: TermId, b: TermId) -> TermId {
        let sort = self.term_sort(a);
        self.intern_term(Term::SeqConcat(a, b), sort)
    }

    pub fn mk_seq_len(&mut self, seq: TermId) -> TermId {
        self.intern_term(Term::SeqLen(seq), self.int_sort)
    }

    pub fn mk_seq_nth(&mut self, seq: TermId, idx: TermId) -> TermId {
        let elem_sort = self.seq_elem_sort(self.term_sort(seq)).unwrap_or(self.int_sort);
        self.intern_term(Term::SeqNth(seq, idx), elem_sort)
    }

    pub fn mk_seq_extract(&mut self, seq: TermId, off: TermId, len: TermId) -> TermId {
        let sort = self.term_sort(seq);
        self.intern_term(Term::SeqExtract(seq, off, len), sort)
    }
}

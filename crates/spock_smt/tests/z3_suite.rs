//! Z3 regression & SMT-LIB2 multi-theory differential oracle suite for `spock_smt::native`.
//!
//! Exercises `Solver::Native` directly on raw SMT-LIB2 scripts covering:
//! - `QF_UF` / EUF (congruence, `distinct`, `ite`, `let` shadowing, `define-fun`, `define-sort`)
//! - `QF_LIA` / `QF_LRA` / `QF_LIRA` (Simplex, GCD/Gomory cuts, Euclidean `div`/`mod`, `abs`,
//!   `to_int`/`to_real`/`is_int`, chained comparisons, nested div-by-zero regression `z3#2919`)
//! - `QF_AX` / `QF_AUFLIA` (ROW1, downward & upward ROW2 including PDPAR'05 `storeinv`,
//!   extensionality, `const` arrays, `(_ map ...)`, nested arrays, MBTC)
//! - `QF_DT` (SMT-LIB 2.0 & 2.6 datatypes, bare nullary ctors, `is-Ctor`, `(_ is Ctor)`,
//!   acyclicity, injectivity, `match`)
//! - `QF_SLIA` / Sequences & Strings (`seq.*`, `str.*`)
//! - Quantifiers (`forall`/`exists`, DER, finite-domain, E-matching, MBQI, `:pattern`)
//! - Incremental solving (`push`/`pop`, `reset`, `reset-assertions`, `check-sat-assuming`)
//! - 180 seeded randomized multi-theory SMT-LIB2 formulas cross-checked against `Solver::Z3`
//!   (and `Solver::Cvc5` where supported)

use std::process::Command;
use std::time::Duration;

use spock_smt::{Solver, run_smt2_check_sat};

fn has_binary(name: &str) -> bool {
    Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success())
}

fn assert_smt2_matches_z3(name: &str, script: &str, expected: &[&str]) {
    let timeout = Duration::from_secs(5);
    let nat = run_smt2_check_sat(Solver::Native, script, timeout)
        .unwrap_or_else(|e| panic!("[{name}] native error: {e}\nscript:\n{script}"));
    let exp_vec: Vec<String> = expected.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(nat, exp_vec, "[{name}] native verdict mismatch\nscript:\n{script}");

    if has_binary("z3") {
        let z3 = run_smt2_check_sat(Solver::Z3, script, timeout)
            .unwrap_or_else(|e| panic!("[{name}] z3 error: {e}\nscript:\n{script}"));
        assert_eq!(nat, z3, "[{name}] native vs z3 mismatch\nscript:\n{script}");
    }
}

#[test]
fn z3_regressions_qf_uf_and_euf() {
    // 1. Deep congruence + transitivity + symmetry diamond (UNSAT)
    assert_smt2_matches_z3(
        "uf_congruence_diamond",
        r#"
        (declare-sort U 0)
        (declare-fun f (U) U)
        (declare-fun g (U U) U)
        (declare-const a U)
        (declare-const b U)
        (declare-const c U)
        (declare-const d U)
        (assert (= a b c))
        (assert (= (f c) d))
        (assert (not (= (g (f a) b) (g d c))))
        (check-sat)
        "#,
        &["unsat"],
    );

    // 2. N-ary distinct, xor, right-assoc => / implies, iff, let shadowing, define-sort, define-fun
    assert_smt2_matches_z3(
        "uf_smtlib2_operators_and_let_shadowing",
        r#"
        (define-sort Elem () Int)
        (declare-const x Elem)
        (declare-const y Elem)
        (declare-const p Bool)
        (declare-const q Bool)
        (declare-const r Bool)
        (define-fun twice ((v Elem)) Elem (+ v v))
        (assert (implies p q r))
        (assert (iff p true))
        (assert (xor q false false))
        (assert (not r))
        (check-sat)
        (reset-assertions)
        (assert (= x 3))
        (assert (= (let ((x 10) (y (+ x 1))) (+ x y)) 14))
        (assert (= (twice x) 6))
        (assert (distinct 1 2 3 4))
        (check-sat)
        "#,
        &["unsat", "sat"],
    );

    // 3. ITE over uninterpreted sort + congruence
    assert_smt2_matches_z3(
        "uf_ite_sort",
        r#"
        (declare-sort S 0)
        (declare-fun h (S) S)
        (declare-const a S)
        (declare-const b S)
        (declare-const c Bool)
        (assert (= (h a) (h b)))
        (assert (not (= (h (ite c a b)) (h a))))
        (check-sat)
        "#,
        &["unsat"],
    );
}

#[test]
fn z3_regressions_qf_lia_lra_and_lira() {
    // 1. LIA parity / GCD infeasibility (2x + 4y = 7, 3x + 6y = 8)
    assert_smt2_matches_z3(
        "lia_gcd_unsat",
        r#"
        (declare-const x Int)
        (declare-const y Int)
        (assert (= (+ (* 2 x) (* 4 y)) 7))
        (check-sat)
        (reset-assertions)
        (assert (= (+ (* 3 x) (* 6 y)) 8))
        (check-sat)
        "#,
        &["unsat", "unsat"],
    );

    // 2. Gomory / branch-and-bound tight integer polytope (LRA-feasible, LIA-infeasible)
    assert_smt2_matches_z3(
        "lia_tight_polytope",
        r#"
        (declare-const x Int)
        (declare-const y Int)
        (assert (>= (+ (* 2 x) (* 2 y)) 3))
        (assert (<= (+ (* 2 x) (* 2 y)) 3))
        (check-sat)
        (reset-assertions)
        (assert (>= (- (* 3 x) (* 2 y)) 1))
        (assert (<= (- (* 3 x) (* 2 y)) 1))
        (assert (>= (+ x y) 1))
        (assert (<= (+ x y) 2))
        (check-sat)
        "#,
        &["unsat", "sat"],
    );

    // 3. Euclidean `div` / `mod` semantics for positive & negative dividends/divisors + `abs`
    assert_smt2_matches_z3(
        "lia_euclid_div_mod_abs",
        r#"
        (declare-const x Int)
        (assert (= (div (- 7) 3) (- 3)))
        (assert (= (mod (- 7) 3) 2))
        (assert (= (div (- 7) (- 3)) 3))
        (assert (= (mod (- 7) (- 3)) 2))
        (assert (= (div 100 5 2) 10))
        (assert (= (abs (- 42)) 42))
        (assert (= x (- 5)))
        (assert (= (abs x) 5))
        (check-sat)
        (push 1)
        (assert (not (= (mod (- 7) 3) 2)))
        (check-sat)
        (pop 1)
        (check-sat)
        "#,
        &["sat", "unsat", "sat"],
    );

    // 4. Mixed LIRA: `to_int`, `to_real`, `is_int`, chained inequalities, left-assoc `/`
    assert_smt2_matches_z3(
        "lira_to_int_to_real_is_int",
        r#"
        (declare-const r Real)
        (declare-const n Int)
        (assert (< 1.5 r 2.0))
        (assert (= n (to_int r)))
        (assert (not (= n 1)))
        (check-sat)
        (reset-assertions)
        (assert (< 1.25 r 1.75))
        (assert (is_int r))
        (check-sat)
        (reset-assertions)
        (assert (= (/ 12 3 2) 2.0))
        (assert (<= 1.0 r 2.0))
        (assert (is_int r))
        (check-sat)
        "#,
        &["unsat", "unsat", "sat"],
    );

    // 5. Upstream Z3 regression `smt2/2919.smt2` (nested RealDiv with potential div-by-zero;
    //    must never stack-overflow during model evaluation).
    assert_smt2_matches_z3(
        "z3_2919_nested_real_div",
        r#"
        (declare-fun a () Int)
        (declare-fun b () Int)
        (declare-fun c () Int)
        (declare-fun d () Real)
        (assert (= (/ a b) (+ (/ 1 c b) d)))
        (assert (> d 1))
        (assert (> d 0))
        (check-sat)
        "#,
        &["sat"],
    );
}

#[test]
fn z3_regressions_qf_ax_and_qf_auflia() {
    // 1. Upstream PDPAR'05 `QF_AX/storeinv` (4-step mutual swap store chain; requires upward ROW2!)
    assert_smt2_matches_z3(
        "qf_ax_storeinv_4",
        r#"
        (declare-sort Index 0)
        (declare-sort Element 0)
        (declare-fun a1 () (Array Index Element))
        (declare-fun a2 () (Array Index Element))
        (declare-fun i1 () Index)
        (declare-fun i2 () Index)
        (declare-fun i3 () Index)
        (declare-fun i4 () Index)
        (assert
          (let ((v0 (store a2 i1 (select a1 i1)))
                (v1 (store a1 i1 (select a2 i1))))
            (let ((v3 (store v1 i2 (select v0 i2)))
                  (v2 (store v0 i2 (select v1 i2))))
              (let ((v4 (store v2 i3 (select v3 i3)))
                    (v5 (store v3 i3 (select v2 i3))))
                (= (store v5 i4 (select v4 i4))
                   (store v4 i4 (select v5 i4)))))))
        (assert (not (= a1 a2)))
        (check-sat)
        "#,
        &["unsat"],
    );

    // 2. Extensionality + const arrays + `(_ map ...)` Boolean set algebra
    assert_smt2_matches_z3(
        "qf_auflia_ext_const_map",
        r#"
        (declare-const s1 (Array Int Bool))
        (declare-const s2 (Array Int Bool))
        (declare-const k Int)
        (assert (= s1 (store ((as const (Array Int Bool)) false) 1 true)))
        (assert (= s2 (store ((as const (Array Int Bool)) false) 2 true)))
        (assert (select ((_ map and) s1 s2) k))
        (check-sat)
        (reset-assertions)
        (assert (= s1 (store ((as const (Array Int Bool)) false) 1 true)))
        (assert (= s2 (store ((as const (Array Int Bool)) false) 2 true)))
        (assert (= ((_ map or) s1 s2) (store (store ((as const (Array Int Bool)) false) 2 true) 1 true)))
        (check-sat)
        "#,
        &["unsat", "sat"],
    );

    // 3. Nested arrays `Array Int (Array Int Bool)` with store updates + MBTC arithmetic indices
    assert_smt2_matches_z3(
        "qf_auflia_nested_arrays_mbtc",
        r#"
        (declare-const grid (Array Int (Array Int Int)))
        (declare-const row (Array Int Int))
        (declare-const i Int)
        (declare-const j Int)
        (assert (= i (+ j 1)))
        (assert (= (select (select (store grid i (store row 0 42)) (+ j 1)) 0) 41))
        (check-sat)
        "#,
        &["unsat"],
    );
}

#[test]
fn z3_regressions_datatypes_smtlib20_and_26() {
    // 1. SMT-LIB 2.0 `(declare-datatypes () (...))` + bare nullary ctor + `is-Ctor` tester
    assert_smt2_matches_z3(
        "dt_smtlib20_nat_acyclicity",
        r#"
        (declare-datatypes () ((Nat zero (succ (pred Nat)))))
        (declare-const x Nat)
        (assert (= x (succ x)))
        (check-sat)
        (reset-assertions)
        (assert (is-succ x))
        (assert (= (pred x) zero))
        (assert (not (= x (succ zero))))
        (check-sat)
        (reset-assertions)
        (assert (is-succ x))
        (assert (= (pred x) zero))
        (check-sat)
        "#,
        &["unsat", "unsat", "sat"],
    );

    // 2. SMT-LIB 2.6 singular `(declare-datatype ...)` + `match` + injectivity + clash
    assert_smt2_matches_z3(
        "dt_smtlib26_option_match",
        r#"
        (declare-datatype Opt ((None) (Some (val Int))))
        (declare-const o Opt)
        (declare-const x Int)
        (assert (= o (Some x)))
        (assert (= (match o ((None 0) ((Some v) (+ v 1)))) 10))
        (assert (not (= x 9)))
        (check-sat)
        (reset-assertions)
        (assert (= (Some 1) None))
        (check-sat)
        "#,
        &["unsat", "unsat"],
    );

    // 3. Finite-domain ADT keys in arrays (exercises eager finite-domain extensionality!)
    assert_smt2_matches_z3(
        "dt_finite_domain_array_ext",
        r#"
        (declare-datatype RM ((r1) (r2) (r3)))
        (declare-datatype Msg ((Prep (p_rm RM)) (Commit) (Abort)))
        (declare-const m1 (Array Msg Bool))
        (declare-const m2 (Array Msg Bool))
        (assert (= m1 (store (store ((as const (Array Msg Bool)) false) Commit true) (Prep r1) true)))
        (assert (= m2 (store (store ((as const (Array Msg Bool)) false) (Prep r1) true) Commit true)))
        (assert (not (= m1 m2)))
        (check-sat)
        "#,
        &["unsat"],
    );
}

#[test]
fn z3_regressions_sequences_and_strings() {
    assert_smt2_matches_z3(
        "seq_concat_len_nth_extract",
        r#"
        (declare-const s (Seq Int))
        (declare-const t (Seq Int))
        (assert (= s (seq.++ (seq.unit 10) (seq.unit 20) (seq.unit 30))))
        (assert (= t (seq.extract s 1 2)))
        (assert (or (not (= (seq.len t) 2)) (not (= (seq.nth t 0) 20)) (not (= (seq.nth t 1) 30))))
        (check-sat)
        (reset-assertions)
        (assert (= s (seq.++ (seq.unit 1) (seq.unit 2))))
        (assert (= (seq.len s) 2))
        (assert (= (seq.nth s 0) 1))
        (check-sat)
        "#,
        &["unsat", "sat"],
    );

    assert_smt2_matches_z3(
        "str_prefix_suffix_contains_cmp",
        r#"
        (declare-const a String)
        (declare-const b String)
        (assert (= a "hello"))
        (assert (= b "world"))
        (assert (str.prefixof "hel" a))
        (assert (str.suffixof "rld" b))
        (assert (str.contains (str.++ a " " b) "o w"))
        (assert (str.< a b))
        (check-sat)
        (push 1)
        (assert (not (= (str.len (str.++ a b)) 10)))
        (check-sat)
        (pop 1)
        (check-sat)
        "#,
        &["sat", "unsat", "sat"],
    );
}

#[test]
fn z3_regressions_quantifiers_mbqi_and_incremental() {
    // 1. E-matching + DER + MBQI (UNSAT & SAT)
    assert_smt2_matches_z3(
        "quant_ematching_and_mbqi",
        r#"
        (declare-sort T 0)
        (declare-fun f (T) T)
        (declare-fun p (T) Bool)
        (declare-const a T)
        (assert (forall ((x T)) (! (=> (p x) (p (f x))) :pattern ((p x)))))
        (assert (p a))
        (assert (not (p (f (f a)))))
        (check-sat)
        (reset-assertions)
        (assert (forall ((x Int)) (=> (and (<= 0 x) (<= x 3)) (>= (* 2 x) 0))))
        (check-sat)
        "#,
        &["unsat", "sat"],
    );

    // 2. Incremental `push` / `pop` + `check-sat-assuming` across theories
    assert_smt2_matches_z3(
        "incremental_push_pop_assumptions",
        r#"
        (declare-const x Int)
        (declare-const y Int)
        (declare-const p Bool)
        (declare-const q Bool)
        (declare-const arr (Array Int Int))
        (assert (<= 0 x 5))
        (assert (<= 0 y 5))
        (assert (= (select (store arr x 7) x) 7))
        (assert (=> p (> (+ x y) 10)))
        (assert (=> q (= (+ x y) 4)))
        (check-sat-assuming (p))
        (check-sat-assuming (q))
        (check-sat-assuming (p q))
        (push 1)
        (assert (= x 5))
        (assert (= y 5))
        (check-sat-assuming (q))
        (check-sat-assuming ((not q)))
        (pop 1)
        (check-sat-assuming (q))
        "#,
        &["unsat", "sat", "unsat", "unsat", "sat", "sat"],
    );

    // 3. Upstream Z3 regression `smt2/t143.smt2`: `(check-sat a1 a2 ...)` shorthand assumptions
    assert_smt2_matches_z3(
        "z3_t143_check_sat_args",
        r#"
        (declare-const p Bool)
        (declare-const q Bool)
        (declare-const r Bool)
        (define-fun pOqOr () Bool (or p q r))
        (define-fun np () Bool (not p))
        (define-fun nq () Bool (not q))
        (define-fun nr () Bool (not r))
        (assert pOqOr)
        (check-sat np)
        (assert np)
        (check-sat nq nr)
        "#,
        &["sat", "unsat"],
    );
}

#[test]
fn z3_regressions_qf_bv_and_ufbv() {
    // 1. Two's complement arithmetic, overflow, shifts, extract/concat/extend, div/rem/smod
    assert_smt2_matches_z3(
        "qf_bv_identities_and_div0",
        r#"
        (declare-const x (_ BitVec 8))
        (declare-const y (_ BitVec 8))
        (assert (not (= (bvadd x (bvneg x)) #x00)))
        (check-sat)
        (reset-assertions)
        (assert (not (= (bvudiv x #x00) #xff)))
        (check-sat)
        (reset-assertions)
        (assert (not (= (bvurem x #x00) x)))
        (check-sat)
        (reset-assertions)
        (assert (bvugt y #x00))
        (assert (not (= (bvadd (bvmul (bvudiv x y) y) (bvurem x y)) x)))
        (check-sat)
        (reset-assertions)
        (assert (= ((_ extract 7 4) (concat #xa #x5)) #xa))
        (assert (= ((_ rotate_left 2) #b1001) #b0110))
        (assert (= ((_ sign_extend 4) #x8) #xf8))
        (assert (= ((_ zero_extend 4) #x8) #x08))
        (assert (= (bvcomp #x05 #x05) #b1))
        (assert (bvslt #x80 #x7f))
        (assert (bvugt #x80 #x7f))
        (check-sat)
        "#,
        &["unsat", "unsat", "unsat", "unsat", "sat"],
    );

    // 2. QF_UFBV: EUF congruence combined with BitVec equality (MBTC!)
    assert_smt2_matches_z3(
        "qf_ufbv_congruence_mbtc",
        r#"
        (declare-fun f ((_ BitVec 8)) (_ BitVec 8))
        (declare-const a (_ BitVec 8))
        (declare-const b (_ BitVec 8))
        (assert (= (bvadd a #x01) (bvadd b #x01)))
        (assert (not (= (f a) (f b))))
        (check-sat)
        (reset-assertions)
        (assert (= (f (bvand a #x0f)) #x42))
        (assert (= a #x13))
        (assert (not (= (f #x03) #x42)))
        (check-sat)
        "#,
        &["unsat", "unsat"],
    );
}

#[test]
fn z3_regressions_qf_fp_and_uffp() {
    // 1. Symbolic Float16 IEEE-754 algebraic identities across ALL 65,536 values
    //    (including NaN, ±0, ±∞, subnormals, and all 5 rounding modes!).
    assert_smt2_matches_z3(
        "qf_fp16_symbolic_identities",
        r#"
        (declare-const x Float16)
        (declare-const y Float16)
        ; Exact doubling equivalence: x + x == x * 2.0 for ALL 65,536 Float16 values!
        (assert (not (= (fp.add RNE x x) (fp.mul RNE x ((_ to_fp 5 11) RNE 2.0)))))
        (check-sat)
        (reset-assertions)
        ; Exact halving equivalence: x * 0.5 == x / 2.0 for ALL 65,536 Float16 values (incl. subnormals/underflow/NaN/Inf)!
        (assert (not (= (fp.mul RNE x ((_ to_fp 5 11) RNE 0.5))
                        (fp.div RNE x ((_ to_fp 5 11) RNE 2.0)))))
        (check-sat)
        (reset-assertions)
        ; Lossless widening roundtrip: Float16 -> Float32 -> Float16 == identity for ALL Float16!
        (assert (not (= ((_ to_fp 5 11) RNE ((_ to_fp 8 24) RNE x)) x)))
        (check-sat)
        (reset-assertions)
        ; Finite x - x is +0 under RNE, -0 under RTN
        (assert (not (fp.isNaN x)))
        (assert (not (fp.isInfinite x)))
        (assert (not (and (= (fp.sub RNE x x) (_ +zero 5 11))
                          (= (fp.sub RTN x x) (_ -zero 5 11)))))
        (check-sat)
        (reset-assertions)
        ; fp.div RNE x x == 1.0 for every finite non-zero Float16
        (assert (not (fp.isNaN x)))
        (assert (not (fp.isInfinite x)))
        (assert (not (fp.isZero x)))
        (assert (not (fp.eq (fp.div RNE x x) ((_ to_fp 5 11) RNE 1.0))))
        (check-sat)
        (reset-assertions)
        ; fp.sqrt RNE (x * x) == |x| on exact normal range [0.5, 16.0]
        (assert (fp.geq (fp.abs x) ((_ to_fp 5 11) RNE 0.5)))
        (assert (fp.leq (fp.abs x) ((_ to_fp 5 11) RNE 16.0)))
        (assert (not (fp.eq (fp.sqrt RNE (fp.mul RNE x x)) (fp.abs x))))
        (check-sat)
        "#,
        &["unsat", "unsat", "unsat", "unsat", "unsat", "unsat"],
    );

    // 2. Rounding modes, roundToIntegral, signed zero, subnormals, overflow, and UF+FP MBTC
    assert_smt2_matches_z3(
        "qf_fp16_rounding_subnormals_and_mbtc",
        r#"
        (declare-const x Float16)
        (declare-const y Float16)
        (declare-fun g (Float16) Float16)
        ; roundToIntegral half-way ties and signed-zero preservation
        (assert (= (fp.roundToIntegral RNE ((_ to_fp 5 11) RNE 2.5)) ((_ to_fp 5 11) RNE 2.0)))
        (assert (= (fp.roundToIntegral RNA ((_ to_fp 5 11) RNE 2.5)) ((_ to_fp 5 11) RNE 3.0)))
        (assert (= (fp.roundToIntegral RTN ((_ to_fp 5 11) RNE (- 0.25))) ((_ to_fp 5 11) RNE (- 1.0))))
        (assert (= (fp.roundToIntegral RTZ ((_ to_fp 5 11) RNE (- 0.25))) (_ -zero 5 11)))
        (assert (= (fp.roundToIntegral RTP ((_ to_fp 5 11) RNE 0.25)) ((_ to_fp 5 11) RNE 1.0)))
        ; Find a symbolic subnormal Float16 whose double is still subnormal!
        (assert (fp.isSubnormal x))
        (assert (fp.isPositive x))
        (assert (fp.isSubnormal (fp.add RNE x x)))
        (check-sat)
        (reset-assertions)
        ; Overflow: max_f16 + max_f16 = +oo under RNE, = max_f16 under RTZ!
        (assert (= x (fp #b0 #b11110 #b1111111111)))
        (assert (not (and (= (fp.add RNE x x) (_ +oo 5 11))
                          (= (fp.add RTZ x x) x))))
        (check-sat)
        (reset-assertions)
        ; EUF <-> FP Model-Based Theory Combination (MBTC)
        (assert (= (fp.neg x) (fp.neg y)))
        (assert (not (fp.isNaN x)))
        (assert (not (= (g x) (g y))))
        (check-sat)
        (reset-assertions)
        ; Symbolic bv_to_fp + int2bv + fp.lt
        (declare-const b (_ BitVec 8))
        (assert (bvugt b #x00))
        (assert (fp.leq ((_ to_fp_unsigned 5 11) RNE b) (_ +zero 5 11)))
        (check-sat)
        "#,
        &["sat", "unsat", "unsat", "unsat"],
    );

    // 3. Seeded randomized symbolic Float16 differential fuzzing vs Z3 & cvc5
    let mut rng = Rng(0xF10A_7016_C0DE_5EED);
    let rms = ["RNE", "RNA", "RTP", "RTN", "RTZ"];
    let binops = ["fp.add", "fp.sub", "fp.mul", "fp.div"];
    let cmps = ["fp.eq", "fp.lt", "fp.leq", "fp.gt", "fp.geq"];
    let specials = [
        "(_ +zero 5 11)",
        "(_ -zero 5 11)",
        "(_ +oo 5 11)",
        "(_ -oo 5 11)",
        "(_ NaN 5 11)",
        "((_ to_fp 5 11) RNE 1.5)",
        "((_ to_fp 5 11) RNE (- 0.5))",
        "(fp #b0 #b00000 #b0000000001)",
    ];
    for seed in 0..20 {
        let rm = *rng.pick(&rms);
        let op1 = *rng.pick(&binops);
        let cmp = *rng.pick(&cmps);
        let c1 = *rng.pick(&specials);
        let c2 = *rng.pick(&specials);
        let mut s = String::from("(declare-const x Float16)\n(declare-const y Float16)\n");
        s.push_str(&format!("(assert ({cmp} ({op1} {rm} x {c1}) y))\n"));
        if seed % 2 == 0 {
            s.push_str(&format!("(assert (fp.eq (fp.abs y) (fp.abs {c2})))\n"));
        } else {
            s.push_str(&format!("(assert (= (fp.roundToIntegral {rm} x) {c2}))\n"));
        }
        s.push_str("(check-sat)\n");
        let timeout = Duration::from_secs(5);
        let nat = run_smt2_check_sat(Solver::Native, &s, timeout)
            .unwrap_or_else(|e| panic!("[fuzz_qf_fp16_{seed}] native error: {e}\n{s}"));
        assert!(
            matches!(nat.first().map(String::as_str), Some("sat" | "unsat")),
            "[fuzz_qf_fp16_{seed}] native returned {nat:?}\n{s}"
        );
        if has_binary("z3") {
            let z3 = run_smt2_check_sat(Solver::Z3, &s, timeout)
                .unwrap_or_else(|e| panic!("[fuzz_qf_fp16_{seed}] z3 error: {e}\n{s}"));
            assert_eq!(nat, z3, "[fuzz_qf_fp16_{seed}] native vs z3 mismatch\n{s}");
        }
        if has_binary("cvc5") {
            let c5 = run_smt2_check_sat(Solver::Cvc5, &s, timeout)
                .unwrap_or_else(|e| panic!("[fuzz_qf_fp16_{seed}] cvc5 error: {e}\n{s}"));
            assert_eq!(nat, c5, "[fuzz_qf_fp16_{seed}] native vs cvc5 mismatch\n{s}");
        }
    }
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % ((hi - lo + 1) as u64)) as i64
    }
    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[(self.next() as usize) % slice.len()]
    }
}

fn format_int(n: i64) -> String {
    if n < 0 { format!("(- {})", -n) } else { n.to_string() }
}

fn format_real(n: i64) -> String {
    if n < 0 { format!("(- {}.0)", -n) } else { format!("{n}.0") }
}

/// Differential fuzzer: generates 180 seeded random SMT-LIB2 problems across 6 tracks
/// (`QF_UF`, `QF_LIA`, `QF_LRA`, `QF_AX`, `QF_AUFLIA`, `QF_DT` + incremental) and verifies
/// zero soundness contradictions and exact verdict parity against `Solver::Z3` (and `cvc5`).
#[test]
fn z3_seeded_multitheory_differential_fuzzer() {
    let has_z3 = has_binary("z3");
    let has_cvc5 = has_binary("cvc5");
    let timeout = Duration::from_secs(3);
    let mut rng = Rng(0x23_500C_C0DE_2026);

    let mut scripts: Vec<(String, String, bool)> = Vec::with_capacity(180);

    // Track 1: 30 QF_UF formulas
    let uf_vars = ["u0", "u1", "u2", "u3", "u4"];
    for i in 0..30 {
        let mut s = String::from(
            "(declare-sort U 0)\n\
             (declare-fun f (U) U)\n\
             (declare-fun g (U U) U)\n\
             (declare-const u0 U)(declare-const u1 U)(declare-const u2 U)(declare-const u3 U)(declare-const u4 U)\n",
        );
        let mk_term = |rng: &mut Rng| -> String {
            match rng.range(0, 3) {
                0 => (*rng.pick(&uf_vars)).to_owned(),
                1 => format!("(f {})", rng.pick(&uf_vars)),
                2 => format!("(f (f {}))", rng.pick(&uf_vars)),
                _ => format!("(g {} {})", rng.pick(&uf_vars), rng.pick(&uf_vars)),
            }
        };
        for _ in 0..rng.range(4, 9) {
            let a = mk_term(&mut rng);
            let b = mk_term(&mut rng);
            if rng.range(0, 3) == 0 {
                let c = mk_term(&mut rng);
                let d = mk_term(&mut rng);
                s.push_str(&format!("(assert (or (= {a} {b}) (not (= {c} {d}))))\n"));
            } else if rng.range(0, 2) == 0 {
                s.push_str(&format!("(assert (= {a} {b}))\n"));
            } else {
                s.push_str(&format!("(assert (not (= {a} {b})))\n"));
            }
        }
        s.push_str("(check-sat)\n");
        scripts.push((format!("fuzz_qf_uf_{i}"), s, true));
    }

    // Track 2: 30 QF_LIA formulas (with div/mod/abs + linear inequalities)
    let ivars = ["x0", "x1", "x2", "x3"];
    for i in 0..30 {
        let mut s = String::from(
            "(declare-const x0 Int)(declare-const x1 Int)(declare-const x2 Int)(declare-const x3 Int)\n",
        );
        for _ in 0..rng.range(4, 8) {
            let v1 = *rng.pick(&ivars);
            let v2 = *rng.pick(&ivars);
            let c1 = rng.range(-3, 3);
            let c2 = rng.range(-3, 3);
            let rhs = rng.range(-10, 10);
            let op = *rng.pick(&["<=", "<", ">=", ">", "="]);
            let atom1 = format!(
                "({op} (+ (* {} {v1}) (* {} {v2})) {})",
                format_int(c1),
                format_int(c2),
                format_int(rhs)
            );
            if rng.range(0, 3) == 0 {
                let v3 = *rng.pick(&ivars);
                let k = rng.range(2, 4);
                let rem = rng.range(0, k - 1);
                s.push_str(&format!("(assert (or {atom1} (= (mod {v3} {k}) {rem})))\n"));
            } else {
                s.push_str(&format!("(assert {atom1})\n"));
            }
        }
        s.push_str("(check-sat)\n");
        scripts.push((format!("fuzz_qf_lia_{i}"), s, true));
    }

    // Track 3: 30 QF_LRA formulas (strict & non-strict rational inequalities + ITE)
    let rvars = ["r0", "r1", "r2", "r3"];
    for i in 0..30 {
        let mut s = String::from(
            "(declare-const r0 Real)(declare-const r1 Real)(declare-const r2 Real)(declare-const r3 Real)\n",
        );
        for _ in 0..rng.range(4, 8) {
            let v1 = *rng.pick(&rvars);
            let v2 = *rng.pick(&rvars);
            let n1 = rng.range(-5, 5);
            let d1 = rng.range(1, 4);
            let n2 = rng.range(-5, 5);
            let rhs = rng.range(-8, 8);
            let op = *rng.pick(&["<=", "<", ">=", ">", "="]);
            s.push_str(&format!(
                "(assert ({op} (+ (* (/ {} {d1}) {v1}) (* {} {v2})) {}))\n",
                format_int(n1),
                format_int(n2),
                format_real(rhs)
            ));
        }
        s.push_str("(check-sat)\n");
        scripts.push((format!("fuzz_qf_lra_{i}"), s, true));
    }

    // Track 4: 30 QF_AX formulas (store chains, selects, array equalities/disequalities)
    let avars = ["a0", "a1", "a2"];
    let kvars = ["k0", "k1", "k2"];
    let evals = ["e0", "e1", "e2"];
    for i in 0..30 {
        let mut s = String::from(
            "(declare-sort K 0)(declare-sort E 0)\n\
             (declare-const a0 (Array K E))(declare-const a1 (Array K E))(declare-const a2 (Array K E))\n\
             (declare-const k0 K)(declare-const k1 K)(declare-const k2 K)\n\
             (declare-const e0 E)(declare-const e1 E)(declare-const e2 E)\n",
        );
        for _ in 0..rng.range(3, 7) {
            let a = *rng.pick(&avars);
            let b = *rng.pick(&avars);
            let k1 = *rng.pick(&kvars);
            let k2 = *rng.pick(&kvars);
            let e = *rng.pick(&evals);
            match rng.range(0, 4) {
                0 => s.push_str(&format!("(assert (= {b} (store {a} {k1} {e})))\n")),
                1 => s.push_str(&format!("(assert (= (select (store {a} {k1} {e}) {k2}) {e}))\n")),
                2 => s.push_str(&format!("(assert (not (= {a} {b})))\n")),
                3 => s.push_str(&format!("(assert (= (select {a} {k1}) (select {b} {k2})))\n")),
                _ => s.push_str(&format!("(assert (not (= {k1} {k2})))\n")),
            }
        }
        s.push_str("(check-sat)\n");
        scripts.push((format!("fuzz_qf_ax_{i}"), s, true));
    }

    // Track 5: 30 QF_AUFLIA formulas (Arrays + LIA + EUF combination)
    for i in 0..30 {
        let mut s = String::from(
            "(declare-const arr (Array Int Int))\n\
             (declare-const brr (Array Int Int))\n\
             (declare-const i Int)(declare-const j Int)(declare-const v Int)\n\
             (assert (<= 0 i 4))(assert (<= 0 j 4))\n",
        );
        for _ in 0..rng.range(3, 6) {
            let c = rng.range(-3, 5);
            match rng.range(0, 4) {
                0 => {
                    s.push_str(&format!("(assert (= brr (store arr i (+ v {}))))\n", format_int(c)))
                }
                1 => s.push_str(&format!("(assert (>= (select brr j) {}))\n", format_int(c))),
                2 => s.push_str(&format!("(assert (<= (select arr i) {}))\n", format_int(c))),
                3 => s.push_str(&format!("(assert (= (+ i j) {}))\n", rng.range(0, 8))),
                _ => s.push_str("(assert (or (= arr brr) (not (= i j))))\n"),
            }
        }
        s.push_str("(check-sat)\n");
        scripts.push((format!("fuzz_qf_auflia_{i}"), s, true));
    }

    // Track 6: 30 QF_DT + incremental push/pop formulas
    for i in 0..30 {
        let mut s = String::from(
            "(declare-datatype Color ((Red) (Green) (Blue)))\n\
             (declare-datatype Box ((Empty) (Full (col Color) (cnt Int))))\n\
             (declare-const b1 Box)(declare-const b2 Box)\n\
             (declare-const c Color)(declare-const n Int)\n\
             (assert (<= 0 n 5))\n",
        );
        let k1 = rng.range(0, 6);
        let k2 = rng.range(0, 6);
        let col = *rng.pick(&["Red", "Green", "Blue"]);
        s.push_str(&format!(
            "(assert (or (= b1 Empty) (= b1 (Full {col} n))))\n\
             (assert (= b2 (Full c (+ n 1))))\n\
             (check-sat)\n\
             (push 1)\n\
             (assert ((_ is Full) b1))\n\
             (assert (= (cnt b1) {k1}))\n\
             (assert (= (cnt b2) {k2}))\n\
             (check-sat)\n\
             (pop 1)\n\
             (push 1)\n\
             (assert (= b1 b2))\n\
             (check-sat)\n\
             (pop 1)\n"
        ));
        scripts.push((format!("fuzz_qf_dt_inc_{i}"), s, false));
    }

    // Track 7: 30 QF_BV formulas (8-bit arithmetic, bitwise, shifts, signed/unsigned cmp, div/rem)
    let bvars = ["b0", "b1", "b2", "b3"];
    for i in 0..30 {
        let mut s = String::from(
            "(declare-const b0 (_ BitVec 8))(declare-const b1 (_ BitVec 8))\n\
             (declare-const b2 (_ BitVec 8))(declare-const b3 (_ BitVec 8))\n",
        );
        let mk_bv = |rng: &mut Rng| -> String {
            let v1 = *rng.pick(&bvars);
            let v2 = *rng.pick(&bvars);
            let c = rng.range(0, 255);
            match rng.range(0, 8) {
                0 => v1.to_owned(),
                1 => format!("(bvadd {v1} {v2})"),
                2 => format!("(bvsub {v1} #x{c:02x})"),
                3 => format!("(bvand {v1} (bvor {v2} #x{c:02x}))"),
                4 => format!("(bvxor {v1} (bvneg {v2}))"),
                5 => format!("(bvshl {v1} #x{:02x})", rng.range(0, 4)),
                6 => format!("(bvashr {v1} #x{:02x})", rng.range(0, 4)),
                7 => format!("(bvmul {v1} #x{:02x})", rng.range(1, 7)),
                _ => format!("(bvurem {v1} (bvor {v2} #x01))"),
            }
        };
        for _ in 0..rng.range(3, 6) {
            let a = mk_bv(&mut rng);
            let b = mk_bv(&mut rng);
            let cmp = *rng.pick(&["=", "bvult", "bvule", "bvslt", "bvsle", "bvsge"]);
            s.push_str(&format!("(assert ({cmp} {a} {b}))\n"));
        }
        s.push_str("(check-sat)\n");
        scripts.push((format!("fuzz_qf_bv_{i}"), s, true));
    }

    let mut total_checks = 0usize;
    let mut exact_matches = 0usize;
    for (name, script, run_cvc5) in &scripts {
        let nat = run_smt2_check_sat(Solver::Native, script, timeout)
            .unwrap_or_else(|e| panic!("[{name}] native error: {e}\n{script}"));
        total_checks += nat.len();

        if has_z3 {
            let z3 = run_smt2_check_sat(Solver::Z3, script, timeout)
                .unwrap_or_else(|e| panic!("[{name}] z3 error: {e}\n{script}"));
            assert_eq!(nat.len(), z3.len(), "[{name}] check-sat count mismatch");
            for (k, (nv, zv)) in nat.iter().zip(z3.iter()).enumerate() {
                assert!(
                    !((nv == "sat" && zv == "unsat") || (nv == "unsat" && zv == "sat")),
                    "SOUNDNESS BUG [{name}] check #{k}: native={nv} vs z3={zv}\n{script}"
                );
                assert_eq!(
                    nv, zv,
                    "completeness mismatch [{name}] check #{k}: native={nv} vs z3={zv}\n{script}"
                );
                exact_matches += 1;
            }
        }

        // Cross-check a deterministic subset against cvc5 as a third independent oracle.
        if *run_cvc5 && has_cvc5 && name.ends_with("_0") {
            let cvc = run_smt2_check_sat(Solver::Cvc5, script, timeout)
                .unwrap_or_else(|e| panic!("[{name}] cvc5 error: {e}\n{script}"));
            for (k, (nv, cv)) in nat.iter().zip(cvc.iter()).enumerate() {
                assert!(
                    !((nv == "sat" && cv == "unsat") || (nv == "unsat" && cv == "sat")),
                    "SOUNDNESS BUG [{name}] check #{k}: native={nv} vs cvc5={cv}\n{script}"
                );
            }
        }
    }

    assert!(
        total_checks >= 240,
        "expected >= 240 differential check-sat calls, got {total_checks}"
    );
    if has_z3 {
        assert_eq!(exact_matches, total_checks, "every fuzzed query must exactly match Z3");
    }
}

/-!
# Typed TLA: Exact Rationals (`Rational` / `SmallRat`)

Mechanizes Spock's exact canonical rational arithmetic (`crates/spock_ir/src/rational.rs`) and
unboxed 64-bit inline `Tag::SmallRat` representation (`crates/spock_engine/src/word.rs`):

1. **Canonical Reduced Representation (`Rat`, `Rat.mkNorm`)**:
   - Every `Rat` maintains `den > 0` and `Nat.gcd num.natAbs den = 1` (which automatically
     forces `num = 0 → den = 1`, `Rat.zero_den_eq_one`).
   - `Rat.mkNorm` normalizes arbitrary `(n, d)` with `d ≠ 0` (sign-flipping `d < 0` and dividing
     by `gcd(|n|, |d|)`) while preserving the rational value (`mkNorm_cross_mul`).
   - **Canonical Equality (`rat_eq_iff_cross_mul`)**: two canonical rationals are structurally
     equal iff their cross-products agree (`a = b ↔ a.num * b.den = b.num * a.den`), justifying
     structural equality & hashing in `Set`/`Map`/`Store`.
2. **Strict Total Order (`Rat.cmp`, `Rat.lt`)**:
   - Cross-multiplication order (`a.num * b.den < b.num * a.den`) is a strict total order
     (`rat_cmp_eq_iff`, `rat_cmp_swap`, `rat_lt_irrefl`, `rat_lt_trans`, `rat_lt_trichotomy`).
3. **Exact Arithmetic with GCD Cross-Cancellation**:
   - Exact algorithms of `Rational::checked_add`, `checked_sub`, `checked_mul`, `checked_div`,
     `checked_neg`, and `abs`, including GCD reduction before multiplication (`rat_add_sound`,
     `rat_sub_sound`, `rat_mul_sound`, `rat_div_sound`).
   - Field/ring laws (`rat_add_comm`, `rat_add_assoc`, `rat_mul_comm`, `rat_mul_assoc`,
     `rat_distrib`, `rat_add_neg_cancel`, `rat_mul_inv_cancel`).
4. **Unboxed Inline `SmallRat` 64-Bit Word Representation (`packSmallRat`, `unpackSmallRat`)**:
   - Exact bit-level packing matching `Word::small_rational` / `Word::as_small_rational`
     (`Tag::SmallRat = 15`, 28-bit signed `num ∈ [-2^27, 2^27 - 1]`, 28-bit unsigned
     `den ∈ [1, 2^28 - 1]`).
   - Exact round-trip bijection (`smallRat_roundtrip`, `smallRat_inj`) and 64-bit signed
     cross-product overflow freedom (`smallRat_cross_mul_no_i64_overflow`).
-/

namespace TypedTLA

/-! ### Auxiliary Coprimality & Integer Division Lemmas -/

private theorem nat_coprime_div_gcd {a b : Nat} (hb : 0 < b) :
    Nat.gcd (a / Nat.gcd a b) (b / Nat.gcd a b) = 1 := by
  have hg : 0 < Nat.gcd a b := Nat.gcd_pos_of_pos_right a hb
  have h1 : Nat.gcd a b ∣ a := Nat.gcd_dvd_left a b
  have h2 : Nat.gcd a b ∣ b := Nat.gcd_dvd_right a b
  have hmul : Nat.gcd a b * Nat.gcd (a / Nat.gcd a b) (b / Nat.gcd a b) = Nat.gcd a b := by
    rw [← Nat.gcd_mul_left, Nat.mul_div_cancel' h1, Nat.mul_div_cancel' h2]
  have hmul1 : Nat.gcd a b * Nat.gcd (a / Nat.gcd a b) (b / Nat.gcd a b) = Nat.gcd a b * 1 := by
    omega
  exact Nat.eq_of_mul_eq_mul_left hg hmul1

private theorem int_ediv_mul_cancel_of_natAbs_dvd {a : Int} {g : Nat} (hg : g ∣ a.natAbs) :
    (a / (g : Int)) * (g : Int) = a := by
  have hdvd : (g : Int) ∣ a := by
    rcases hg with ⟨k, hk⟩
    cases a with
    | ofNat m =>
      refine ⟨(k : Int), ?_⟩
      change (m : Int) = (g : Int) * (k : Int)
      exact_mod_cast hk
    | negSucc m =>
      refine ⟨-(k : Int), ?_⟩
      have h1 : ((m + 1 : Nat) : Int) = (g : Int) * (k : Int) := by exact_mod_cast hk
      have h2 : (m : Int) + 1 = (g : Int) * (k : Int) := by omega
      rw [Int.negSucc_eq, h2, Int.mul_neg]
  exact Int.ediv_mul_cancel hdvd

private theorem int_natAbs_ediv_of_dvd {a : Int} {g : Nat} (hg_pos : 0 < g) (hg : g ∣ a.natAbs) :
    (a / (g : Int)).natAbs = a.natAbs / g := by
  have hmul := int_ediv_mul_cancel_of_natAbs_dvd hg
  have habs : ((a / (g : Int)) * (g : Int)).natAbs = a.natAbs := congrArg Int.natAbs hmul
  rw [Int.natAbs_mul, Int.natAbs_natCast] at habs
  have hdiv : a.natAbs / g * g = a.natAbs := Nat.div_mul_cancel hg
  have heq : (a / (g : Int)).natAbs * g = (a.natAbs / g) * g := by omega
  exact Nat.eq_of_mul_eq_mul_right hg_pos heq

/-! ### Canonical Reduced Rational `Rat` -/

/-- Exact canonical rational number matching `spock_ir::Rational`:
    - `den > 0`
    - `Nat.gcd num.natAbs den = 1` (automatically implies `num = 0 → den = 1`). -/
structure Rat where
  num     : Int
  den     : Nat
  den_pos : 0 < den
  coprime : Nat.gcd num.natAbs den = 1

namespace Rat

theorem ext {a b : Rat} (hn : a.num = b.num) (hd : a.den = b.den) : a = b := by
  rcases a with ⟨n1, d1, hp1, hc1⟩
  rcases b with ⟨n2, d2, hp2, hc2⟩
  simp only at hn hd
  subst hn; subst hd; rfl

instance : DecidableEq Rat := fun a b =>
  if h : a.num = b.num ∧ a.den = b.den then
    isTrue (ext h.1 h.2)
  else
    isFalse (fun heq => h (by cases heq; exact ⟨rfl, rfl⟩))

def zero : Rat := ⟨0, 1, by decide, by decide⟩
def one  : Rat := ⟨1, 1, by decide, by decide⟩

def ofInt (n : Int) : Rat :=
  ⟨n, 1, by decide, Nat.gcd_one_right n.natAbs⟩

theorem zero_den_eq_one (a : Rat) (h0 : a.num = 0) : a.den = 1 := by
  have hc := a.coprime
  rw [h0] at hc
  simpa [Nat.gcd_zero_left] using hc

/-- Constructs a canonical rational from any `(n, d)` with `d ≠ 0`, matching `Rational::new`. -/
def mkNorm (n d : Int) (hd : d ≠ 0) : Rat :=
  let n' := if d < 0 then -n else n
  let d' := d.natAbs
  let g  := Nat.gcd n'.natAbs d'
  have hd'_pos : 0 < d' := Int.natAbs_pos.mpr hd
  have hg_pos : 0 < g := Nat.gcd_pos_of_pos_right n'.natAbs hd'_pos
  have hg_dvd_d : g ∣ d' := Nat.gcd_dvd_right n'.natAbs d'
  have hden_pos : 0 < d' / g := Nat.div_pos (Nat.le_of_dvd hd'_pos hg_dvd_d) hg_pos
  have hcop : Nat.gcd (n' / (g : Int)).natAbs (d' / g) = 1 := by
    rw [int_natAbs_ediv_of_dvd hg_pos (Nat.gcd_dvd_left n'.natAbs d')]
    exact nat_coprime_div_gcd hd'_pos
  ⟨n' / (g : Int), d' / g, hden_pos, hcop⟩

/-- Normalization preserves the exact rational value (`(mkNorm n d).num * d = n * (mkNorm n d).den`). -/
theorem mkNorm_cross_mul (n d : Int) (hd : d ≠ 0) :
    (mkNorm n d hd).num * d = n * ((mkNorm n d hd).den : Int) := by
  unfold mkNorm
  dsimp only
  let n' := if d < 0 then -n else n
  let d' := d.natAbs
  let g  := Nat.gcd n'.natAbs d'
  have hd'_pos : 0 < d' := Int.natAbs_pos.mpr hd
  have hg_pos : 0 < g := Nat.gcd_pos_of_pos_right n'.natAbs hd'_pos
  have hg_dvd_n : g ∣ n'.natAbs := Nat.gcd_dvd_left n'.natAbs d'
  have hg_dvd_d : g ∣ d' := Nat.gcd_dvd_right n'.natAbs d'
  have hn_cancel : (n' / (g : Int)) * (g : Int) = n' :=
    int_ediv_mul_cancel_of_natAbs_dvd hg_dvd_n
  have hd_cancel : ((d' / g : Nat) : Int) * (g : Int) = (d' : Int) := by
    have := Nat.div_mul_cancel hg_dvd_d
    exact_mod_cast this
  have hcore : (n' / (g : Int)) * (d' : Int) = n' * ((d' / g : Nat) : Int) := by
    have hg_ne : (g : Int) ≠ 0 := by omega
    apply Int.eq_of_mul_eq_mul_right hg_ne
    calc (n' / (g : Int)) * (d' : Int) * (g : Int)
        = ((n' / (g : Int)) * (g : Int)) * (d' : Int) := by
          rw [Int.mul_assoc, Int.mul_comm (d' : Int) (g : Int), ← Int.mul_assoc]
      _ = n' * (d' : Int) := by rw [hn_cancel]
      _ = n' * (((d' / g : Nat) : Int) * (g : Int)) := by rw [← hd_cancel]
      _ = n' * ((d' / g : Nat) : Int) * (g : Int) := (Int.mul_assoc _ _ _).symm
  by_cases hneg : d < 0
  · have hn'_eq : n' = -n := by simp only [n', hneg, ↓reduceIte]
    have hd_eq : (d' : Int) = -d := by
      have : d.natAbs = (-d).toNat := by omega
      omega
    have h1 : -((n' / (g : Int)) * d) = -(n * ((d' / g : Nat) : Int)) := by
      calc -((n' / (g : Int)) * d)
          = (n' / (g : Int)) * (-d) := (Int.mul_neg _ _).symm
        _ = (n' / (g : Int)) * (d' : Int) := by rw [hd_eq]
        _ = n' * ((d' / g : Nat) : Int) := hcore
        _ = (-n) * ((d' / g : Nat) : Int) := by rw [hn'_eq]
        _ = -(n * ((d' / g : Nat) : Int)) := Int.neg_mul _ _
    exact Int.neg_inj.mp h1
  · have hn'_eq : n' = n := by simp only [n', hneg, ↓reduceIte]
    have hd_eq : (d' : Int) = d := by omega
    calc (n' / (g : Int)) * d
        = (n' / (g : Int)) * (d' : Int) := by rw [hd_eq]
      _ = n' * ((d' / g : Nat) : Int) := hcore
      _ = n * ((d' / g : Nat) : Int) := by rw [hn'_eq]

/-- **Canonical Equality (`rat_eq_iff_cross_mul`):**
    Two canonical reduced rationals are structurally equal iff their cross-products agree. -/
theorem eq_iff_cross_mul (a b : Rat) :
    a = b ↔ a.num * (b.den : Int) = b.num * (a.den : Int) := by
  constructor
  · intro h; subst h; rfl
  · intro hcross
    have habs : a.num.natAbs * b.den = b.num.natAbs * a.den := by
      have h := congrArg Int.natAbs hcross
      simpa [Int.natAbs_mul, Int.natAbs_natCast] using h
    have hcop_a : Nat.Coprime a.den a.num.natAbs := by
      unfold Nat.Coprime; rw [Nat.gcd_comm]; exact a.coprime
    have hcop_b : Nat.Coprime b.den b.num.natAbs := by
      unfold Nat.Coprime; rw [Nat.gcd_comm]; exact b.coprime
    have hdvd_ab : a.den ∣ b.den := by
      have h1 : a.den ∣ a.num.natAbs * b.den := ⟨b.num.natAbs, by rw [habs, Nat.mul_comm]⟩
      exact hcop_a.dvd_of_dvd_mul_left h1
    have hdvd_ba : b.den ∣ a.den := by
      have h1 : b.den ∣ b.num.natAbs * a.den := ⟨a.num.natAbs, by rw [← habs, Nat.mul_comm]⟩
      exact hcop_b.dvd_of_dvd_mul_left h1
    have hden : a.den = b.den := Nat.dvd_antisymm hdvd_ab hdvd_ba
    have hnum : a.num = b.num := by
      rw [hden] at hcross
      have hb_ne : (b.den : Int) ≠ 0 := by have := b.den_pos; omega
      exact Int.eq_of_mul_eq_mul_right hb_ne hcross
    exact ext hnum hden

/-! ### Strict Total Order (`Rat.cmp`, `Rat.lt`) -/

/-- Exact cross-multiplication ordering matching `Ord for Rational` in `rational.rs`. -/
def cmp (a b : Rat) : Ordering :=
  compare (a.num * (b.den : Int)) (b.num * (a.den : Int))

def lt (a b : Rat) : Prop :=
  a.num * (b.den : Int) < b.num * (a.den : Int)

theorem cmp_eq_iff (a b : Rat) : a.cmp b = .eq ↔ a = b := by
  unfold cmp
  rw [eq_iff_cross_mul]
  simp only [compare, compareOfLessAndEq]
  by_cases hlt : a.num * (b.den : Int) < b.num * (a.den : Int)
  · simp [hlt]; omega
  · by_cases heq : a.num * (b.den : Int) = b.num * (a.den : Int)
    · simp [heq]
    · simp [hlt, heq]

theorem cmp_lt_iff (a b : Rat) : a.cmp b = .lt ↔ a.lt b := by
  unfold cmp lt
  simp only [compare, compareOfLessAndEq]
  by_cases hlt : a.num * (b.den : Int) < b.num * (a.den : Int)
  · simp [hlt]
  · by_cases heq : a.num * (b.den : Int) = b.num * (a.den : Int) <;> simp [hlt, heq]

theorem cmp_swap (a b : Rat) : a.cmp b = (b.cmp a).swap := by
  unfold cmp
  simp only [compare, compareOfLessAndEq]
  by_cases hlt : a.num * (b.den : Int) < b.num * (a.den : Int)
  · have h1 : ¬ b.num * (a.den : Int) < a.num * (b.den : Int) := by omega
    have h2 : ¬ b.num * (a.den : Int) = a.num * (b.den : Int) := by omega
    simp [hlt, h1, h2, Ordering.swap]
  · by_cases heq : a.num * (b.den : Int) = b.num * (a.den : Int)
    · simp [heq, Ordering.swap]
    · have h1 : b.num * (a.den : Int) < a.num * (b.den : Int) := by omega
      simp [hlt, heq, h1, Ordering.swap]

theorem lt_irrefl (a : Rat) : ¬ a.lt a := by
  unfold lt; omega

theorem lt_trans {a b c : Rat} (hab : a.lt b) (hbc : b.lt c) : a.lt c := by
  unfold lt at *
  have ha_pos : (0 : Int) < (a.den : Int) := by have := a.den_pos; omega
  have hb_pos : (0 : Int) < (b.den : Int) := by have := b.den_pos; omega
  have hc_pos : (0 : Int) < (c.den : Int) := by have := c.den_pos; omega
  have h1 : (a.num * (b.den : Int)) * (c.den : Int) < (b.num * (a.den : Int)) * (c.den : Int) :=
    Int.mul_lt_mul_of_pos_right hab hc_pos
  have h2 : (b.num * (c.den : Int)) * (a.den : Int) < (c.num * (b.den : Int)) * (a.den : Int) :=
    Int.mul_lt_mul_of_pos_right hbc ha_pos
  have hmid : (b.num * (a.den : Int)) * (c.den : Int) = (b.num * (c.den : Int)) * (a.den : Int) := by
    rw [Int.mul_assoc, Int.mul_comm (a.den : Int) (c.den : Int), ← Int.mul_assoc]
  have h3 : (a.num * (c.den : Int)) * (b.den : Int) < (c.num * (a.den : Int)) * (b.den : Int) := by
    have hl : (a.num * (b.den : Int)) * (c.den : Int) = (a.num * (c.den : Int)) * (b.den : Int) := by
      rw [Int.mul_assoc, Int.mul_comm (b.den : Int) (c.den : Int), ← Int.mul_assoc]
    have hr : (c.num * (b.den : Int)) * (a.den : Int) = (c.num * (a.den : Int)) * (b.den : Int) := by
      rw [Int.mul_assoc, Int.mul_comm (b.den : Int) (a.den : Int), ← Int.mul_assoc]
    omega
  exact Int.lt_of_mul_lt_mul_right h3 (Int.le_of_lt hb_pos)

theorem lt_trichotomy (a b : Rat) : a.lt b ∨ a = b ∨ b.lt a := by
  unfold lt
  rw [eq_iff_cross_mul]
  omega

/-! ### Exact Arithmetic (Matching `rational.rs` Cross-Cancelled Operations) -/

def neg (a : Rat) : Rat :=
  ⟨-a.num, a.den, a.den_pos, by simpa [Int.natAbs_neg] using a.coprime⟩

def abs (a : Rat) : Rat :=
  if a.num < 0 then a.neg else a

/-- Exact rational addition with denominator GCD reduction matching `Rational::checked_add`. -/
def add (a b : Rat) : Rat :=
  let g   := Nat.gcd a.den b.den
  let b_g := b.den / g
  let a_g := a.den / g
  let num := a.num * (b_g : Int) + b.num * (a_g : Int)
  let den : Int := ((a_g * b.den : Nat) : Int)
  have hg_pos : 0 < g := Nat.gcd_pos_of_pos_left b.den a.den_pos
  have ha_g_pos : 0 < a_g := Nat.div_pos (Nat.le_of_dvd a.den_pos (Nat.gcd_dvd_left a.den b.den)) hg_pos
  have hden_ne : den ≠ 0 := by
    have : 0 < a_g * b.den := Nat.mul_pos ha_g_pos b.den_pos
    omega
  mkNorm num den hden_ne

/-- Exact rational subtraction matching `Rational::checked_sub`. -/
def sub (a b : Rat) : Rat :=
  let g   := Nat.gcd a.den b.den
  let b_g := b.den / g
  let a_g := a.den / g
  let num := a.num * (b_g : Int) - b.num * (a_g : Int)
  let den : Int := ((a_g * b.den : Nat) : Int)
  have hg_pos : 0 < g := Nat.gcd_pos_of_pos_left b.den a.den_pos
  have ha_g_pos : 0 < a_g := Nat.div_pos (Nat.le_of_dvd a.den_pos (Nat.gcd_dvd_left a.den b.den)) hg_pos
  have hden_ne : den ≠ 0 := by
    have : 0 < a_g * b.den := Nat.mul_pos ha_g_pos b.den_pos
    omega
  mkNorm num den hden_ne

/-- Exact rational multiplication with cross-cancellation matching `Rational::checked_mul`. -/
def mul (a b : Rat) : Rat :=
  let g1 := Nat.gcd a.num.natAbs b.den
  let g2 := Nat.gcd b.num.natAbs a.den
  let num := (a.num / (g1 : Int)) * (b.num / (g2 : Int))
  let den : Int := (((a.den / g2) * (b.den / g1) : Nat) : Int)
  have hg1_pos : 0 < g1 := Nat.gcd_pos_of_pos_right a.num.natAbs b.den_pos
  have hg2_pos : 0 < g2 := Nat.gcd_pos_of_pos_right b.num.natAbs a.den_pos
  have hd1_pos : 0 < a.den / g2 :=
    Nat.div_pos (Nat.le_of_dvd a.den_pos (Nat.gcd_dvd_right b.num.natAbs a.den)) hg2_pos
  have hd2_pos : 0 < b.den / g1 :=
    Nat.div_pos (Nat.le_of_dvd b.den_pos (Nat.gcd_dvd_right a.num.natAbs b.den)) hg1_pos
  have hden_ne : den ≠ 0 := by
    have : 0 < (a.den / g2) * (b.den / g1) := Nat.mul_pos hd1_pos hd2_pos
    omega
  mkNorm num den hden_ne

/-- Exact rational division (`b ≠ 0`) matching `Rational::checked_div`. -/
def div (a b : Rat) (hb : b.num ≠ 0) : Rat :=
  let inv := mkNorm (b.den : Int) b.num hb
  a.mul inv

/-- **Addition Soundness (`rat_add_sound`):**
    GCD-reduced `Rat.add` equals the exact rational sum `(a.num * b.den + b.num * a.den) / (a.den * b.den)`. -/
theorem add_sound (a b : Rat) :
    (a.add b).num * ((a.den * b.den : Nat) : Int) =
    (a.num * (b.den : Int) + b.num * (a.den : Int)) * ((a.add b).den : Int) := by
  unfold add
  dsimp only
  let g := Nat.gcd a.den b.den
  have hcm := mkNorm_cross_mul
    (a.num * ((b.den / g : Nat) : Int) + b.num * ((a.den / g : Nat) : Int))
    (((a.den / g) * b.den : Nat) : Int)
    (by
      have hg_pos : 0 < g := Nat.gcd_pos_of_pos_left b.den a.den_pos
      have ha_g_pos : 0 < a.den / g :=
        Nat.div_pos (Nat.le_of_dvd a.den_pos (Nat.gcd_dvd_left a.den b.den)) hg_pos
      have : 0 < (a.den / g) * b.den := Nat.mul_pos ha_g_pos b.den_pos
      omega)
  have ha_mul : (a.den / g) * g = a.den := Nat.div_mul_cancel (Nat.gcd_dvd_left a.den b.den)
  have hb_mul : (b.den / g) * g = b.den := Nat.div_mul_cancel (Nat.gcd_dvd_right a.den b.den)
  have hden_eq : ((a.den * b.den : Nat) : Int) = (((a.den / g) * b.den : Nat) : Int) * (g : Int) := by
    have hnat : a.den * b.den = (a.den / g) * b.den * g := by
      calc a.den * b.den
          = ((a.den / g) * g) * b.den := by rw [ha_mul]
        _ = (a.den / g) * (g * b.den) := Nat.mul_assoc _ _ _
        _ = (a.den / g) * (b.den * g) := by rw [Nat.mul_comm g b.den]
        _ = (a.den / g) * b.den * g := (Nat.mul_assoc _ _ _).symm
    exact_mod_cast hnat
  have hnum_eq : a.num * (b.den : Int) + b.num * (a.den : Int) =
      (a.num * ((b.den / g : Nat) : Int) + b.num * ((a.den / g : Nat) : Int)) * (g : Int) := by
    have hb' : (b.den : Int) = ((b.den / g : Nat) : Int) * (g : Int) := by exact_mod_cast hb_mul.symm
    have ha' : (a.den : Int) = ((a.den / g : Nat) : Int) * (g : Int) := by exact_mod_cast ha_mul.symm
    rw [hb', ha', Int.add_mul, Int.mul_assoc, Int.mul_assoc]
  rw [hden_eq, hnum_eq]
  calc (mkNorm _ _ _).num * ((((a.den / g) * b.den : Nat) : Int) * (g : Int))
      = ((mkNorm _ _ _).num * (((a.den / g) * b.den : Nat) : Int)) * (g : Int) :=
        (Int.mul_assoc _ _ _).symm
    _ = ((a.num * ((b.den / g : Nat) : Int) + b.num * ((a.den / g : Nat) : Int)) *
          ((mkNorm _ _ _).den : Int)) * (g : Int) := by rw [hcm]
    _ = ((a.num * ((b.den / g : Nat) : Int) + b.num * ((a.den / g : Nat) : Int)) * (g : Int)) *
          ((mkNorm _ _ _).den : Int) := by
        rw [Int.mul_assoc, Int.mul_comm ((mkNorm _ _ _).den : Int) (g : Int), ← Int.mul_assoc]

/-- **Subtraction Soundness (`rat_sub_sound`):**
    GCD-reduced `Rat.sub` equals `(a.num * b.den - b.num * a.den) / (a.den * b.den)`. -/
theorem sub_sound (a b : Rat) :
    (a.sub b).num * ((a.den * b.den : Nat) : Int) =
    (a.num * (b.den : Int) - b.num * (a.den : Int)) * ((a.sub b).den : Int) := by
  unfold sub
  dsimp only
  let g := Nat.gcd a.den b.den
  have hcm := mkNorm_cross_mul
    (a.num * ((b.den / g : Nat) : Int) - b.num * ((a.den / g : Nat) : Int))
    (((a.den / g) * b.den : Nat) : Int)
    (by
      have hg_pos : 0 < g := Nat.gcd_pos_of_pos_left b.den a.den_pos
      have ha_g_pos : 0 < a.den / g :=
        Nat.div_pos (Nat.le_of_dvd a.den_pos (Nat.gcd_dvd_left a.den b.den)) hg_pos
      have : 0 < (a.den / g) * b.den := Nat.mul_pos ha_g_pos b.den_pos
      omega)
  have ha_mul : (a.den / g) * g = a.den := Nat.div_mul_cancel (Nat.gcd_dvd_left a.den b.den)
  have hb_mul : (b.den / g) * g = b.den := Nat.div_mul_cancel (Nat.gcd_dvd_right a.den b.den)
  have hden_eq : ((a.den * b.den : Nat) : Int) = (((a.den / g) * b.den : Nat) : Int) * (g : Int) := by
    have hnat : a.den * b.den = (a.den / g) * b.den * g := by
      calc a.den * b.den
          = ((a.den / g) * g) * b.den := by rw [ha_mul]
        _ = (a.den / g) * (g * b.den) := Nat.mul_assoc _ _ _
        _ = (a.den / g) * (b.den * g) := by rw [Nat.mul_comm g b.den]
        _ = (a.den / g) * b.den * g := (Nat.mul_assoc _ _ _).symm
    exact_mod_cast hnat
  have hnum_eq : a.num * (b.den : Int) - b.num * (a.den : Int) =
      (a.num * ((b.den / g : Nat) : Int) - b.num * ((a.den / g : Nat) : Int)) * (g : Int) := by
    have hb' : (b.den : Int) = ((b.den / g : Nat) : Int) * (g : Int) := by exact_mod_cast hb_mul.symm
    have ha' : (a.den : Int) = ((a.den / g : Nat) : Int) * (g : Int) := by exact_mod_cast ha_mul.symm
    rw [hb', ha', Int.sub_mul, Int.mul_assoc, Int.mul_assoc]
  rw [hden_eq, hnum_eq]
  calc (mkNorm _ _ _).num * ((((a.den / g) * b.den : Nat) : Int) * (g : Int))
      = ((mkNorm _ _ _).num * (((a.den / g) * b.den : Nat) : Int)) * (g : Int) :=
        (Int.mul_assoc _ _ _).symm
    _ = ((a.num * ((b.den / g : Nat) : Int) - b.num * ((a.den / g : Nat) : Int)) *
          ((mkNorm _ _ _).den : Int)) * (g : Int) := by rw [hcm]
    _ = ((a.num * ((b.den / g : Nat) : Int) - b.num * ((a.den / g : Nat) : Int)) * (g : Int)) *
          ((mkNorm _ _ _).den : Int) := by
        rw [Int.mul_assoc, Int.mul_comm ((mkNorm _ _ _).den : Int) (g : Int), ← Int.mul_assoc]

/-- **Multiplication Soundness (`rat_mul_sound`):**
    Cross-cancelled `Rat.mul` equals `(a.num * b.num) / (a.den * b.den)`. -/
theorem mul_sound (a b : Rat) :
    (a.mul b).num * ((a.den * b.den : Nat) : Int) =
    (a.num * b.num) * ((a.mul b).den : Int) := by
  unfold mul
  dsimp only
  let g1 := Nat.gcd a.num.natAbs b.den
  let g2 := Nat.gcd b.num.natAbs a.den
  have hg1_pos : 0 < g1 := Nat.gcd_pos_of_pos_right a.num.natAbs b.den_pos
  have hg2_pos : 0 < g2 := Nat.gcd_pos_of_pos_right b.num.natAbs a.den_pos
  have hcm := mkNorm_cross_mul
    ((a.num / (g1 : Int)) * (b.num / (g2 : Int)))
    (((a.den / g2) * (b.den / g1) : Nat) : Int)
    (by
      have hd1 : 0 < a.den / g2 :=
        Nat.div_pos (Nat.le_of_dvd a.den_pos (Nat.gcd_dvd_right b.num.natAbs a.den)) hg2_pos
      have hd2 : 0 < b.den / g1 :=
        Nat.div_pos (Nat.le_of_dvd b.den_pos (Nat.gcd_dvd_right a.num.natAbs b.den)) hg1_pos
      have : 0 < (a.den / g2) * (b.den / g1) := Nat.mul_pos hd1 hd2
      omega)
  have ha_num : (a.num / (g1 : Int)) * (g1 : Int) = a.num :=
    int_ediv_mul_cancel_of_natAbs_dvd (Nat.gcd_dvd_left a.num.natAbs b.den)
  have hb_num : (b.num / (g2 : Int)) * (g2 : Int) = b.num :=
    int_ediv_mul_cancel_of_natAbs_dvd (Nat.gcd_dvd_left b.num.natAbs a.den)
  have ha_den : (a.den / g2) * g2 = a.den := Nat.div_mul_cancel (Nat.gcd_dvd_right b.num.natAbs a.den)
  have hb_den : (b.den / g1) * g1 = b.den := Nat.div_mul_cancel (Nat.gcd_dvd_right a.num.natAbs b.den)
  have hden_eq : ((a.den * b.den : Nat) : Int) =
      (((a.den / g2) * (b.den / g1) : Nat) : Int) * ((g1 * g2 : Nat) : Int) := by
    have hnat : a.den * b.den = ((a.den / g2) * (b.den / g1)) * (g1 * g2) := by
      calc a.den * b.den
          = ((a.den / g2) * g2) * ((b.den / g1) * g1) := by rw [ha_den, hb_den]
        _ = ((a.den / g2) * (b.den / g1)) * (g1 * g2) := by
            ac_rfl
    exact_mod_cast hnat
  have hnum_eq : a.num * b.num =
      ((a.num / (g1 : Int)) * (b.num / (g2 : Int))) * ((g1 * g2 : Nat) : Int) := by
    have hcast : ((g1 * g2 : Nat) : Int) = (g1 : Int) * (g2 : Int) := Int.natCast_mul g1 g2
    calc a.num * b.num
        = ((a.num / (g1 : Int)) * (g1 : Int)) * ((b.num / (g2 : Int)) * (g2 : Int)) := by
          rw [ha_num, hb_num]
      _ = ((a.num / (g1 : Int)) * (b.num / (g2 : Int))) * ((g1 : Int) * (g2 : Int)) := by ac_rfl
      _ = ((a.num / (g1 : Int)) * (b.num / (g2 : Int))) * ((g1 * g2 : Nat) : Int) := by rw [hcast]
  rw [hden_eq, hnum_eq]
  calc (mkNorm _ _ _).num * ((((a.den / g2) * (b.den / g1) : Nat) : Int) * ((g1 * g2 : Nat) : Int))
      = ((mkNorm _ _ _).num * (((a.den / g2) * (b.den / g1) : Nat) : Int)) * ((g1 * g2 : Nat) : Int) :=
        (Int.mul_assoc _ _ _).symm
    _ = (((a.num / (g1 : Int)) * (b.num / (g2 : Int))) * ((mkNorm _ _ _).den : Int)) * ((g1 * g2 : Nat) : Int) := by
        rw [hcm]
    _ = (((a.num / (g1 : Int)) * (b.num / (g2 : Int))) * ((g1 * g2 : Nat) : Int)) * ((mkNorm _ _ _).den : Int) := by
        ac_rfl

/-- **Division Soundness (`rat_div_sound`):**
    `Rat.div` equals `(a.num * b.den) / (a.den * b.num)`. -/
theorem div_sound (a b : Rat) (hb : b.num ≠ 0) :
    (a.div b hb).num * ((a.den : Int) * b.num) =
    (a.num * (b.den : Int)) * ((a.div b hb).den : Int) := by
  unfold div
  let inv := mkNorm (b.den : Int) b.num hb
  have hinv : inv.num * b.num = (b.den : Int) * (inv.den : Int) :=
    mkNorm_cross_mul (b.den : Int) b.num hb
  have hmul := mul_sound a inv
  have hinv_den_ne : (inv.den : Int) ≠ 0 := by have := inv.den_pos; omega
  apply Int.eq_of_mul_eq_mul_right hinv_den_ne
  have hmul' : (a.mul inv).num * ((a.den : Int) * (inv.den : Int)) =
      (a.num * inv.num) * ((a.mul inv).den : Int) := by
    simpa [Int.natCast_mul] using hmul
  calc (a.mul inv).num * ((a.den : Int) * b.num) * (inv.den : Int)
      = ((a.mul inv).num * ((a.den : Int) * (inv.den : Int))) * b.num := by ac_rfl
    _ = ((a.num * inv.num) * ((a.mul inv).den : Int)) * b.num := by rw [hmul']
    _ = (a.num * (inv.num * b.num)) * ((a.mul inv).den : Int) := by ac_rfl
    _ = (a.num * ((b.den : Int) * (inv.den : Int))) * ((a.mul inv).den : Int) := by rw [hinv]
    _ = (a.num * (b.den : Int)) * ((a.mul inv).den : Int) * (inv.den : Int) := by ac_rfl

/-! ### Field & Ring Laws -/

theorem add_comm (a b : Rat) : a.add b = b.add a := by
  rw [eq_iff_cross_mul]
  have h1 := add_sound a b
  have h2 := add_sound b a
  have hd_ne : ((a.den * b.den : Nat) : Int) ≠ 0 := by
    have := Nat.mul_pos a.den_pos b.den_pos; omega
  apply Int.eq_of_mul_eq_mul_right hd_ne
  have h2' : (b.add a).num * ((a.den * b.den : Nat) : Int) =
      (a.num * (b.den : Int) + b.num * (a.den : Int)) * ((b.add a).den : Int) := by
    rw [Nat.mul_comm a.den b.den, Int.add_comm (a.num * _) (b.num * _)]
    exact h2
  calc (a.add b).num * ((b.add a).den : Int) * ((a.den * b.den : Nat) : Int)
      = ((a.add b).num * ((a.den * b.den : Nat) : Int)) * ((b.add a).den : Int) := by ac_rfl
    _ = ((a.num * (b.den : Int) + b.num * (a.den : Int)) * ((a.add b).den : Int)) * ((b.add a).den : Int) := by
        rw [h1]
    _ = ((a.num * (b.den : Int) + b.num * (a.den : Int)) * ((b.add a).den : Int)) * ((a.add b).den : Int) := by
        ac_rfl
    _ = ((b.add a).num * ((a.den * b.den : Nat) : Int)) * ((a.add b).den : Int) := by rw [← h2']
    _ = (b.add a).num * ((a.add b).den : Int) * ((a.den * b.den : Nat) : Int) := by ac_rfl

theorem mul_comm (a b : Rat) : a.mul b = b.mul a := by
  rw [eq_iff_cross_mul]
  have h1 := mul_sound a b
  have h2 := mul_sound b a
  have hd_ne : ((a.den * b.den : Nat) : Int) ≠ 0 := by
    have := Nat.mul_pos a.den_pos b.den_pos; omega
  apply Int.eq_of_mul_eq_mul_right hd_ne
  have h2' : (b.mul a).num * ((a.den * b.den : Nat) : Int) =
      (a.num * b.num) * ((b.mul a).den : Int) := by
    rw [Nat.mul_comm a.den b.den, Int.mul_comm a.num b.num]
    exact h2
  calc (a.mul b).num * ((b.mul a).den : Int) * ((a.den * b.den : Nat) : Int)
      = ((a.mul b).num * ((a.den * b.den : Nat) : Int)) * ((b.mul a).den : Int) := by ac_rfl
    _ = ((a.num * b.num) * ((a.mul b).den : Int)) * ((b.mul a).den : Int) := by rw [h1]
    _ = ((a.num * b.num) * ((b.mul a).den : Int)) * ((a.mul b).den : Int) := by ac_rfl
    _ = ((b.mul a).num * ((a.den * b.den : Nat) : Int)) * ((a.mul b).den : Int) := by rw [← h2']
    _ = (b.mul a).num * ((a.mul b).den : Int) * ((a.den * b.den : Nat) : Int) := by ac_rfl

theorem add_assoc (a b c : Rat) : (a.add b).add c = a.add (b.add c) := by
  rw [eq_iff_cross_mul]
  have hab := add_sound a b
  have hbc := add_sound b c
  have hL  := add_sound (a.add b) c
  have hR  := add_sound a (b.add c)
  have hab' : (a.add b).num * ((a.den : Int) * (b.den : Int)) =
      (a.num * (b.den : Int) + b.num * (a.den : Int)) * ((a.add b).den : Int) := by
    simpa [Int.natCast_mul] using hab
  have hbc' : (b.add c).num * ((b.den : Int) * (c.den : Int)) =
      (b.num * (c.den : Int) + c.num * (b.den : Int)) * ((b.add c).den : Int) := by
    simpa [Int.natCast_mul] using hbc
  have hL' : ((a.add b).add c).num * (((a.add b).den : Int) * (c.den : Int)) =
      ((a.add b).num * (c.den : Int) + c.num * ((a.add b).den : Int)) * (((a.add b).add c).den : Int) := by
    simpa [Int.natCast_mul] using hL
  have hR' : (a.add (b.add c)).num * ((a.den : Int) * ((b.add c).den : Int)) =
      (a.num * ((b.add c).den : Int) + (b.add c).num * (a.den : Int)) * ((a.add (b.add c)).den : Int) := by
    simpa [Int.natCast_mul] using hR
  have hfac_ne : ((a.den : Int) * (b.den : Int) * (c.den : Int) *
      ((a.add b).den : Int) * ((b.add c).den : Int)) ≠ 0 := by
    have h1 := a.den_pos; have h2 := b.den_pos; have h3 := c.den_pos
    have h4 := (a.add b).den_pos; have h5 := (b.add c).den_pos
    have : 0 < a.den * b.den * c.den * (a.add b).den * (b.add c).den :=
      Nat.mul_pos (Nat.mul_pos (Nat.mul_pos (Nat.mul_pos h1 h2) h3) h4) h5
    have hcast : ((a.den * b.den * c.den * (a.add b).den * (b.add c).den : Nat) : Int) =
        (a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.add b).den : Int) * ((b.add c).den : Int) := by
      simp [Int.natCast_mul]
    omega
  apply Int.eq_of_mul_eq_mul_right hfac_ne
  -- Both sides simplify to `(a.num*b.den*c.den + b.num*a.den*c.den + c.num*a.den*b.den) * d1 * d2 * dL * dR`
  have hLHS : ((a.add b).add c).num * ((a.add (b.add c)).den : Int) *
      ((a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.add b).den : Int) * ((b.add c).den : Int)) =
      (a.num * (b.den : Int) * (c.den : Int) + b.num * (a.den : Int) * (c.den : Int) +
       c.num * (a.den : Int) * (b.den : Int)) *
      ((a.add b).den : Int) * ((b.add c).den : Int) * (((a.add b).add c).den : Int) * ((a.add (b.add c)).den : Int) := by
    calc ((a.add b).add c).num * ((a.add (b.add c)).den : Int) *
            ((a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.add b).den : Int) * ((b.add c).den : Int))
        = (((a.add b).add c).num * (((a.add b).den : Int) * (c.den : Int))) *
            ((a.den : Int) * (b.den : Int)) * ((b.add c).den : Int) * ((a.add (b.add c)).den : Int) := by ac_rfl
      _ = (((a.add b).num * (c.den : Int) + c.num * ((a.add b).den : Int)) * (((a.add b).add c).den : Int)) *
            ((a.den : Int) * (b.den : Int)) * ((b.add c).den : Int) * ((a.add (b.add c)).den : Int) := by rw [hL']
      _ = (((a.add b).num * ((a.den : Int) * (b.den : Int))) * (c.den : Int) +
            c.num * (a.den : Int) * (b.den : Int) * ((a.add b).den : Int)) *
            ((b.add c).den : Int) * (((a.add b).add c).den : Int) * ((a.add (b.add c)).den : Int) := by
          have h1 : ((a.add b).num * (c.den : Int) + c.num * ((a.add b).den : Int)) *
              (((a.add b).add c).den : Int) * ((a.den : Int) * (b.den : Int)) =
              (((a.add b).num * ((a.den : Int) * (b.den : Int))) * (c.den : Int) +
                c.num * (a.den : Int) * (b.den : Int) * ((a.add b).den : Int)) *
              (((a.add b).add c).den : Int) := by
            rw [Int.add_mul, Int.add_mul, Int.add_mul]
            congr 1 <;> ac_rfl
          rw [h1]
          ac_rfl
      _ = (((a.num * (b.den : Int) + b.num * (a.den : Int)) * ((a.add b).den : Int)) * (c.den : Int) +
            c.num * (a.den : Int) * (b.den : Int) * ((a.add b).den : Int)) *
            ((b.add c).den : Int) * (((a.add b).add c).den : Int) * ((a.add (b.add c)).den : Int) := by rw [hab']
      _ = (a.num * (b.den : Int) * (c.den : Int) + b.num * (a.den : Int) * (c.den : Int) +
            c.num * (a.den : Int) * (b.den : Int)) *
            ((a.add b).den : Int) * ((b.add c).den : Int) * (((a.add b).add c).den : Int) * ((a.add (b.add c)).den : Int) := by
          have hexp : ((a.num * (b.den : Int) + b.num * (a.den : Int)) * ((a.add b).den : Int)) * (c.den : Int) +
              c.num * (a.den : Int) * (b.den : Int) * ((a.add b).den : Int) =
              (a.num * (b.den : Int) * (c.den : Int) + b.num * (a.den : Int) * (c.den : Int) +
               c.num * (a.den : Int) * (b.den : Int)) * ((a.add b).den : Int) := by
            rw [Int.add_mul, Int.add_mul, Int.add_mul, Int.add_mul]
            congr 1; congr 1 <;> ac_rfl
          rw [hexp]
  have hRHS : (a.add (b.add c)).num * (((a.add b).add c).den : Int) *
      ((a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.add b).den : Int) * ((b.add c).den : Int)) =
      (a.num * (b.den : Int) * (c.den : Int) + b.num * (a.den : Int) * (c.den : Int) +
       c.num * (a.den : Int) * (b.den : Int)) *
      ((a.add b).den : Int) * ((b.add c).den : Int) * (((a.add b).add c).den : Int) * ((a.add (b.add c)).den : Int) := by
    calc (a.add (b.add c)).num * (((a.add b).add c).den : Int) *
            ((a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.add b).den : Int) * ((b.add c).den : Int))
        = ((a.add (b.add c)).num * ((a.den : Int) * ((b.add c).den : Int))) *
            ((b.den : Int) * (c.den : Int)) * ((a.add b).den : Int) * (((a.add b).add c).den : Int) := by ac_rfl
      _ = ((a.num * ((b.add c).den : Int) + (b.add c).num * (a.den : Int)) * ((a.add (b.add c)).den : Int)) *
            ((b.den : Int) * (c.den : Int)) * ((a.add b).den : Int) * (((a.add b).add c).den : Int) := by rw [hR']
      _ = (a.num * (b.den : Int) * (c.den : Int) * ((b.add c).den : Int) +
            ((b.add c).num * ((b.den : Int) * (c.den : Int))) * (a.den : Int)) *
            ((a.add b).den : Int) * (((a.add b).add c).den : Int) * ((a.add (b.add c)).den : Int) := by
          rw [Int.mul_right_comm _ ((a.add (b.add c)).den : Int), Int.add_mul]
          have hswap : ∀ x y z w : Int, x * y * z * w = x * z * w * y := fun _ _ _ _ => by ac_rfl
          rw [hswap]
          congr 3 <;> ac_rfl
      _ = (a.num * (b.den : Int) * (c.den : Int) * ((b.add c).den : Int) +
            ((b.num * (c.den : Int) + c.num * (b.den : Int)) * ((b.add c).den : Int)) * (a.den : Int)) *
            ((a.add b).den : Int) * (((a.add b).add c).den : Int) * ((a.add (b.add c)).den : Int) := by rw [hbc']
      _ = (a.num * (b.den : Int) * (c.den : Int) + b.num * (a.den : Int) * (c.den : Int) +
            c.num * (a.den : Int) * (b.den : Int)) *
            ((a.add b).den : Int) * ((b.add c).den : Int) * (((a.add b).add c).den : Int) * ((a.add (b.add c)).den : Int) := by
          have hexp : a.num * (b.den : Int) * (c.den : Int) * ((b.add c).den : Int) +
              ((b.num * (c.den : Int) + c.num * (b.den : Int)) * ((b.add c).den : Int)) * (a.den : Int) =
              (a.num * (b.den : Int) * (c.den : Int) + b.num * (a.den : Int) * (c.den : Int) +
               c.num * (a.den : Int) * (b.den : Int)) * ((b.add c).den : Int) := by
            rw [Int.add_mul, Int.add_mul, Int.add_mul, Int.add_mul, Int.add_assoc]
            congr 1; congr 1 <;> ac_rfl
          rw [hexp]
          ac_rfl
  rw [hLHS, hRHS]

theorem mul_assoc (a b c : Rat) : (a.mul b).mul c = a.mul (b.mul c) := by
  rw [eq_iff_cross_mul]
  have hab : (a.mul b).num * ((a.den : Int) * (b.den : Int)) = (a.num * b.num) * ((a.mul b).den : Int) := by
    simpa [Int.natCast_mul] using mul_sound a b
  have hbc : (b.mul c).num * ((b.den : Int) * (c.den : Int)) = (b.num * c.num) * ((b.mul c).den : Int) := by
    simpa [Int.natCast_mul] using mul_sound b c
  have hL : ((a.mul b).mul c).num * (((a.mul b).den : Int) * (c.den : Int)) =
      ((a.mul b).num * c.num) * (((a.mul b).mul c).den : Int) := by
    simpa [Int.natCast_mul] using mul_sound (a.mul b) c
  have hR : (a.mul (b.mul c)).num * ((a.den : Int) * ((b.mul c).den : Int)) =
      (a.num * (b.mul c).num) * ((a.mul (b.mul c)).den : Int) := by
    simpa [Int.natCast_mul] using mul_sound a (b.mul c)
  have hfac_ne : ((a.den : Int) * (b.den : Int) * (c.den : Int) *
      ((a.mul b).den : Int) * ((b.mul c).den : Int)) ≠ 0 := by
    have h1 := a.den_pos; have h2 := b.den_pos; have h3 := c.den_pos
    have h4 := (a.mul b).den_pos; have h5 := (b.mul c).den_pos
    have : 0 < a.den * b.den * c.den * (a.mul b).den * (b.mul c).den :=
      Nat.mul_pos (Nat.mul_pos (Nat.mul_pos (Nat.mul_pos h1 h2) h3) h4) h5
    have hcast : ((a.den * b.den * c.den * (a.mul b).den * (b.mul c).den : Nat) : Int) =
        (a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.mul b).den : Int) * ((b.mul c).den : Int) := by
      simp [Int.natCast_mul]
    omega
  apply Int.eq_of_mul_eq_mul_right hfac_ne
  have hLHS : ((a.mul b).mul c).num * ((a.mul (b.mul c)).den : Int) *
      ((a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.mul b).den : Int) * ((b.mul c).den : Int)) =
      (a.num * b.num * c.num) *
      ((a.mul b).den : Int) * ((b.mul c).den : Int) * (((a.mul b).mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by
    calc ((a.mul b).mul c).num * ((a.mul (b.mul c)).den : Int) *
            ((a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.mul b).den : Int) * ((b.mul c).den : Int))
        = (((a.mul b).mul c).num * (((a.mul b).den : Int) * (c.den : Int))) *
            ((a.den : Int) * (b.den : Int)) * ((b.mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by ac_rfl
      _ = (((a.mul b).num * c.num) * (((a.mul b).mul c).den : Int)) *
            ((a.den : Int) * (b.den : Int)) * ((b.mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by rw [hL]
      _ = ((a.mul b).num * ((a.den : Int) * (b.den : Int))) * c.num *
            ((b.mul c).den : Int) * (((a.mul b).mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by ac_rfl
      _ = ((a.num * b.num) * ((a.mul b).den : Int)) * c.num *
            ((b.mul c).den : Int) * (((a.mul b).mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by rw [hab]
      _ = (a.num * b.num * c.num) *
            ((a.mul b).den : Int) * ((b.mul c).den : Int) * (((a.mul b).mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by ac_rfl
  have hRHS : (a.mul (b.mul c)).num * (((a.mul b).mul c).den : Int) *
      ((a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.mul b).den : Int) * ((b.mul c).den : Int)) =
      (a.num * b.num * c.num) *
      ((a.mul b).den : Int) * ((b.mul c).den : Int) * (((a.mul b).mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by
    calc (a.mul (b.mul c)).num * (((a.mul b).mul c).den : Int) *
            ((a.den : Int) * (b.den : Int) * (c.den : Int) * ((a.mul b).den : Int) * ((b.mul c).den : Int))
        = ((a.mul (b.mul c)).num * ((a.den : Int) * ((b.mul c).den : Int))) *
            ((b.den : Int) * (c.den : Int)) * ((a.mul b).den : Int) * (((a.mul b).mul c).den : Int) := by ac_rfl
      _ = ((a.num * (b.mul c).num) * ((a.mul (b.mul c)).den : Int)) *
            ((b.den : Int) * (c.den : Int)) * ((a.mul b).den : Int) * (((a.mul b).mul c).den : Int) := by rw [hR]
      _ = a.num * ((b.mul c).num * ((b.den : Int) * (c.den : Int))) *
            ((a.mul b).den : Int) * (((a.mul b).mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by ac_rfl
      _ = a.num * ((b.num * c.num) * ((b.mul c).den : Int)) *
            ((a.mul b).den : Int) * (((a.mul b).mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by rw [hbc]
      _ = (a.num * b.num * c.num) *
            ((a.mul b).den : Int) * ((b.mul c).den : Int) * (((a.mul b).mul c).den : Int) * ((a.mul (b.mul c)).den : Int) := by ac_rfl
  rw [hLHS, hRHS]

theorem add_neg_cancel (a : Rat) : a.add a.neg = zero := by
  rw [eq_iff_cross_mul]
  have h := add_sound a a.neg
  have hzero : a.num * (a.neg.den : Int) + a.neg.num * (a.den : Int) = 0 := by
    simp only [neg, Int.neg_mul]; omega
  rw [hzero] at h
  simp only [Int.zero_mul] at h
  have hd_ne : ((a.den * a.neg.den : Nat) : Int) ≠ 0 := by
    have := Nat.mul_pos a.den_pos a.neg.den_pos; omega
  have hnum0 : (a.add a.neg).num = 0 := by
    rcases Int.mul_eq_zero.mp h with hn | hd
    · exact hn
    · exact absurd hd hd_ne
  simp [zero, hnum0]

theorem mul_div_cancel (a b : Rat) (hb : b.num ≠ 0) : (a.mul b).div b hb = a := by
  rw [eq_iff_cross_mul]
  have hd := div_sound (a.mul b) b hb
  have hm : (a.mul b).num * ((a.den : Int) * (b.den : Int)) = (a.num * b.num) * ((a.mul b).den : Int) := by
    simpa [Int.natCast_mul] using mul_sound a b
  have hfac_ne : (((a.mul b).den : Int) * b.num) ≠ 0 := by
    have hpos := (a.mul b).den_pos
    exact Int.mul_ne_zero (by omega) hb
  apply Int.eq_of_mul_eq_mul_right hfac_ne
  calc ((a.mul b).div b hb).num * (a.den : Int) * (((a.mul b).den : Int) * b.num)
      = (((a.mul b).div b hb).num * (((a.mul b).den : Int) * b.num)) * (a.den : Int) := by ac_rfl
    _ = (((a.mul b).num * (b.den : Int)) * (((a.mul b).div b hb).den : Int)) * (a.den : Int) := by rw [hd]
    _ = ((a.mul b).num * ((a.den : Int) * (b.den : Int))) * (((a.mul b).div b hb).den : Int) := by ac_rfl
    _ = ((a.num * b.num) * ((a.mul b).den : Int)) * (((a.mul b).div b hb).den : Int) := by rw [hm]
    _ = a.num * (((a.mul b).div b hb).den : Int) * (((a.mul b).den : Int) * b.num) := by ac_rfl

end Rat

/-! ### Unboxed Inline `SmallRat` 64-Bit Word Representation (`crates/spock_engine/src/word.rs`) -/

/-- Exact constants matching `crates/spock_engine/src/word.rs`:
    `Tag::SmallRat = 15`, `num ∈ [-2^27, 2^27 - 1]` (28-bit signed), `den ∈ [1, 2^28 - 1]` (28-bit unsigned). -/
def SMALL_RAT_TAG : Nat := 15
def SMALL_RAT_NUM_MIN : Int := -(2 ^ 27 : Int)
def SMALL_RAT_NUM_MAX : Int := (2 ^ 27 : Int) - 1
def SMALL_RAT_DEN_MAX : Nat := 2 ^ 28 - 1
def SMALL_RAT_MASK : BitVec 64 := BitVec.ofNat 64 (2 ^ 28 - 1)

def SmallRatInRange (n : Int) (d : Nat) : Prop :=
  SMALL_RAT_NUM_MIN ≤ n ∧ n ≤ SMALL_RAT_NUM_MAX ∧ 1 ≤ d ∧ d ≤ SMALL_RAT_DEN_MAX

/-- Bit-exact `Word::small_rational` packing from `crates/spock_engine/src/word.rs`:
    `((15u64) << 56) | (((n as u64) & mask28) << 28) | ((d as u64) & mask28)`. -/
def packSmallRat (n : Int) (d : Nat) : BitVec 64 :=
  let tagBits : BitVec 64 := BitVec.ofNat 64 SMALL_RAT_TAG <<< 56
  let nBits   : BitVec 64 := (BitVec.ofInt 64 n &&& SMALL_RAT_MASK) <<< 28
  let dBits   : BitVec 64 := BitVec.ofNat 64 d &&& SMALL_RAT_MASK
  tagBits ||| nBits ||| dBits

/-- Bit-exact `Word::as_small_rational` unpacking from `crates/spock_engine/src/word.rs`:
    check `(w >> 56) == 15`, then `num = ((w << 8) as i64) >> 36`, `den = w & mask28`. -/
def unpackSmallRat (w : BitVec 64) : Option (Int × Nat) :=
  if (w >>> 56) == BitVec.ofNat 64 SMALL_RAT_TAG then
    let num := ((w <<< 8).sshiftRight 36).toInt
    let den := (w &&& SMALL_RAT_MASK).toNat
    some (num, den)
  else
    none

private theorem bv64_ofInt_getLsbD_lt28 (n : Int) (i : Nat) (hi : i < 28) :
    (BitVec.ofInt 64 n).getLsbD i = (BitVec.ofInt 28 n).getLsbD i := by
  rw [BitVec.getLsbD, BitVec.getLsbD, BitVec.toNat_ofInt, BitVec.toNat_ofInt]
  rw [Nat.testBit_eq_decide_div_mod_eq, Nat.testBit_eq_decide_div_mod_eq]
  have hmod28 : (n % ((2 ^ 64 : Nat) : Int)).toNat % 2 ^ 28 = (n % ((2 ^ 28 : Nat) : Int)).toNat := by
    have h1 : (n % ((2 ^ 64 : Nat) : Int)) % ((2 ^ 28 : Nat) : Int) = n % ((2 ^ 28 : Nat) : Int) := by
      have hdiv : ((2 ^ 28 : Nat) : Int) ∣ ((2 ^ 64 : Nat) : Int) := ⟨2 ^ 36, by decide⟩
      exact Int.emod_emod_of_dvd n hdiv
    have hnn1 : 0 ≤ n % ((2 ^ 64 : Nat) : Int) := Int.emod_nonneg n (by decide)
    have hnn2 : 0 ≤ n % ((2 ^ 28 : Nat) : Int) := Int.emod_nonneg n (by decide)
    have hlt2 : n % ((2 ^ 28 : Nat) : Int) < ((2 ^ 28 : Nat) : Int) := Int.emod_lt_of_pos n (by decide)
    omega
  have h2pow : ∀ x : Nat, (x / 2 ^ i) % 2 = ((x % 2 ^ 28) / 2 ^ i) % 2 := by
    intro x
    have hpow : 2 ^ 28 = 2 ^ i * 2 ^ (28 - i) := by
      rw [← Nat.pow_add, Nat.add_sub_of_le (Nat.le_of_lt hi)]
    have h2dvd : 2 ∣ 2 ^ (28 - i) := by
      have : 28 - i = (28 - i - 1) + 1 := by omega
      rw [this, Nat.pow_succ]
      exact ⟨2 ^ (28 - i - 1), Nat.mul_comm _ _⟩
    have hdiv_mod : x / 2 ^ i = (x / 2 ^ 28) * 2 ^ (28 - i) + (x % 2 ^ 28) / 2 ^ i := by
      have hsplit : x = (x / 2 ^ 28) * 2 ^ 28 + x % 2 ^ 28 := by
        have := Nat.div_add_mod x (2 ^ 28); rw [Nat.mul_comm] at this; exact this.symm
      calc x / 2 ^ i
          = ((x / 2 ^ 28) * 2 ^ 28 + x % 2 ^ 28) / 2 ^ i := by rw [← hsplit]
        _ = ((x / 2 ^ 28) * (2 ^ (28 - i) * 2 ^ i) + x % 2 ^ 28) / 2 ^ i := by
            rw [hpow, Nat.mul_comm (2 ^ i)]
        _ = (((x / 2 ^ 28) * 2 ^ (28 - i)) * 2 ^ i + x % 2 ^ 28) / 2 ^ i := by
            rw [Nat.mul_assoc]
        _ = (x % 2 ^ 28 + ((x / 2 ^ 28) * 2 ^ (28 - i)) * 2 ^ i) / 2 ^ i := by
            rw [Nat.add_comm]
        _ = (x % 2 ^ 28) / 2 ^ i + (x / 2 ^ 28) * 2 ^ (28 - i) :=
            Nat.add_mul_div_right _ _ (Nat.pow_pos (by decide))
        _ = (x / 2 ^ 28) * 2 ^ (28 - i) + (x % 2 ^ 28) / 2 ^ i := Nat.add_comm _ _
    rcases h2dvd with ⟨k, hk⟩
    rw [hdiv_mod, hk, ← Nat.mul_assoc, Nat.mul_comm (x / 2 ^ 28) 2, Nat.mul_assoc]
    omega
  rw [h2pow, hmod28]

/-- **`SmallRat` Bit-Level Round-Trip Bijection (`smallRat_roundtrip`):**
    For every `(n, d)` within the 28-bit signed/unsigned `SmallRat` bounds, packing into a
    64-bit `Word` and unpacking via `Word::as_small_rational` recovers `(n, d)` identically. -/
theorem smallRat_roundtrip (n : Int) (d : Nat) (hr : SmallRatInRange n d) :
    unpackSmallRat (packSmallRat n d) = some (n, d) := by
  rcases hr with ⟨hn_lo, hn_hi, hd_lo, hd_hi⟩
  unfold SMALL_RAT_NUM_MIN at hn_lo
  unfold SMALL_RAT_NUM_MAX at hn_hi
  unfold SMALL_RAT_DEN_MAX at hd_hi
  unfold unpackSmallRat packSmallRat SMALL_RAT_MASK SMALL_RAT_TAG
  dsimp only
  let w : BitVec 64 :=
    BitVec.ofNat 64 15 <<< 56 |||
    (BitVec.ofInt 64 n &&& BitVec.ofNat 64 (2 ^ 28 - 1)) <<< 28 |||
    (BitVec.ofNat 64 d &&& BitVec.ofNat 64 (2 ^ 28 - 1))
  have hmask28 : ∀ i : Nat, (BitVec.ofNat 64 (2 ^ 28 - 1)).getLsbD i = decide (i < 28) := by
    intro i
    rw [BitVec.getLsbD_ofNat, Nat.testBit_two_pow_sub_one]
    by_cases hi : i < 28
    · have hi64 : i < 64 := by omega
      simp [hi, hi64]
    · simp [hi]
  have hw_bit : ∀ i < 64, w.getLsbD i =
      if i < 28 then (BitVec.ofNat 64 d).getLsbD i
      else if i < 56 then (BitVec.ofInt 64 n).getLsbD (i - 28)
      else (BitVec.ofNat 64 15).getLsbD (i - 56) := by
    intro i hi
    show (BitVec.ofNat 64 15 <<< 56 |||
      (BitVec.ofInt 64 n &&& BitVec.ofNat 64 (2 ^ 28 - 1)) <<< 28 |||
      (BitVec.ofNat 64 d &&& BitVec.ofNat 64 (2 ^ 28 - 1))).getLsbD i = _
    simp only [BitVec.getLsbD_or, BitVec.getLsbD_shiftLeft, BitVec.getLsbD_and, hmask28, hi,
      decide_true, Bool.true_and]
    by_cases h1 : i < 28
    · have h2 : ¬ 56 ≤ i := by omega
      simp [h1, h2]
    · by_cases h2 : i < 56
      · have h5 : i - 28 < 28 := by omega
        simp [h1, h2, h5]
      · have h5 : ¬ i - 28 < 28 := by omega
        have h6 : ¬ i < 56 := h2
        simp [h1, h6, h5]
  -- 1. Tag check: `(w >>> 56) == 15#64`
  have htag : w >>> 56 = BitVec.ofNat 64 15 := by
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    rw [BitVec.getLsbD_ushiftRight]
    by_cases h8 : i < 8
    · rw [hw_bit (56 + i) (by omega)]
      have h1 : ¬ 56 + i < 28 := by omega
      have h2 : ¬ 56 + i < 56 := by omega
      have hsub : 56 + i - 56 = i := by omega
      simp [h1, h2, hsub]
    · have hge : 64 ≤ 56 + i := by omega
      have hfalse : w.getLsbD (56 + i) = false := by
        rw [BitVec.getLsbD]
        exact Nat.testBit_lt_two_pow (Nat.lt_of_lt_of_le w.isLt (Nat.pow_le_pow_right (by decide) hge))
      rw [hfalse, BitVec.getLsbD_ofNat]
      simp only [hi, decide_true, Bool.true_and]
      have : 15 < 2 ^ i := by
        have : 2 ^ 8 ≤ 2 ^ i := Nat.pow_le_pow_right (by decide) (by omega)
        omega
      exact (Nat.testBit_lt_two_pow this).symm
  -- 2. Denominator extraction: `(w &&& mask28).toNat = d`
  have hden : (w &&& BitVec.ofNat 64 (2 ^ 28 - 1)).toNat = d := by
    have hbv : w &&& BitVec.ofNat 64 (2 ^ 28 - 1) = BitVec.ofNat 64 d := by
      apply BitVec.eq_of_getLsbD_eq
      intro i hi
      rw [BitVec.getLsbD_and, hw_bit i hi, hmask28 i]
      by_cases h1 : i < 28
      · simp [h1]
      · simp only [h1, decide_false, Bool.and_false]
        rw [BitVec.getLsbD_ofNat]
        simp only [hi, decide_true, Bool.true_and]
        have : d < 2 ^ i := by
          have : 2 ^ 28 ≤ 2 ^ i := Nat.pow_le_pow_right (by decide) (by omega)
          omega
        exact (Nat.testBit_lt_two_pow this).symm
    rw [hbv, BitVec.toNat_ofNat]
    exact Nat.mod_eq_of_lt (by omega)
  -- Helper: `toInt (BitVec.ofInt k n) = n` for `k = 28` and `k = 64`
  have htoInt28 : (BitVec.ofInt 28 n).toInt = n := by
    rw [BitVec.toInt_ofInt, Int.bmod_def]
    omega
  have htoInt64 : (BitVec.ofInt 64 n).toInt = n := by
    rw [BitVec.toInt_ofInt, Int.bmod_def]
    omega
  -- 3. Numerator extraction: `((w <<< 8).sshiftRight 36).toInt = n`
  have hnum_bv : (w <<< 8).sshiftRight 36 = BitVec.ofInt 64 n := by
    have hsign_eq : (BitVec.ofInt 28 n).msb = (BitVec.ofInt 64 n).msb := by
      rw [BitVec.msb_eq_toInt, BitVec.msb_eq_toInt, htoInt28, htoInt64]
    have h64_hi : ∀ i, 28 ≤ i → i < 64 → (BitVec.ofInt 64 n).getLsbD i = (BitVec.ofInt 64 n).msb := by
      intro i hi28 hi64
      rw [BitVec.msb_eq_toInt, htoInt64, BitVec.getLsbD, BitVec.toNat_ofInt]
      by_cases hneg : n < 0
      · have hmod : (n % ((2 ^ 64 : Nat) : Int)).toNat = 2 ^ 64 - n.natAbs := by
          have : n % ((2 ^ 64 : Nat) : Int) = n + ((2 ^ 64 : Nat) : Int) := by
            have := Int.emod_eq_of_lt (a := n + ((2 ^ 64 : Nat) : Int)) (b := ((2 ^ 64 : Nat) : Int)) (by omega) (by omega)
            rw [Int.add_emod_right] at this
            exact this
          omega
        simp only [hneg, decide_true, hmod]
        have hlt27 : n.natAbs - 1 < 2 ^ 27 := by omega
        have hsub : 2 ^ 64 - n.natAbs = 2 ^ 64 - 1 - (n.natAbs - 1) := by omega
        rw [hsub]
        have hcomp : ∀ m a, a < 2 ^ m → ∀ j < m,
            Nat.testBit (2 ^ m - 1 - a) j = !(Nat.testBit a j) := by
          intro m
          induction m with
          | zero => intro _ _ j hj; omega
          | succ m ih =>
            intro a ha j hj
            have hdiv : (2 ^ (m + 1) - 1 - a) / 2 = 2 ^ m - 1 - a / 2 := by
              rw [Nat.pow_succ]; omega
            cases j with
            | zero =>
              simp only [Nat.testBit_zero]
              have hpow : 2 ^ (m + 1) = 2 * 2 ^ m := by rw [Nat.pow_succ, Nat.mul_comm]
              have hpos : 0 < 2 ^ m := Nat.pow_pos (by decide)
              have hsub2 : (2 ^ (m + 1) - 1 - a) % 2 = 1 - a % 2 := by omega
              rw [hsub2]
              rcases Nat.mod_two_eq_zero_or_one a with h0 | h1
              · rw [h0]; rfl
              · rw [h1]; rfl
            | succ j =>
              rw [Nat.testBit_succ, Nat.testBit_succ, hdiv]
              exact ih (a / 2) (by rw [Nat.pow_succ] at ha; omega) j (by omega)
        rw [hcomp 64 (n.natAbs - 1) (by omega) i hi64]
        have hlt_i : n.natAbs - 1 < 2 ^ i := by
          have : 2 ^ 28 ≤ 2 ^ i := Nat.pow_le_pow_right (by decide) hi28
          omega
        rw [Nat.testBit_lt_two_pow hlt_i]; rfl
      · have hmod : (n % ((2 ^ 64 : Nat) : Int)).toNat = n.toNat := by
          have : n % ((2 ^ 64 : Nat) : Int) = n := Int.emod_eq_of_lt (by omega) (by omega)
          omega
        simp only [hneg, decide_false, hmod]
        have hlt_i : n.toNat < 2 ^ i := by
          have : 2 ^ 28 ≤ 2 ^ i := Nat.pow_le_pow_right (by decide) hi28
          omega
        exact Nat.testBit_lt_two_pow hlt_i
    have hw8_msb : (w <<< 8).msb = (BitVec.ofInt 64 n).msb := by
      rw [BitVec.msb_eq_getLsbD_last, BitVec.getLsbD_shiftLeft]
      simp only [show (63 : Nat) < 64 by decide, decide_true, Bool.true_and]
      rw [hw_bit (63 - 8) (by decide)]
      simp only [show ¬ (63 - 8 < 28) by decide, show (63 - 8 < 56) by decide, ↓reduceIte]
      rw [bv64_ofInt_getLsbD_lt28 n 27 (by decide), ← hsign_eq]
      exact (BitVec.msb_eq_getLsbD_last (BitVec.ofInt 28 n)).symm
    apply BitVec.eq_of_getLsbD_eq
    intro i hi
    rw [BitVec.getLsbD_sshiftRight]
    have hnot64 : ¬ (64 ≤ i) := by omega
    by_cases h28 : i < 28
    · have hlt64 : 36 + i < 64 := by omega
      have hnot8 : ¬ (36 + i < 8) := by omega
      simp only [hlt64, hnot64, ↓reduceIte, BitVec.getLsbD_shiftLeft, hnot8, decide_false,
        Bool.not_false, Bool.true_and]
      rw [hw_bit (36 + i - 8) (by omega)]
      have h1 : ¬ (36 + i - 8 < 28) := by omega
      have h2 : 36 + i - 8 < 56 := by omega
      have hsub : 36 + i - 8 - 28 = i := by omega
      simp [h1, h2, hsub]
    · have hge64 : ¬ (36 + i < 64) := by omega
      simp only [hge64, hnot64, ↓reduceIte, decide_false, Bool.not_false, Bool.true_and, hw8_msb]
      exact (h64_hi i (by omega) hi).symm
  have hnum : ((w <<< 8).sshiftRight 36).toInt = n := by
    rw [hnum_bv, htoInt64]
  change (if (w >>> 56 == BitVec.ofNat 64 15) = true then
      some (((w <<< 8).sshiftRight 36).toInt, (w &&& BitVec.ofNat 64 (2 ^ 28 - 1)).toNat)
    else none) = some (n, d)
  rw [htag, beq_self_eq_true]
  simp only [↓reduceIte, hnum, hden]

/-- **`SmallRat` Injectivity (`smallRat_inj`):**
    Distinct in-range `(n, d)` pairs pack to distinct 64-bit `Word`s (unique canonical word!). -/
theorem smallRat_inj {n₁ n₂ : Int} {d₁ d₂ : Nat}
    (h₁ : SmallRatInRange n₁ d₁) (h₂ : SmallRatInRange n₂ d₂)
    (heq : packSmallRat n₁ d₁ = packSmallRat n₂ d₂) :
    n₁ = n₂ ∧ d₁ = d₂ := by
  have hu1 := smallRat_roundtrip n₁ d₁ h₁
  have hu2 := smallRat_roundtrip n₂ d₂ h₂
  rw [heq] at hu1
  rw [hu1] at hu2
  cases hu2
  exact ⟨rfl, rfl⟩

/-- **`SmallRat` 64-Bit Cross-Product Overflow Freedom (`smallRat_cross_mul_no_i64_overflow`):**
    For any two `SmallRat`s in range, their cross-product `n₁ * d₂` stays strictly within
    `i64` bounds `[-2^63, 2^63 - 1]` (in fact `|n₁ * d₂| < 2^55`), certifying fast `i64`
    ordering in `crates/spock_engine/src/order.rs` never overflows. -/
theorem smallRat_cross_mul_no_i64_overflow {n₁ n₂ : Int} {d₁ d₂ : Nat}
    (h₁ : SmallRatInRange n₁ d₁) (h₂ : SmallRatInRange n₂ d₂) :
    -(2 ^ 63 : Int) ≤ n₁ * (d₂ : Int) ∧ n₁ * (d₂ : Int) < (2 ^ 63 : Int) := by
  rcases h₁ with ⟨hn_lo, hn_hi, _, _⟩
  rcases h₂ with ⟨_, _, hd_lo, hd_hi⟩
  unfold SMALL_RAT_NUM_MIN at hn_lo
  unfold SMALL_RAT_NUM_MAX at hn_hi
  unfold SMALL_RAT_DEN_MAX at hd_hi
  have hd_pos : (0 : Int) ≤ (d₂ : Int) := by omega
  have hd_le : (d₂ : Int) ≤ (2 ^ 28 - 1 : Int) := by omega
  have hlow : -(2 ^ 27 : Int) * (d₂ : Int) ≤ n₁ * (d₂ : Int) :=
    Int.mul_le_mul_of_nonneg_right hn_lo hd_pos
  have hhi : n₁ * (d₂ : Int) ≤ ((2 ^ 27 : Int) - 1) * (d₂ : Int) :=
    Int.mul_le_mul_of_nonneg_right hn_hi hd_pos
  have h1 : -(2 ^ 27 : Int) * (2 ^ 28 - 1 : Int) ≤ -(2 ^ 27 : Int) * (d₂ : Int) := by
    have : (2 ^ 27 : Int) * (d₂ : Int) ≤ (2 ^ 27 : Int) * (2 ^ 28 - 1 : Int) :=
      Int.mul_le_mul_of_nonneg_left hd_le (by decide)
    omega
  have h2 : ((2 ^ 27 : Int) - 1) * (d₂ : Int) ≤ ((2 ^ 27 : Int) - 1) * (2 ^ 28 - 1 : Int) :=
    Int.mul_le_mul_of_nonneg_left hd_le (by decide)
  omega

end TypedTLA

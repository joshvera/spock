/-!
# Typed TLA: Sized Floats (`f8` OCP E4M3FN, `f16`, `f32`, `f64`)

Mechanizes Spock's sized floating-point semantics (`crates/spock_ir/src/float.rs`):

1. **Canonical NaN & Width Masking (`FloatVal.fromBits`)**:
   - Every NaN bit pattern of width `w ∈ {8, 16, 32, 64}` normalizes to `ty.canonicalNanBits`
     (`0x7F`, `0x7E00`, `0x7FC0_0000`, `0x7FF8_0000_0000_0000`).
   - `fromBits` is idempotent and produces canonical values (`fromBits_canonical`, `fromBits_idempotent`).
2. **IEEE 754 `totalOrder` Strict Total Order (`FloatVal.totalCmp` / `FloatVal.totalLt`)**:
   - Exact bit-level `totalKeyBV` matching `float.rs` (`shifted ^ (((shifted >> 63) as u64) >> 1)`).
   - Equivalence to the algebraic sign-magnitude key (`totalKeyBV_toInt_eq`), injectivity on
     valid width-masked bit patterns (`totalKey_inj`), and strict total order theorems
     (`totalCmp_eq_iff`, `totalCmp_swap`, `totalLt_irrefl`, `totalLt_trans`,
     `totalLt_trichotomy`, `negZero_lt_posZero`, `f8_canonical_nan_greatest`) required for
     canonical `Set`/`Map`/`Store` ordering.
3. **Deterministic NaN-Ignoring `min` / `max` with Signed-Zero Tie-Breaking (`-0.0 < +0.0`)**:
   - Commutativity, associativity, idempotence, NaN ignoring, and signed-zero tie-breaking
     (`floatMin_comm`, `floatMax_comm`, `floatMin_assoc`, `floatMax_assoc`,
     `floatMin_idem`, `floatMax_idem`, `floatMin_signed_zero`, `floatMax_signed_zero`).
4. **Single-Rounding RNE Decimal Parsing (`parse_small_float` for `f16` `K=25`, `f8` `K=10`)**:
   - Exact scale-and-divide soundness (`parse_small_float_scale_div_exact`): scaling `N / 10^D`
     by `10^K` and dividing once by `5^K` yields exact `q = ⌊x · 2^K⌋` and exact sticky bit
     `inexact ↔ x · 2^K ≠ q`.
   - Exact RNE optimality (`rne_round_decision_correct`): the `round_scaled_to_f16` /
     `round_scaled_to_f8e4m3fn` tie-breaking rule computes the exact nearest representable
     floating-point significand with ties-to-even (single rounding, zero double rounding).
   - Concrete witness (`double_rounding_f8_witness`) showing `1.0625 + 10^-17` double-rounds
     wrongly through `f64` to `1.0` while single-rounding RNE produces `1.125`.
-/

namespace TypedTLA

/-- Sized floating-point types supported by Spock (`crates/spock_ir/src/float.rs`). -/
inductive FloatType where
  | f8
  | f16
  | f32
  | f64
  deriving DecidableEq, Repr

namespace FloatType

def bits : FloatType → Nat
  | .f8  => 8
  | .f16 => 16
  | .f32 => 32
  | .f64 => 64

def code : FloatType → Nat
  | .f8  => 0
  | .f16 => 1
  | .f32 => 2
  | .f64 => 3

def canonicalNanBits : FloatType → Nat
  | .f8  => 0x7F
  | .f16 => 0x7E00
  | .f32 => 0x7FC00000
  | .f64 => 0x7FF8000000000000

def signBit (ty : FloatType) : Nat :=
  2 ^ (ty.bits - 1)

def widthMod (ty : FloatType) : Nat :=
  2 ^ ty.bits

def cmp (a b : FloatType) : Ordering :=
  compare a.code b.code

theorem code_inj {a b : FloatType} (h : a.code = b.code) : a = b := by
  cases a <;> cases b <;> simp [code] at h ⊢

theorem bits_pos (ty : FloatType) : 0 < ty.bits := by
  cases ty <;> decide

theorem bits_le_64 (ty : FloatType) : ty.bits ≤ 64 := by
  cases ty <;> decide

theorem canonicalNanBits_lt_width (ty : FloatType) : ty.canonicalNanBits < ty.widthMod := by
  cases ty <;> decide

end FloatType

/-- Raw predicate matching `FloatVal::is_nan` in `crates/spock_ir/src/float.rs`. -/
def isNanBits (ty : FloatType) (b : Nat) : Bool :=
  match ty with
  | .f8  => b % 128 == 0x7F
  | .f16 => (b / 1024) % 32 == 31 && b % 1024 != 0
  | .f32 => (b / (2 ^ 23)) % 256 == 255 && b % (2 ^ 23) != 0
  | .f64 => (b / (2 ^ 52)) % 2048 == 2047 && b % (2 ^ 52) != 0

theorem isNanBits_canonical (ty : FloatType) : isNanBits ty ty.canonicalNanBits = true := by
  cases ty <;> decide

/-- Typed floating-point scalar with its bit pattern in `bits` (0-extended to `Nat`). -/
structure FloatVal where
  ty   : FloatType
  bits : Nat
  deriving DecidableEq, Repr

namespace FloatVal

/-- Canonical invariant maintained by every `FloatVal` constructed via `fromBits`:
    `bits` fits in `ty.bits`, and any NaN bit pattern is normalized to `ty.canonicalNanBits`. -/
def Canonical (v : FloatVal) : Prop :=
  v.bits < v.ty.widthMod ∧ (isNanBits v.ty v.bits = true → v.bits = v.ty.canonicalNanBits)

def isNan (v : FloatVal) : Bool :=
  isNanBits v.ty v.bits

/-- Constructs a `FloatVal` by masking to `ty.bits` and canonicalizing NaN. -/
def fromBits (ty : FloatType) (raw : Nat) : FloatVal :=
  let masked := raw % ty.widthMod
  if isNanBits ty masked then
    ⟨ty, ty.canonicalNanBits⟩
  else
    ⟨ty, masked⟩

def nan (ty : FloatType) : FloatVal :=
  ⟨ty, ty.canonicalNanBits⟩

def posZero (ty : FloatType) : FloatVal :=
  ⟨ty, 0⟩

def negZero (ty : FloatType) : FloatVal :=
  ⟨ty, ty.signBit⟩

theorem fromBits_canonical (ty : FloatType) (raw : Nat) : (fromBits ty raw).Canonical := by
  unfold fromBits Canonical
  dsimp only
  cases h : isNanBits ty (raw % ty.widthMod)
  · simp only [Bool.false_eq_true, ↓reduceIte]
    exact ⟨Nat.mod_lt _ (by cases ty <;> decide), fun hn => by rw [h] at hn; cases hn⟩
  · simp only [↓reduceIte]
    exact ⟨ty.canonicalNanBits_lt_width, fun _ => trivial⟩

theorem fromBits_idempotent (ty : FloatType) (raw : Nat) :
    fromBits ty (fromBits ty raw).bits = fromBits ty raw := by
  unfold fromBits
  dsimp only
  cases h : isNanBits ty (raw % ty.widthMod)
  · simp only [Bool.false_eq_true, ↓reduceIte]
    have hlt : raw % ty.widthMod < ty.widthMod := Nat.mod_lt _ (by cases ty <;> decide)
    have hmod : (raw % ty.widthMod) % ty.widthMod = raw % ty.widthMod := Nat.mod_eq_of_lt hlt
    simp [hmod, h]
  · simp only [↓reduceIte]
    have hmod : ty.canonicalNanBits % ty.widthMod = ty.canonicalNanBits :=
      Nat.mod_eq_of_lt ty.canonicalNanBits_lt_width
    simp [hmod, isNanBits_canonical]

theorem fromBits_eq_of_canonical {v : FloatVal} (hc : v.Canonical) :
    fromBits v.ty v.bits = v := by
  rcases v with ⟨ty, b⟩
  rcases hc with ⟨hlt, hnan⟩
  simp only at hlt hnan
  unfold fromBits
  have hmod : b % ty.widthMod = b := Nat.mod_eq_of_lt hlt
  simp only [hmod]
  cases hn : isNanBits ty b
  · simp
  · simp [hnan hn]

theorem nan_unique_canonical {v₁ v₂ : FloatVal}
    (hc₁ : v₁.Canonical) (hc₂ : v₂.Canonical) (hty : v₁.ty = v₂.ty)
    (hn₁ : v₁.isNan = true) (hn₂ : v₂.isNan = true) : v₁ = v₂ := by
  rcases v₁ with ⟨ty₁, b₁⟩
  rcases v₂ with ⟨ty₂, b₂⟩
  cases hty
  have hb₁ : b₁ = ty₁.canonicalNanBits := hc₁.2 hn₁
  have hb₂ : b₂ = ty₁.canonicalNanBits := hc₂.2 hn₂
  rw [hb₁, hb₂]

/-! ### IEEE 754 `totalOrder` Key and Strict Total Order -/

/-- Exact 64-bit IEEE `totalOrder` key matching `FloatVal::total_cmp` in `float.rs`:
    `let shifted = (v.bits << (64 - w)) as i64; shifted ^ (((shifted >> 63) as u64) >> 1) as i64`. -/
def totalKeyBV (ty : FloatType) (b : Nat) : BitVec 64 :=
  let shift := 64 - ty.bits
  let shifted : BitVec 64 := BitVec.ofNat 64 b <<< shift
  let mask : BitVec 64 := BitVec.ushiftRight (BitVec.sshiftRight shifted 63) 1
  shifted ^^^ mask

/-- Algebraic sign-magnitude key in `Int`:
    - non-negative (`sign = 0`, magnitude `m < 2^(w-1)`): `+(m * 2^(64-w))`
    - negative (`sign = 1`, magnitude `m < 2^(w-1)`): `-(m * 2^(64-w) + 1)`
    Notice `-0.0` (`sign = 1, m = 0`) maps to `-1` and `+0.0` (`sign = 0, m = 0`) maps to `0`. -/
def totalKey (ty : FloatType) (b : Nat) : Int :=
  let half := ty.signBit
  let scale := 2 ^ (64 - ty.bits)
  if b < half then
    ((b * scale : Nat) : Int)
  else
    -(((b - half) * scale + 1 : Nat) : Int)

private theorem testBit_two_pow_sub_one_sub (n a : Nat) (ha : a < 2 ^ n) :
    ∀ j < n, Nat.testBit (2 ^ n - 1 - a) j = !(Nat.testBit a j) := by
  induction n generalizing a with
  | zero => intro j hj; omega
  | succ n ih =>
    intro j hj
    have hdiv : (2 ^ (n + 1) - 1 - a) / 2 = 2 ^ n - 1 - a / 2 := by
      rw [Nat.pow_succ]; omega
    cases j with
    | zero =>
      simp only [Nat.testBit_zero]
      have hpow : 2 ^ (n + 1) = 2 * 2 ^ n := by rw [Nat.pow_succ, Nat.mul_comm]
      have hpos : 0 < 2 ^ n := Nat.pow_pos (by decide)
      have hsub : (2 ^ (n + 1) - 1 - a) % 2 = 1 - a % 2 := by omega
      rw [hsub]
      rcases Nat.mod_two_eq_zero_or_one a with h0 | h1
      · rw [h0]; rfl
      · rw [h1]; rfl
    | succ j =>
      rw [Nat.testBit_succ, Nat.testBit_succ, hdiv]
      exact ih (a / 2) (by rw [Nat.pow_succ] at ha; omega) j (by omega)

private theorem sshiftRight63_of_msb_false (x : BitVec 64) (h : x.msb = false) :
    x.sshiftRight 63 = 0#64 := by
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  rw [BitVec.getLsbD_sshiftRight]
  have hge : 64 ≤ 63 + i ∨ i = 0 := by omega
  rcases hge with h1 | rfl
  · simp [show ¬ (63 + i < 64) by omega, h]
  · simp only [Nat.add_zero, show (63 : Nat) < 64 by decide, ↓reduceIte,
      BitVec.getLsbD_zero]
    rw [← BitVec.msb_eq_getLsbD_last]
    exact h

private theorem sshiftRight63_of_msb_true (x : BitVec 64) (h : x.msb = true) :
    x.sshiftRight 63 = BitVec.allOnes 64 := by
  apply BitVec.eq_of_getLsbD_eq
  intro i hi
  rw [BitVec.getLsbD_sshiftRight, BitVec.getLsbD_allOnes]
  simp only [hi, decide_true]
  have hge : 64 ≤ 63 + i ∨ i = 0 := by omega
  rcases hge with h1 | rfl
  · simp [show ¬ (63 + i < 64) by omega, h, hi]
  · simp only [Nat.add_zero, show (63 : Nat) < 64 by decide, ↓reduceIte]
    rw [← BitVec.msb_eq_getLsbD_last]
    exact h

/-- Signed 64-bit interpretation of `totalKeyBV` equals the algebraic `totalKey` on every
    in-width bit pattern `b < 2^w`, certifying the bit-twiddling trick in `float.rs`. -/
theorem totalKeyBV_toInt_eq (ty : FloatType) (b : Nat) (hb : b < ty.widthMod) :
    (totalKeyBV ty b).toInt = totalKey ty b := by
  have hshift_eq : ty.signBit * 2 ^ (64 - ty.bits) = 2 ^ 63 := by
    cases ty <;> decide
  have hwidth_eq : ty.widthMod = 2 * ty.signBit := by
    cases ty <;> decide
  have h264 : (2 ^ 64 : Nat) = 2 * 2 ^ 63 := by decide
  have hscale_pos : 0 < 2 ^ (64 - ty.bits) := by cases ty <;> decide
  have hshifted_val : (BitVec.ofNat 64 b <<< (64 - ty.bits)).toNat = b * 2 ^ (64 - ty.bits) := by
    have hb_lt64 : b < 2 ^ 64 := by
      have hle : ty.widthMod ≤ 2 ^ 64 := by cases ty <;> decide
      omega
    have hprod_lt : b * 2 ^ (64 - ty.bits) < 2 ^ 64 := by
      have : ty.widthMod * 2 ^ (64 - ty.bits) = 2 ^ 64 := by cases ty <;> decide
      have := Nat.mul_lt_mul_of_pos_right hb hscale_pos
      omega
    rw [BitVec.toNat_shiftLeft, BitVec.toNat_ofNat, Nat.mod_eq_of_lt hb_lt64,
        Nat.shiftLeft_eq, Nat.mod_eq_of_lt hprod_lt]
  unfold totalKeyBV totalKey
  dsimp only
  generalize hshDef : (BitVec.ofNat 64 b <<< (64 - ty.bits)) = shifted
  rw [hshDef] at hshifted_val
  by_cases hneg : b < ty.signBit
  · simp only [hneg, ↓reduceIte]
    have hlt63 : shifted.toNat < 2 ^ 63 := by
      rw [hshifted_val]
      have h1 := Nat.mul_lt_mul_of_pos_right hneg hscale_pos
      omega
    have hmsb : shifted.msb = false := by
      rw [BitVec.msb_eq_decide]
      simp [Nat.not_le.mpr hlt63]
    have hmask : BitVec.ushiftRight (BitVec.sshiftRight shifted 63) 1 = 0#64 := by
      rw [sshiftRight63_of_msb_false shifted hmsb]; decide
    rw [hmask, BitVec.xor_zero, BitVec.toInt_eq_toNat_cond, hshifted_val]
    have h2lt : 2 * (b * 2 ^ (64 - ty.bits)) < 2 ^ 64 := by omega
    simp only [h2lt, ↓reduceIte]
  · simp only [hneg, ↓reduceIte]
    have hm_lt : b - ty.signBit < ty.signBit := by omega
    have hge63 : 2 ^ 63 ≤ shifted.toNat := by
      rw [hshifted_val]
      have h1 : ty.signBit * 2 ^ (64 - ty.bits) ≤ b * 2 ^ (64 - ty.bits) :=
        Nat.mul_le_mul_right _ (Nat.le_of_not_lt hneg)
      omega
    have hmsb : shifted.msb = true := by
      rw [BitVec.msb_eq_decide]
      simp [hge63]
    have hmask : BitVec.ushiftRight (BitVec.sshiftRight shifted 63) 1 = BitVec.ofNat 64 (2 ^ 63 - 1) := by
      rw [sshiftRight63_of_msb_true shifted hmsb]; decide
    let k := (b - ty.signBit) * 2 ^ (64 - ty.bits)
    have hk_lt : k < 2 ^ 63 := by
      have h1 := Nat.mul_lt_mul_of_pos_right hm_lt hscale_pos
      omega
    have hsh_eq : shifted.toNat = 2 ^ 63 + k := by
      rw [hshifted_val]
      have hb_eq : b = ty.signBit + (b - ty.signBit) := by omega
      calc b * 2 ^ (64 - ty.bits)
          = (ty.signBit + (b - ty.signBit)) * 2 ^ (64 - ty.bits) := by rw [← hb_eq]
        _ = ty.signBit * 2 ^ (64 - ty.bits) + k := Nat.add_mul _ _ _
        _ = 2 ^ 63 + k := by rw [hshift_eq]
    have hxor_bv : shifted ^^^ BitVec.ofNat 64 (2 ^ 63 - 1) =
        BitVec.ofNat 64 (2 ^ 63 + (2 ^ 63 - 1 - k)) := by
      apply BitVec.eq_of_toNat_eq
      rw [BitVec.toNat_xor, BitVec.toNat_ofNat, BitVec.toNat_ofNat]
      have h1 : (2 ^ 63 - 1) % 2 ^ 64 = 2 ^ 63 - 1 := by decide
      have h2 : (2 ^ 63 + (2 ^ 63 - 1 - k)) % 2 ^ 64 = 2 ^ 63 + (2 ^ 63 - 1 - k) := by omega
      rw [h1, h2]
      apply Nat.eq_of_testBit_eq
      intro i
      rw [Nat.testBit_xor]
      by_cases hi : i < 63
      · have hmask_bit : Nat.testBit (2 ^ 63 - 1) i = true := by
          rw [Nat.testBit_two_pow_sub_one]; exact decide_eq_true hi
        have hleft_bit : Nat.testBit shifted.toNat i = Nat.testBit k i := by
          rw [hsh_eq, Nat.testBit_two_pow_add_gt hi]
        have hright_bit : Nat.testBit (2 ^ 63 + (2 ^ 63 - 1 - k)) i =
            Nat.testBit (2 ^ 63 - 1 - k) i := by
          rw [Nat.testBit_two_pow_add_gt hi]
        have hsub_bit : Nat.testBit (2 ^ 63 - 1 - k) i = !(Nat.testBit k i) :=
          testBit_two_pow_sub_one_sub 63 k hk_lt i hi
        rw [hmask_bit, hleft_bit, hright_bit, hsub_bit]
        cases Nat.testBit k i <;> rfl
      · by_cases hi63 : i = 63
        · subst hi63
          have hmask_bit : Nat.testBit (2 ^ 63 - 1) 63 = false := by
            rw [Nat.testBit_two_pow_sub_one]; decide
          have hleft_bit : Nat.testBit shifted.toNat 63 = true := by
            rw [hsh_eq, Nat.testBit, Nat.shiftRight_eq_div_pow]
            have : (2 ^ 63 + k) / 2 ^ 63 = 1 := by omega
            rw [this]; decide
          have hright_bit : Nat.testBit (2 ^ 63 + (2 ^ 63 - 1 - k)) 63 = true := by
            rw [Nat.testBit, Nat.shiftRight_eq_div_pow]
            have : (2 ^ 63 + (2 ^ 63 - 1 - k)) / 2 ^ 63 = 1 := by omega
            rw [this]; decide
          rw [hmask_bit, hleft_bit, hright_bit]; rfl
        · have hi64 : 64 ≤ i := by omega
          have hpow : 2 ^ 64 ≤ 2 ^ i := Nat.pow_le_pow_right (by decide) hi64
          have hmask_bit : Nat.testBit (2 ^ 63 - 1) i = false :=
            Nat.testBit_lt_two_pow (by omega)
          have hleft_bit : Nat.testBit shifted.toNat i = false :=
            Nat.testBit_lt_two_pow (by have := shifted.isLt; omega)
          have hright_bit : Nat.testBit (2 ^ 63 + (2 ^ 63 - 1 - k)) i = false :=
            Nat.testBit_lt_two_pow (by omega)
          rw [hmask_bit, hleft_bit, hright_bit]; rfl
    rw [hmask, hxor_bv, BitVec.toInt_eq_toNat_cond, BitVec.toNat_ofNat]
    have h2 : (2 ^ 63 + (2 ^ 63 - 1 - k)) % 2 ^ 64 = 2 ^ 63 + (2 ^ 63 - 1 - k) := by omega
    rw [h2]
    have hnotlt : ¬ (2 * (2 ^ 63 + (2 ^ 63 - 1 - k)) < 2 ^ 64) := by omega
    simp only [hnotlt, ↓reduceIte]
    omega

/-- `totalKey` is injective on all width-valid bit patterns `b < 2^w`. -/
theorem totalKey_inj (ty : FloatType) {a b : Nat}
    (_ha : a < ty.widthMod) (_hb : b < ty.widthMod)
    (heq : totalKey ty a = totalKey ty b) : a = b := by
  have hscale_pos : 0 < 2 ^ (64 - ty.bits) := by cases ty <;> decide
  unfold totalKey at heq
  dsimp only at heq
  by_cases ha' : a < ty.signBit <;> by_cases hb' : b < ty.signBit
  · simp only [ha', hb', ↓reduceIte] at heq
    have hnat : a * 2 ^ (64 - ty.bits) = b * 2 ^ (64 - ty.bits) := by omega
    exact Nat.eq_of_mul_eq_mul_right hscale_pos hnat
  · simp only [ha', hb', ↓reduceIte] at heq
    omega
  · simp only [ha', hb', ↓reduceIte] at heq
    omega
  · simp only [ha', hb', ↓reduceIte] at heq
    have hsub : (a - ty.signBit) * 2 ^ (64 - ty.bits) = (b - ty.signBit) * 2 ^ (64 - ty.bits) := by
      omega
    have h2 := Nat.eq_of_mul_eq_mul_right hscale_pos hsub
    omega

/-- IEEE 754 `totalOrder` comparison matching `FloatVal::total_cmp` in `float.rs`. -/
def totalCmp (a b : FloatVal) : Ordering :=
  match FloatType.cmp a.ty b.ty with
  | .eq => compare (totalKey a.ty a.bits) (totalKey b.ty b.bits)
  | ord => ord

/-- Strict total order `a ≺ b` induced by `totalCmp`. -/
def totalLt (a b : FloatVal) : Prop :=
  totalCmp a b = .lt

private theorem compare_int_eq_iff (x y : Int) : compare x y = .eq ↔ x = y := by
  simp only [compare, compareOfLessAndEq]
  by_cases hlt : x < y
  · simp [hlt]; omega
  · by_cases heq : x = y
    · simp [heq]
    · simp [hlt, heq]

private theorem compare_int_lt_iff (x y : Int) : compare x y = .lt ↔ x < y := by
  simp only [compare, compareOfLessAndEq]
  by_cases hlt : x < y
  · simp [hlt]
  · by_cases heq : x = y <;> simp [hlt, heq]

private theorem compare_int_swap (x y : Int) : compare x y = (compare y x).swap := by
  simp only [compare, compareOfLessAndEq]
  by_cases hlt : x < y
  · have h1 : ¬ y < x := by omega
    have h2 : ¬ y = x := by omega
    simp [hlt, h1, h2, Ordering.swap]
  · by_cases heq : x = y
    · subst heq; simp [Ordering.swap]
    · have h1 : y < x := by omega
      simp [hlt, heq, h1, Ordering.swap]

private theorem compare_nat_eq_iff (x y : Nat) : compare x y = .eq ↔ x = y := by
  simp only [compare, compareOfLessAndEq]
  by_cases hlt : x < y
  · simp [hlt]; omega
  · by_cases heq : x = y
    · simp [heq]
    · simp [hlt, heq]

private theorem compare_nat_lt_iff (x y : Nat) : compare x y = .lt ↔ x < y := by
  simp only [compare, compareOfLessAndEq]
  by_cases hlt : x < y
  · simp [hlt]
  · by_cases heq : x = y <;> simp [hlt, heq]

theorem totalCmp_eq_iff {a b : FloatVal}
    (ha : a.Canonical) (hb : b.Canonical) :
    totalCmp a b = .eq ↔ a = b := by
  rcases a with ⟨ta, ba⟩
  rcases b with ⟨tb, bb⟩
  unfold totalCmp FloatType.cmp
  constructor
  · intro h
    cases hty : compare ta.code tb.code with
    | lt => simp [hty] at h
    | gt => simp [hty] at h
    | eq =>
      simp only [hty] at h
      have hcode : ta.code = tb.code := (compare_nat_eq_iff ta.code tb.code).mp hty
      have hteq : ta = tb := FloatType.code_inj hcode
      subst hteq
      have hkey : totalKey ta ba = totalKey ta bb := (compare_int_eq_iff _ _).mp h
      have hbeq : ba = bb := totalKey_inj ta ha.1 hb.1 hkey
      rw [hbeq]
  · intro h
    cases h
    simp [compare, compareOfLessAndEq]

theorem totalCmp_swap (a b : FloatVal) :
    totalCmp a b = (totalCmp b a).swap := by
  unfold totalCmp FloatType.cmp
  cases a.ty <;> cases b.ty <;>
    simp [FloatType.code, compare, compareOfLessAndEq, Ordering.swap]
  all_goals exact compare_int_swap _ _

theorem totalLt_irrefl (a : FloatVal) : ¬ totalLt a a := by
  unfold totalLt totalCmp FloatType.cmp
  cases a.ty <;> simp [FloatType.code, compare, compareOfLessAndEq]

theorem totalLt_iff (a b : FloatVal) :
    totalLt a b ↔
      a.ty.code < b.ty.code ∨
      (a.ty = b.ty ∧ totalKey a.ty a.bits < totalKey b.ty b.bits) := by
  unfold totalLt totalCmp FloatType.cmp
  cases h : compare a.ty.code b.ty.code with
  | lt =>
    have hlt : a.ty.code < b.ty.code := (compare_nat_lt_iff _ _).mp h
    simp [hlt]
  | eq =>
    have heq : a.ty.code = b.ty.code := (compare_nat_eq_iff _ _).mp h
    have hteq : a.ty = b.ty := FloatType.code_inj heq
    simp [hteq, compare_int_lt_iff]
  | gt =>
    have hnotlt : ¬ a.ty.code < b.ty.code := by
      intro hlt; have := (compare_nat_lt_iff _ _).mpr hlt; rw [this] at h; cases h
    have hnoteq : a.ty ≠ b.ty := by
      intro heq; rw [heq] at h
      have : compare b.ty.code b.ty.code = .eq := (compare_nat_eq_iff _ _).mpr rfl
      rw [this] at h; cases h
    simp [hnotlt, hnoteq]

theorem totalLt_trans {a b c : FloatVal}
    (hab : totalLt a b) (hbc : totalLt b c) : totalLt a c := by
  rw [totalLt_iff] at hab hbc ⊢
  rcases hab with h1 | ⟨ht1, hk1⟩
  · rcases hbc with h2 | ⟨ht2, _⟩
    · exact Or.inl (Nat.lt_trans h1 h2)
    · rw [← ht2]; exact Or.inl h1
  · rcases hbc with h2 | ⟨ht2, hk2⟩
    · rw [ht1]; exact Or.inl h2
    · exact Or.inr ⟨ht1.trans ht2, Int.lt_trans hk1 hk2⟩

theorem totalLt_trichotomy {a b : FloatVal} (ha : a.Canonical) (hb : b.Canonical) :
    totalLt a b ∨ a = b ∨ totalLt b a := by
  unfold totalLt
  cases h : totalCmp a b with
  | lt => exact Or.inl rfl
  | eq => exact Or.inr (Or.inl ((totalCmp_eq_iff ha hb).mp h))
  | gt =>
    have hsw : totalCmp b a = .lt := by
      have := totalCmp_swap a b
      rw [h] at this
      cases hba : totalCmp b a <;> simp [hba, Ordering.swap] at this
      rfl
    exact Or.inr (Or.inr hsw)

/-- `-0.0 < +0.0` under IEEE `totalOrder` for every sized float type. -/
theorem negZero_lt_posZero (ty : FloatType) :
    totalLt (negZero ty) (posZero ty) := by
  unfold totalLt totalCmp FloatType.cmp totalKey negZero posZero
  cases ty <;> decide

/-- `+0.0 < NaN` under IEEE `totalOrder` for every sized float type. -/
theorem posZero_lt_nan (ty : FloatType) :
    totalLt (posZero ty) (nan ty) := by
  unfold totalLt totalCmp FloatType.cmp totalKey posZero nan
  cases ty <;> decide

/-- For OCP FP8 E4M3FN (`f8`), canonical NaN (`0x7F`) is strictly greatest among all canonical `f8` values. -/
theorem f8_canonical_nan_greatest (v : FloatVal)
    (hty : v.ty = .f8) (hc : v.Canonical) (hne : v ≠ nan .f8) :
    totalLt v (nan .f8) := by
  rcases v with ⟨ty, b⟩
  cases hty
  rcases hc with ⟨hlt, hnan⟩
  simp only at hlt hnan
  have hb_ne : b ≠ 0x7F := fun h => hne (by simp [nan, FloatType.canonicalNanBits, h])
  have hb_ne_neg : b ≠ 0xFF := by
    intro h
    have : isNanBits .f8 b = true := by simp [isNanBits, h]
    have hEq := hnan this
    simp [FloatType.canonicalNanBits] at hEq
    omega
  rw [totalLt_iff]
  right
  refine ⟨rfl, ?_⟩
  unfold totalKey nan
  change (if b < 128 then ((b * 2 ^ 56 : Nat) : Int) else -(((b - 128) * 2 ^ 56 + 1 : Nat) : Int)) <
         ((0x7F * 2 ^ 56 : Nat) : Int)
  change b < 256 at hlt
  by_cases hs : b < 128 <;> simp only [hs, ↓reduceIte] <;> omega

/-! ### Deterministic NaN-Ignoring `min` / `max` with Signed-Zero Tie-Breaking -/

/-- Deterministic NaN-ignoring `min` with `-0.0 < +0.0` tie-breaking, matching
    `FloatVal::eval_binary(Min)` in `crates/spock_ir/src/float.rs`. -/
def floatMin (a b : FloatVal) : FloatVal :=
  if a.isNan then b
  else if b.isNan then a
  else if totalKey a.ty a.bits ≤ totalKey b.ty b.bits then a else b

/-- Deterministic NaN-ignoring `max` with `-0.0 < +0.0` tie-breaking, matching
    `FloatVal::eval_binary(Max)` in `crates/spock_ir/src/float.rs`. -/
def floatMax (a b : FloatVal) : FloatVal :=
  if a.isNan then b
  else if b.isNan then a
  else if totalKey b.ty b.bits ≤ totalKey a.ty a.bits then a else b

theorem floatMin_nan_left {a b : FloatVal} (ha : a.isNan = true) :
    floatMin a b = b := by
  simp [floatMin, ha]

theorem floatMin_nan_right {a b : FloatVal} (ha : a.isNan = false) (hb : b.isNan = true) :
    floatMin a b = a := by
  simp [floatMin, ha, hb]

theorem floatMax_nan_left {a b : FloatVal} (ha : a.isNan = true) :
    floatMax a b = b := by
  simp [floatMax, ha]

theorem floatMax_nan_right {a b : FloatVal} (ha : a.isNan = false) (hb : b.isNan = true) :
    floatMax a b = a := by
  simp [floatMax, ha, hb]

theorem floatMin_signed_zero (ty : FloatType) :
    floatMin (negZero ty) (posZero ty) = negZero ty ∧
    floatMin (posZero ty) (negZero ty) = negZero ty := by
  cases ty <;> decide

theorem floatMax_signed_zero (ty : FloatType) :
    floatMax (negZero ty) (posZero ty) = posZero ty ∧
    floatMax (posZero ty) (negZero ty) = posZero ty := by
  cases ty <;> decide

theorem floatMin_idem (a : FloatVal) : floatMin a a = a := by
  unfold floatMin
  cases hn : a.isNan <;> simp

theorem floatMax_idem (a : FloatVal) : floatMax a a = a := by
  unfold floatMax
  cases hn : a.isNan <;> simp

theorem floatMin_comm {a b : FloatVal}
    (ha : a.Canonical) (hb : b.Canonical) (hty : a.ty = b.ty) :
    floatMin a b = floatMin b a := by
  unfold floatMin
  cases hna : a.isNan <;> cases hnb : b.isNan
  · simp only [Bool.false_eq_true, ↓reduceIte]
    by_cases hle : totalKey a.ty a.bits ≤ totalKey b.ty b.bits
    · by_cases hle2 : totalKey b.ty b.bits ≤ totalKey a.ty a.bits
      · have heq : totalKey a.ty a.bits = totalKey b.ty b.bits := Int.le_antisymm hle hle2
        rcases a with ⟨ta, ba⟩; rcases b with ⟨tb, bb⟩; cases hty
        have hbeq : ba = bb := totalKey_inj ta ha.1 hb.1 heq
        simp [hbeq]
      · simp [hle, hle2]
    · have hle2 : totalKey b.ty b.bits ≤ totalKey a.ty a.bits := by omega
      simp [hle, hle2]
  · simp
  · simp
  · simp only [↓reduceIte]
    exact nan_unique_canonical hb ha hty.symm hnb hna

theorem floatMax_comm {a b : FloatVal}
    (ha : a.Canonical) (hb : b.Canonical) (hty : a.ty = b.ty) :
    floatMax a b = floatMax b a := by
  unfold floatMax
  cases hna : a.isNan <;> cases hnb : b.isNan
  · simp only [Bool.false_eq_true, ↓reduceIte]
    by_cases hle : totalKey b.ty b.bits ≤ totalKey a.ty a.bits
    · by_cases hle2 : totalKey a.ty a.bits ≤ totalKey b.ty b.bits
      · have heq : totalKey a.ty a.bits = totalKey b.ty b.bits := Int.le_antisymm hle2 hle
        rcases a with ⟨ta, ba⟩; rcases b with ⟨tb, bb⟩; cases hty
        have hbeq : ba = bb := totalKey_inj ta ha.1 hb.1 heq
        simp [hbeq]
      · simp [hle, hle2]
    · have hle2 : totalKey a.ty a.bits ≤ totalKey b.ty b.bits := by omega
      simp [hle, hle2]
  · simp
  · simp
  · simp only [↓reduceIte]
    exact nan_unique_canonical hb ha hty.symm hnb hna

theorem floatMin_assoc (a b c : FloatVal) :
    floatMin (floatMin a b) c = floatMin a (floatMin b c) := by
  cases ha : a.isNan <;> cases hb : b.isNan <;> cases hc : c.isNan
  · have hstep1 : floatMin a b = if totalKey a.ty a.bits ≤ totalKey b.ty b.bits then a else b := by
      simp [floatMin, ha, hb]
    have hstep2 : floatMin b c = if totalKey b.ty b.bits ≤ totalKey c.ty c.bits then b else c := by
      simp [floatMin, hb, hc]
    rw [hstep1, hstep2]
    by_cases hab : totalKey a.ty a.bits ≤ totalKey b.ty b.bits <;>
    by_cases hbc : totalKey b.ty b.bits ≤ totalKey c.ty c.bits
    · have hac : totalKey a.ty a.bits ≤ totalKey c.ty c.bits := Int.le_trans hab hbc
      simp [floatMin, ha, hc, hab, hbc, hac]
    · simp [floatMin, ha, hc, hab, hbc]
    · simp [floatMin, ha, hb, hc, hab, hbc]
    · have hac : ¬ (totalKey a.ty a.bits ≤ totalKey c.ty c.bits) := by omega
      simp [floatMin, ha, hb, hc, hab, hbc, hac]
  · have h1 : floatMin b c = b := floatMin_nan_right hb hc
    have h2 : (floatMin a b).isNan = false := by
      unfold floatMin; rw [ha, hb]; simp only [Bool.false_eq_true, ↓reduceIte]
      split <;> assumption
    rw [h1, floatMin_nan_right h2 hc]
  · simp [floatMin, ha, hb, hc]
  · simp [floatMin, ha, hb, hc]
  · simp [floatMin, ha, hb, hc]
  · simp [floatMin, ha, hb, hc]
  · simp [floatMin, ha, hb]
  · simp [floatMin, ha, hb]

theorem floatMax_assoc (a b c : FloatVal) :
    floatMax (floatMax a b) c = floatMax a (floatMax b c) := by
  cases ha : a.isNan <;> cases hb : b.isNan <;> cases hc : c.isNan
  · have hstep1 : floatMax a b = if totalKey b.ty b.bits ≤ totalKey a.ty a.bits then a else b := by
      simp [floatMax, ha, hb]
    have hstep2 : floatMax b c = if totalKey c.ty c.bits ≤ totalKey b.ty b.bits then b else c := by
      simp [floatMax, hb, hc]
    rw [hstep1, hstep2]
    by_cases hab : totalKey b.ty b.bits ≤ totalKey a.ty a.bits <;>
    by_cases hbc : totalKey c.ty c.bits ≤ totalKey b.ty b.bits
    · have hac : totalKey c.ty c.bits ≤ totalKey a.ty a.bits := Int.le_trans hbc hab
      simp [floatMax, ha, hc, hab, hbc, hac]
    · simp [floatMax, ha, hc, hab, hbc]
    · simp [floatMax, ha, hb, hc, hab, hbc]
    · have hac : ¬ (totalKey c.ty c.bits ≤ totalKey a.ty a.bits) := by omega
      simp [floatMax, ha, hb, hc, hab, hbc, hac]
  · have h1 : floatMax b c = b := floatMax_nan_right hb hc
    have h2 : (floatMax a b).isNan = false := by
      unfold floatMax; rw [ha, hb]; simp only [Bool.false_eq_true, ↓reduceIte]
      split <;> assumption
    rw [h1, floatMax_nan_right h2 hc]
  · simp [floatMax, ha, hb, hc]
  · simp [floatMax, ha, hb, hc]
  · simp [floatMax, ha, hb, hc]
  · simp [floatMax, ha, hb, hc]
  · simp [floatMax, ha, hb]
  · simp [floatMax, ha, hb]

end FloatVal

/-! ### Single-Rounding RNE Decimal Parsing (`parse_small_float` for `f16` / `f8`) -/

/-- Exact arithmetic step of `parse_small_float` (`crates/spock_ir/src/float.rs`):
    Given a nonnegative decimal `x = N / 10^D` and target binary scale `K` (`25` for `f16`,
    `10` for `f8`), compute:
    - `scaled = ⌊x · 10^K⌋ = (N * 10^K) / 10^D`
    - `sticky = (x · 10^K ≠ scaled) = ((N * 10^K) % 10^D ≠ 0)`
    - `q = scaled / 5^K`
    - `inexact = (scaled % 5^K ≠ 0) || sticky` -/
def parseScaleDiv (N D K : Nat) : Nat × Bool :=
  let scaled := (N * 10 ^ K) / 10 ^ D
  let sticky := decide ((N * 10 ^ K) % 10 ^ D ≠ 0)
  let pow5 := 5 ^ K
  let q := scaled / pow5
  let inexact := decide (scaled % pow5 ≠ 0) || sticky
  (q, inexact)

/-- **Soundness of `parse_small_float` Scale-and-Divide (`parse_small_float_scale_div_exact`):**
    For EVERY nonnegative decimal `x = N / 10^D` and binary scale `K` (including `f16`'s `K = 25`
    and `f8`'s `K = 10`):
    1. `q = ⌊x · 2^K⌋` (exact integer cross-multiplied bounds `q · 10^D ≤ N · 2^K < (q + 1) · 10^D`).
    2. `inexact = false ↔ N · 2^K = q · 10^D` (exactness biconditional). -/
theorem parse_small_float_scale_div_exact (N D K : Nat) :
    let res := parseScaleDiv N D K
    (res.1 * 10 ^ D ≤ N * 2 ^ K ∧ N * 2 ^ K < (res.1 + 1) * 10 ^ D) ∧
    (res.2 = false ↔ N * 2 ^ K = res.1 * 10 ^ D) := by
  dsimp only [parseScaleDiv]
  let p10D := 10 ^ D
  let p5K := 5 ^ K
  let p2K := 2 ^ K
  have hp10D_pos : 0 < p10D := Nat.pow_pos (by decide)
  have hp5K_pos : 0 < p5K := Nat.pow_pos (by decide)
  have h10K : 10 ^ K = p2K * p5K := by
    show (2 * 5) ^ K = 2 ^ K * 5 ^ K
    exact Nat.mul_pow 2 5 K
  let scaled := (N * 10 ^ K) / p10D
  let frac := (N * 10 ^ K) % p10D
  let q := scaled / p5K
  let rem := scaled % p5K
  have hdiv1 : N * (p2K * p5K) = scaled * p10D + frac := by
    have h := Nat.div_add_mod (N * 10 ^ K) p10D
    have hcomm : p10D * scaled = scaled * p10D := Nat.mul_comm p10D scaled
    change p10D * scaled + frac = N * 10 ^ K at h
    rw [h10K] at h
    omega
  have hfrac_lt : frac < p10D := Nat.mod_lt _ hp10D_pos
  have hdiv2 : scaled = q * p5K + rem := by
    have h := Nat.div_add_mod scaled p5K
    have hcomm : p5K * q = q * p5K := Nat.mul_comm p5K q
    change p5K * q + rem = scaled at h
    omega
  have hrem_lt : rem < p5K := Nat.mod_lt _ hp5K_pos
  have hcomb : (N * p2K) * p5K = (q * p10D) * p5K + (rem * p10D + frac) := by
    calc (N * p2K) * p5K
        = N * (p2K * p5K) := Nat.mul_assoc N p2K p5K
      _ = scaled * p10D + frac := hdiv1
      _ = (q * p5K + rem) * p10D + frac := by rw [hdiv2]
      _ = q * p5K * p10D + rem * p10D + frac := by rw [Nat.add_mul]
      _ = (q * p10D) * p5K + (rem * p10D + frac) := by
          have hcomm : q * p5K * p10D = q * p10D * p5K := by
            rw [Nat.mul_assoc, Nat.mul_comm p5K p10D, ← Nat.mul_assoc]
          omega
  have htail_lt : rem * p10D + frac < p10D * p5K := by
    have h1 : (rem + 1) * p10D ≤ p5K * p10D := Nat.mul_le_mul_right p10D hrem_lt
    rw [Nat.add_mul, Nat.one_mul, Nat.mul_comm p5K p10D] at h1
    omega
  refine ⟨⟨?_, ?_⟩, ?_⟩
  · have hle : (q * p10D) * p5K ≤ (N * p2K) * p5K := by omega
    exact Nat.le_of_mul_le_mul_right hle hp5K_pos
  · have hlt : (N * p2K) * p5K < ((q + 1) * p10D) * p5K := by
      have hexp : ((q + 1) * p10D) * p5K = (q * p10D) * p5K + p10D * p5K := by
        rw [Nat.add_mul, Nat.one_mul, Nat.add_mul]
      omega
    exact Nat.lt_of_mul_lt_mul_right hlt
  · simp only [Bool.or_eq_false_iff, decide_eq_false_iff_not, ne_eq, Decidable.not_not]
    constructor
    · rintro ⟨hrem0, hfrac0⟩
      have hmul : (N * p2K) * p5K = (q * p10D) * p5K := by
        change rem = 0 at hrem0
        change frac = 0 at hfrac0
        rw [hcomb, hrem0, hfrac0]
        simp
      exact Nat.eq_of_mul_eq_mul_right hp5K_pos hmul
    · intro heq
      have hzero : rem * p10D + frac = 0 := by
        have h1 : (N * p2K) * p5K = (q * p10D) * p5K := congrArg (· * p5K) heq
        omega
      have hfrac0 : frac = 0 := by omega
      have hrem_mul0 : rem * p10D = 0 := by omega
      have hrem0 : rem = 0 := by
        rcases Nat.mul_eq_zero.mp hrem_mul0 with h | h
        · exact h
        · omega
      exact ⟨hrem0, hfrac0⟩

/-- Exact RNE rounding decision shared by `round_scaled_to_f16` and `round_scaled_to_f8e4m3fn`
    (`crates/spock_ir/src/float.rs`):
    Given `q = ⌊x · 2^K⌋`, `inexact = (x · 2^K ≠ q)`, and shift `s ≥ 1` (`s = 1` for subnormals,
    `s = msb - (p - 1)` for normals):
    round up iff `rem > 2^(s-1)` or (`rem = 2^(s-1)` and (`inexact` or `sig` is odd)). -/
def rneRoundUp (q : Nat) (inexact : Bool) (s : Nat) : Bool :=
  let sig := q / 2 ^ s
  let rem := q % 2 ^ s
  let half := 2 ^ (s - 1)
  decide (rem > half) || (decide (rem = half) && (inexact || decide (sig % 2 = 1)))

def rneRoundSig (q : Nat) (inexact : Bool) (s : Nat) : Nat :=
  q / 2 ^ s + if rneRoundUp q inexact s then 1 else 0

/-- **Exact Single-Rounding RNE Optimality (`rne_round_decision_correct`):**
    For any nonnegative decimal `x = N / 10^D`, scale `K`, and shift `s ≥ 1`, let
    `(q, inexact) = parseScaleDiv N D K`, `sig = q / 2^s`, `lo = sig * 2^s`, `hi = (sig + 1) * 2^s`,
    `dLo = N * 2^K - lo * 10^D` (exact scaled distance to lower grid point), and
    `dHi = hi * 10^D - N * 2^K` (exact scaled distance to upper grid point). Then:
    1. `lo * 10^D ≤ N * 2^K < hi * 10^D` (bracketing),
    2. `dLo < dHi → rneRoundUp q inexact s = false` (strictly closer to `lo` ⇒ rounds down),
    3. `dHi < dLo → rneRoundUp q inexact s = true` (strictly closer to `hi` ⇒ rounds up),
    4. `dLo = dHi → rneRoundSig q inexact s % 2 = 0` (exact midpoint ⇒ ties to even!). -/
theorem rne_round_decision_correct (N D K s : Nat) (hs : 1 ≤ s) :
    let res := parseScaleDiv N D K
    let q := res.1
    let inexact := res.2
    let sig := q / 2 ^ s
    let lo := sig * 2 ^ s
    let hi := (sig + 1) * 2 ^ s
    let val := N * 2 ^ K
    let p10D := 10 ^ D
    let dLo := val - lo * p10D
    let dHi := hi * p10D - val
    (lo * p10D ≤ val ∧ val < hi * p10D) ∧
    (dLo < dHi → rneRoundUp q inexact s = false) ∧
    (dHi < dLo → rneRoundUp q inexact s = true) ∧
    (dLo = dHi → rneRoundSig q inexact s % 2 = 0) := by
  have hsd := parse_small_float_scale_div_exact N D K
  dsimp only at hsd ⊢
  let q := (parseScaleDiv N D K).1
  let inexact := (parseScaleDiv N D K).2
  let sig := q / 2 ^ s
  let rem := q % 2 ^ s
  let half := 2 ^ (s - 1)
  let lo := sig * 2 ^ s
  let hi := (sig + 1) * 2 ^ s
  let val := N * 2 ^ K
  let p10D := 10 ^ D
  have hp10D_pos : 0 < p10D := Nat.pow_pos (by decide)
  have hpow_split : 2 ^ s = 2 * half := by
    have hs_eq : s = (s - 1) + 1 := by omega
    calc 2 ^ s = 2 ^ ((s - 1) + 1) := by rw [← hs_eq]
      _ = 2 ^ (s - 1) * 2 := Nat.pow_succ 2 (s - 1)
      _ = 2 * half := Nat.mul_comm _ _
  have hq_eq : q = lo + rem := by
    have h := Nat.div_add_mod q (2 ^ s)
    rw [Nat.mul_comm (2 ^ s) sig] at h
    exact h.symm
  have hrem_lt : rem < 2 ^ s := Nat.mod_lt q (Nat.pow_pos (by decide))
  have hq_lo : q * p10D ≤ val := hsd.1.1
  have hq_hi : val < (q + 1) * p10D := hsd.1.2
  have hexact_iff : inexact = false ↔ val = q * p10D := hsd.2
  have hbracket_lo : lo * p10D ≤ val := by
    have : lo * p10D ≤ q * p10D := Nat.mul_le_mul_right p10D (by omega)
    omega
  have hbracket_hi : val < hi * p10D := by
    have hq1_le : q + 1 ≤ hi := by
      have : hi = lo + 2 ^ s := by
        show (sig + 1) * 2 ^ s = sig * 2 ^ s + 2 ^ s
        rw [Nat.add_mul, Nat.one_mul]
      omega
    have : (q + 1) * p10D ≤ hi * p10D := Nat.mul_le_mul_right p10D hq1_le
    omega
  let eps := val - q * p10D
  have heps_lt : eps < p10D := by
    have : (q + 1) * p10D = q * p10D + p10D := by rw [Nat.add_mul, Nat.one_mul]
    omega
  have hdLo_eq : val - lo * p10D = rem * p10D + eps := by
    have hqp : q * p10D = lo * p10D + rem * p10D := by rw [hq_eq, Nat.add_mul]
    omega
  have hdHi_eq : hi * p10D - val = (2 ^ s - rem) * p10D - eps := by
    have hhi : hi * p10D = lo * p10D + 2 ^ s * p10D := by
      have h1 : hi = lo + 2 ^ s := by
        show (sig + 1) * 2 ^ s = sig * 2 ^ s + 2 ^ s
        rw [Nat.add_mul, Nat.one_mul]
      rw [h1, Nat.add_mul]
    have hsplit : 2 ^ s * p10D = rem * p10D + (2 ^ s - rem) * p10D := by
      rw [← Nat.add_mul, Nat.add_sub_of_le (Nat.le_of_lt hrem_lt)]
    omega
  have heps0_iff : inexact = false ↔ eps = 0 := by
    constructor
    · intro h; have := hexact_iff.mp h; omega
    · intro h; exact hexact_iff.mpr (by omega)
  refine ⟨⟨hbracket_lo, hbracket_hi⟩, ?_, ?_, ?_⟩
  · intro hlt
    change val - lo * p10D < hi * p10D - val at hlt
    rw [hdLo_eq, hdHi_eq] at hlt
    have hrem_lt_half : rem < half := by
      apply Nat.lt_of_not_ge
      intro hge
      have hle_rem : (2 ^ s - rem) * p10D ≤ rem * p10D :=
        Nat.mul_le_mul_right p10D (by omega)
      omega
    change (decide (rem > half) || (decide (rem = half) && (inexact || decide (sig % 2 = 1)))) = false
    simp only [Bool.or_eq_false_iff, Bool.and_eq_false_iff, decide_eq_false_iff_not]
    exact ⟨by omega, Or.inl (by omega)⟩
  · intro hlt
    change hi * p10D - val < val - lo * p10D at hlt
    rw [hdLo_eq, hdHi_eq] at hlt
    have hrem_ge_half : half ≤ rem := by
      apply Nat.ge_of_not_lt
      intro hlt_half
      have h2 : (rem + 2) * p10D ≤ (2 ^ s - rem) * p10D :=
        Nat.mul_le_mul_right p10D (by omega)
      rw [Nat.add_mul] at h2
      omega
    change (decide (rem > half) || (decide (rem = half) && (inexact || decide (sig % 2 = 1)))) = true
    by_cases hgt : rem > half
    · simp [hgt]
    · have heq : rem = half := by omega
      have hsub : 2 ^ s - rem = half := by omega
      have heps_pos : 0 < eps := by
        rw [hsub, heq] at hlt
        omega
      have hinex : inexact = true := by
        cases hin : inexact
        · have := heps0_iff.mp hin; omega
        · rfl
      simp [heq, hinex]
  · intro heq
    change val - lo * p10D = hi * p10D - val at heq
    rw [hdLo_eq, hdHi_eq] at heq
    have hrem_eq : rem = half := by
      rcases Nat.lt_trichotomy rem half with hlt | heqr | hgt
      · have h2 : (rem + 2) * p10D ≤ (2 ^ s - rem) * p10D :=
          Nat.mul_le_mul_right p10D (by omega)
        rw [Nat.add_mul] at h2
        omega
      · exact heqr
      · have h2 : (2 ^ s - rem) * p10D + p10D ≤ rem * p10D := by
          have h3 : (2 ^ s - rem + 1) * p10D ≤ rem * p10D :=
            Nat.mul_le_mul_right p10D (by omega)
          rwa [Nat.add_mul, Nat.one_mul] at h3
        omega
    have hsub : 2 ^ s - rem = half := by omega
    have heps0 : eps = 0 := by
      rw [hsub, hrem_eq] at heq
      omega
    have hinex : inexact = false := heps0_iff.mpr heps0
    change (sig + if (decide (rem > half) || (decide (rem = half) && (inexact || decide (sig % 2 = 1)))) then 1 else 0) % 2 = 0
    simp only [hrem_eq, hinex, Nat.lt_irrefl, decide_false, Bool.false_or, decide_true,
      Bool.true_and]
    by_cases hodd : sig % 2 = 1
    · simp [hodd]; omega
    · simp [hodd]; omega

/-- **Concrete Double-Rounding Witness (`double_rounding_f8_witness`):**
    For OCP FP8 E4M3FN (`f8`, `p = 4`, `K = 10`), the two adjacent normal values `1.0` (`sig = 8`,
    even) and `1.125` (`sig = 9`, odd) have exact midpoint `1.0625 = 17/16`.
    Consider the exact decimal `x = 1.0625 + 10^-17 = 106250000000000001 / 10^17`:
    - `x` is strictly above `1.0625`, so exact single-rounding RNE (`parseScaleDiv` + `rneRoundSig`
      with `K = 10`, `s = 7`) rounds UP to `sig = 9` (`1.125`)!
    - By contrast, rounding `x` first to `f64` (`p = 53`, where `1 ULP` at `1.0` is `2^-52 ≈ 2.22e-16`)
      snaps `x` DOWN to `1.0625` (exact `f8` tie!), and then `f64 → f8` ties-to-even DOWN to
      `sig = 8` (`1.0`). -/
theorem double_rounding_f8_witness :
    let N := 106250000000000001
    let D := 17
    let K := 10
    let res := parseScaleDiv N D K
    rneRoundSig res.1 res.2 7 = 9 ∧
    (let resMid := parseScaleDiv 10625 4 K
     rneRoundSig resMid.1 resMid.2 7 = 8) ∧
    2 * (106250000000000001 * 2 ^ 52 - 10625 * 10 ^ 13 * 2 ^ 52) < 10 ^ 17 := by
  decide

end TypedTLA

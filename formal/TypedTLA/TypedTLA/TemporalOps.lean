import TypedTLA.Temporal
import TypedTLA.Fixpoint
import TypedTLA.Refinement

/-!
# Typed TLA: Temporal Quantification (`\EE`, `\AA`) and While-Plus (`-+->` / `guarantees`)

Formalizes the semantics and exact model-checking decision procedures for RFD0027:

1. **Stuttering-Equivalence Equivalence Relation (`stutterEquiv_iff_canon_eq`):**
   Constructs the canonical stutter-free behavior `canon σ` (`♮σ`), proving
   `StutterEquiv σ₁ σ₂ ↔ canon σ₁ = canon σ₂`, hence reflexivity, symmetry, and transitivity.
2. **Finite Prefixes, Safety Closure, and `guarantees` (`-+->`, Abadi & Lamport 1995):**
   - `PrefixAgree`, `PrefExt`, `SafetyClosure` (`C(P)`), `IsSafety`, and `Guarantees` (`F -+-> G`).
   - Proves `safetyClosure_idempotent`, `guarantees_isSafety`, `guarantees_eq_closures`,
     `guarantees_implies_closure_imp`, the **Abadi–Lamport Composition Theorem**
     (`guarantees_composition`), and **stuttering invariance** (`guarantees_stutter_invariant`).
3. **1-Bit `env_ok` Monitor for Safety `guarantees` (`safety_guarantees_iff_monitor`):**
   - For safety specifications `SafetySpec InitE StepE` and `SafetySpec InitM StepM`,
     proves `Guarantees (SafetySpec InitE StepE) (SafetySpec InitM StepM) σ ↔ MonitorHolds ... σ`.
   - Proves `safetySpec_with_inv_iff` (folding state invariants into `(Init, Step)`),
     `envOk_stutter_step` (stutter-idempotence of `env_ok`, so BFS needs no synthetic stutter
     edges), and `guarantees_strict_vs_imp_witness` (`-+->` is strictly stronger than `⇒`).
4. **Finite-Domain Temporal Quantification (`\EE x: T . F` and `\AA x: T . F`):**
   - `Fintype T` typeclass (zero external dependencies) with standard instances and bridge to
     `FiniteStates`.
   - Stuttering-closed TLA+ `existsVar` (`\EE x: T . F`) and `forallVar` (`\AA x: T . F`),
     plus synchronous `existsVarSync` / `forallVarSync`, duality `forallVar_iff_neg_existsVar_neg`,
     and stuttering invariance.
5. **König's Lemma & On-the-Fly Belief-Set Subset Tracking (`safety_existsVar_iff_belief_nonempty`):**
   - Proves `konig_lemma` for finite branching over `[Fintype T]`.
   - Defines `beliefInit`, `beliefStep`, `beliefAt` (with hidden-step closure `StutterReach`)
     and proves `beliefStep_stutter_idempotent` and **both directions** of
     `safety_existsVar_iff_belief_nonempty` (completeness and soundness via König's Lemma +
     finite hidden-chain splicing), plus the synchronous version
     `safety_existsVarSync_iff_beliefSync_nonempty` and a finite-domain prophecy witness
     `prophecy_existsVar_witness`.
6. **Universal Quantification & Product-Graph Equivalence (`forallVar_iff_product`):**
   - Proves checking `forallVar F` over `(M, Fair)` equals checking `F` on all behaviors of the
     `S × T` product system `ProdInit M` / `ProdNext M` under lifted stuttering-invariant `Fair`.
-/

namespace TypedTLA

open Classical

/-! ## Part 0: Canonical Stutter-Free Behavior (`♮σ`) and `StutterEquiv` Equivalence -/

/-- Counts the number of state changes along `σ` up to index `i`. -/
noncomputable def changeCount {S : Type} (σ : Behavior S) : Nat → Nat
  | 0 => 0
  | i + 1 => changeCount σ i + if σ (i + 1) = σ i then 0 else 1

private theorem changeCount_mono {S : Type} (σ : Behavior S) :
    ∀ {i j}, i ≤ j → changeCount σ i ≤ changeCount σ j := by
  intro i j hij
  induction hij with
  | refl => exact Nat.le_refl _
  | @step m _ ih =>
    rw [Nat.succ_eq_add_one]
    simp only [changeCount]
    split <;> omega

private theorem changeCount_step {S : Type} (σ : Behavior S) (i : Nat) :
    changeCount σ (i + 1) = changeCount σ i ∨
    changeCount σ (i + 1) = changeCount σ i + 1 := by
  simp only [changeCount]
  by_cases h : σ (i + 1) = σ i
  · left; simp [h]
  · right; simp [h]

private theorem changeCount_eq_implies_eq {S : Type} (σ : Behavior S) :
    ∀ {i j}, changeCount σ i = changeCount σ j → σ i = σ j := by
  have hle : ∀ {i j}, i ≤ j → changeCount σ i = changeCount σ j → σ i = σ j := by
    intro i j hij
    induction hij with
    | refl => intro _; rfl
    | @step m him ih =>
      intro heq
      rw [Nat.succ_eq_add_one] at heq ⊢
      have hmono : changeCount σ i ≤ changeCount σ m := changeCount_mono σ him
      simp only [changeCount] at heq
      by_cases hst : σ (m + 1) = σ m
      · rw [hst]
        apply ih
        simp only [hst, ↓reduceIte] at heq
        omega
      · simp only [hst, ↓reduceIte] at heq
        omega
  intro i j heq
  by_cases hij : i ≤ j
  · exact hle hij heq
  · exact (hle (Nat.le_of_not_ge hij) heq.symm).symm

private theorem changeCount_surj_below {S : Type} (σ : Behavior S) :
    ∀ {i n}, n ≤ changeCount σ i → ∃ j, j ≤ i ∧ changeCount σ j = n := by
  intro i
  induction i with
  | zero =>
    intro n hn
    simp only [changeCount] at hn
    exact ⟨0, Nat.le_refl 0, by simp [changeCount]; omega⟩
  | succ m ih =>
    intro n hn
    by_cases hprev : n ≤ changeCount σ m
    · rcases ih hprev with ⟨j, hjm, hj⟩
      exact ⟨j, Nat.le_succ_of_le hjm, hj⟩
    · rcases changeCount_step σ m with hs | hs
      · omega
      · exact ⟨m + 1, Nat.le_refl _, by omega⟩

private theorem changeCount_bounded_has_max {S : Type} (σ : Behavior S)
    (hBnd : ¬ ∀ n, ∃ i, n ≤ changeCount σ i) :
    ∃ M i₀, changeCount σ i₀ = M ∧ ∀ j, changeCount σ j ≤ M := by
  rcases Classical.not_forall.mp hBnd with ⟨U, hU⟩
  have hlt : ∀ j, changeCount σ j < U := by
    intro j
    exact Classical.byContradiction fun hge => hU ⟨j, Nat.le_of_not_lt hge⟩
  -- Strong induction on an upper bound `B` with `∀ j, changeCount σ j ≤ B`.
  suffices ∀ B, (∀ j, changeCount σ j ≤ B) →
      ∃ M i₀, changeCount σ i₀ = M ∧ ∀ j, changeCount σ j ≤ M by
    exact this U (fun j => Nat.le_of_lt (hlt j))
  intro B
  induction B with
  | zero =>
    intro hle
    exact ⟨0, 0, rfl, hle⟩
  | succ b ih =>
    intro hle
    by_cases hhit : ∃ i₀, changeCount σ i₀ = b + 1
    · rcases hhit with ⟨i₀, hi₀⟩
      exact ⟨b + 1, i₀, hi₀, hle⟩
    · apply ih
      intro j
      have hj := hle j
      by_cases heq : changeCount σ j = b + 1
      · exact False.elim (hhit ⟨j, heq⟩)
      · omega

/-- Canonical stutter-free behavior `♮σ`: compresses all finite stuttering runs and keeps
any infinite constant tail as an infinite tail. -/
noncomputable def canon {S : Type} (σ : Behavior S) (n : Nat) : S :=
  if h : ∃ i, changeCount σ i = n then
    σ (Classical.choose h)
  else
    if hb : ¬ ∀ m, ∃ i, m ≤ changeCount σ i then
      σ (Classical.choose (Classical.choose_spec (changeCount_bounded_has_max σ hb)))
    else
      σ 0

private theorem canon_at_changeCount {S : Type} (σ : Behavior S) (i : Nat) :
    canon σ (changeCount σ i) = σ i := by
  have hex : ∃ j, changeCount σ j = changeCount σ i := ⟨i, rfl⟩
  simp only [canon, hex, ↓reduceDIte]
  exact changeCount_eq_implies_eq σ (Classical.choose_spec hex)

private theorem canon_of_not_hit {S : Type} (σ : Behavior S) (n : Nat)
    (hno : ¬ ∃ i, changeCount σ i = n) (hb : ¬ ∀ m, ∃ i, m ≤ changeCount σ i) :
    canon σ n = σ (Classical.choose (Classical.choose_spec (changeCount_bounded_has_max σ hb))) := by
  simp only [canon, hno, ↓reduceDIte]
  split
  · rfl
  · rename_i h; exact False.elim (h hb)

private theorem stutterRefines_canon {S : Type} (σ : Behavior S) :
    StutterRefines σ (canon σ) := by
  by_cases hunb : ∀ n, ∃ i, n ≤ changeCount σ i
  · refine ⟨changeCount σ, ⟨rfl, changeCount_step σ, hunb⟩, fun i => ?_⟩
    exact (canon_at_changeCount σ i).symm
  · have hmax := changeCount_bounded_has_max σ hunb
    let M := Classical.choose hmax
    let i₀ := Classical.choose (Classical.choose_spec hmax)
    have hi₀ : changeCount σ i₀ = M ∧ ∀ j, changeCount σ j ≤ M :=
      Classical.choose_spec (Classical.choose_spec hmax)
    let f : Nat → Nat := fun i => if i ≤ i₀ then changeCount σ i else M + (i - i₀)
    have hf : StutterMap f := by
      refine ⟨by simp [f, changeCount], ?_, ?_⟩
      · intro i
        by_cases hlt : i < i₀
        · have h1 : i ≤ i₀ := Nat.le_of_lt hlt
          have h2 : i + 1 ≤ i₀ := hlt
          simp only [f, h1, h2, ↓reduceIte]
          exact changeCount_step σ i
        · by_cases heq : i = i₀
          · subst heq
            right
            have hnot : ¬ (i₀ + 1 ≤ i₀) := by omega
            simp only [f, Nat.le_refl, ↓reduceIte, hnot, hi₀.1]
            omega
          · right
            have h1 : ¬ (i ≤ i₀) := by omega
            have h2 : ¬ (i + 1 ≤ i₀) := by omega
            simp only [f, h1, h2, ↓reduceIte]
            omega
      · intro n
        refine ⟨i₀ + n, ?_⟩
        by_cases hn : n = 0
        · subst hn; simp [f, hi₀.1]
        · have hgt : ¬ (i₀ + n ≤ i₀) := by omega
          simp only [f, hgt, ↓reduceIte]
          omega
    refine ⟨f, hf, fun i => ?_⟩
    by_cases hle : i ≤ i₀
    · simp only [f, hle, ↓reduceIte]
      exact (canon_at_changeCount σ i).symm
    · have hgt : M < M + (i - i₀) := by omega
      have hno : ¬ ∃ j, changeCount σ j = M + (i - i₀) := by
        rintro ⟨j, hj⟩
        have := hi₀.2 j
        omega
      simp only [f, hle, ↓reduceIte, canon, hno, ↓reduceDIte, hunb]
      have hci : changeCount σ i = M := by
        have h1 : M ≤ changeCount σ i := hi₀.1 ▸ changeCount_mono σ (by omega)
        have h2 : changeCount σ i ≤ M := hi₀.2 i
        omega
      exact changeCount_eq_implies_eq σ (hci.trans hi₀.1.symm)

private theorem stutterRefines_changeCount {S : Type} {σ₁ σ₂ : Behavior S} {f : Nat → Nat}
    (hf : StutterMap f) (hEq : ∀ i, σ₁ i = σ₂ (f i)) :
    ∀ i, changeCount σ₁ i = changeCount σ₂ (f i) := by
  intro i
  induction i with
  | zero => rw [hf.zero]; rfl
  | succ m ih =>
    simp only [changeCount]
    rw [ih, hEq (m + 1), hEq m]
    rcases hf.step m with hs | hs
    · rw [hs]; simp
    · rw [hs]; rfl

private theorem stutterRefines_canon_eq {S : Type} {σ₁ σ₂ : Behavior S}
    (h : StutterRefines σ₁ σ₂) : canon σ₁ = canon σ₂ := by
  rcases h with ⟨f, hf, hEq⟩
  have hcc := stutterRefines_changeCount hf hEq
  funext n
  have hexIff : (∃ i, changeCount σ₁ i = n) ↔ (∃ j, changeCount σ₂ j = n) := by
    constructor
    · rintro ⟨i, hi⟩; exact ⟨f i, by rw [← hcc i, hi]⟩
    · rintro ⟨j, hj⟩
      rcases hf.surj j with ⟨i, rfl⟩
      exact ⟨i, by rw [hcc i, hj]⟩
  by_cases hex1 : ∃ i, changeCount σ₁ i = n
  · have hex2 : ∃ j, changeCount σ₂ j = n := hexIff.mp hex1
    simp only [canon, hex1, hex2, ↓reduceDIte]
    have h1 := Classical.choose_spec hex1
    have h2 := Classical.choose_spec hex2
    rw [hEq (Classical.choose hex1)]
    apply changeCount_eq_implies_eq σ₂
    rw [← hcc (Classical.choose hex1), h1, h2]
  · have hex2 : ¬ ∃ j, changeCount σ₂ j = n := fun h2 => hex1 (hexIff.mpr h2)
    have hunbIff : (∀ m, ∃ i, m ≤ changeCount σ₁ i) ↔ (∀ m, ∃ j, m ≤ changeCount σ₂ j) := by
      constructor
      · intro h1 m; rcases h1 m with ⟨i, hi⟩; exact ⟨f i, by rw [← hcc i]; exact hi⟩
      · intro h2 m
        rcases h2 m with ⟨j, hj⟩
        rcases hf.surj j with ⟨i, rfl⟩
        exact ⟨i, by rw [hcc i]; exact hj⟩
    have hb1 : ¬ ∀ m, ∃ i, m ≤ changeCount σ₁ i := by
      intro hunb
      rcases hunb n with ⟨i, hi⟩
      rcases changeCount_surj_below σ₁ hi with ⟨j, _, hj⟩
      exact hex1 ⟨j, hj⟩
    have hb2 : ¬ ∀ m, ∃ j, m ≤ changeCount σ₂ j := fun h2 => hb1 (hunbIff.mpr h2)
    rw [canon_of_not_hit σ₁ n hex1 hb1, canon_of_not_hit σ₂ n hex2 hb2]
    generalize hspec1 : Classical.choose (Classical.choose_spec (changeCount_bounded_has_max σ₁ hb1)) = i1
    generalize hspec2 : Classical.choose (Classical.choose_spec (changeCount_bounded_has_max σ₂ hb2)) = i2
    have hi1 := Classical.choose_spec (Classical.choose_spec (changeCount_bounded_has_max σ₁ hb1))
    have hi2 := Classical.choose_spec (Classical.choose_spec (changeCount_bounded_has_max σ₂ hb2))
    rw [hspec1] at hi1
    rw [hspec2] at hi2
    have hm1 : changeCount σ₂ (f i1) ≤ changeCount σ₂ i2 := by
      have hle := hi2.2 (f i1)
      rw [hi2.1]; exact hle
    have hm2 : changeCount σ₂ i2 ≤ changeCount σ₂ (f i1) := by
      rcases hf.surj i2 with ⟨k, hk⟩
      have hle := hi1.2 k
      rw [← hi1.1, hcc k, hk, hcc i1] at hle
      exact hle
    rw [hEq i1]
    exact changeCount_eq_implies_eq σ₂ (by omega)

/-- **Canonical characterization of stuttering equivalence (`stutterEquiv_iff_canon_eq`):**
Two behaviors are stuttering-equivalent iff they have the same canonical stutter-free form `♮σ`. -/
theorem stutterEquiv_iff_canon_eq {S : Type} (σ₁ σ₂ : Behavior S) :
    StutterEquiv σ₁ σ₂ ↔ canon σ₁ = canon σ₂ := by
  constructor
  · rintro ⟨τ, h1, h2⟩
    rw [stutterRefines_canon_eq h1, stutterRefines_canon_eq h2]
  · intro heq
    refine ⟨canon σ₁, stutterRefines_canon σ₁, ?_⟩
    rw [heq]
    exact stutterRefines_canon σ₂

theorem StutterEquiv.refl {S : Type} (σ : Behavior S) : StutterEquiv σ σ :=
  (stutterEquiv_iff_canon_eq σ σ).mpr rfl

theorem StutterEquiv.symm {S : Type} {σ₁ σ₂ : Behavior S} (h : StutterEquiv σ₁ σ₂) :
    StutterEquiv σ₂ σ₁ :=
  (stutterEquiv_iff_canon_eq σ₂ σ₁).mpr ((stutterEquiv_iff_canon_eq σ₁ σ₂).mp h).symm

theorem StutterEquiv.trans {S : Type} {σ₁ σ₂ σ₃ : Behavior S}
    (h12 : StutterEquiv σ₁ σ₂) (h23 : StutterEquiv σ₂ σ₃) : StutterEquiv σ₁ σ₃ :=
  (stutterEquiv_iff_canon_eq σ₁ σ₃).mpr
    (((stutterEquiv_iff_canon_eq σ₁ σ₂).mp h12).trans
     ((stutterEquiv_iff_canon_eq σ₂ σ₃).mp h23))

/-- A behavior property `P : Behavior S → Prop` is stuttering-invariant. -/
def StutterInv {S : Type} (P : Behavior S → Prop) : Prop :=
  ∀ σ₁ σ₂, StutterEquiv σ₁ σ₂ → (P σ₁ ↔ P σ₂)

theorem stutterRefines_to_equiv {S : Type} {σ₁ σ₂ : Behavior S}
    (h : StutterRefines σ₁ σ₂) : StutterEquiv σ₁ σ₂ :=
  (stutterEquiv_iff_canon_eq σ₁ σ₂).mpr (stutterRefines_canon_eq h)

/-! ## Part 1: Finite Prefixes, Safety Closure `C(P)`, and `Guarantees` (`-+->`)

Implements Abadi & Lamport (1995, *Conjoining Specifications*, TOPLAS 17(3)):
- `PrefixAgree σ τ n`: `σ` and `τ` agree on the `n`-state prefix `0, 1, ..., n-1`
  (empty prefix when `n = 0`).
- `PrefExt P σ n`: the `n`-state prefix of `σ` extends to an infinite behavior in `P`.
- `SafetyClosure P σ` (`C(P)`): every finite prefix of `σ` extends to a behavior in `P`.
- `Guarantees F G σ` (`F -+-> G`): for every `n : Nat`, if the `n`-state prefix of `σ`
  extends to `F`, then the `(n + 1)`-state prefix of `σ` extends to `G`.
-/

/-- Two behaviors agree on their prefix of length `n` (`σ 0..n-1 = τ 0..n-1`). -/
def PrefixAgree {S : Type} (σ τ : Behavior S) (n : Nat) : Prop :=
  ∀ i, i < n → σ i = τ i

/-- The `n`-state prefix of `σ` can be extended to an infinite behavior satisfying `P`. -/
def PrefExt {S : Type} (P : Behavior S → Prop) (σ : Behavior S) (n : Nat) : Prop :=
  ∃ τ : Behavior S, PrefixAgree σ τ n ∧ P τ

/-- The safety closure `C(P)` of a temporal property `P`: every finite prefix extends to `P`. -/
def SafetyClosure {S : Type} (P : Behavior S → Prop) (σ : Behavior S) : Prop :=
  ∀ n : Nat, PrefExt P σ n

/-- A temporal property `P` is a safety property iff it equals its safety closure (`C(P) ⊆ P`). -/
def IsSafety {S : Type} (P : Behavior S → Prop) : Prop :=
  ∀ σ, SafetyClosure P σ → P σ

/-- Abadi–Lamport while-plus (`F -+-> G` / `guarantees(F, G)`):
`G` holds at least one step longer than `F` along every finite prefix. -/
def Guarantees {S : Type} (F G : Behavior S → Prop) (σ : Behavior S) : Prop :=
  ∀ n : Nat, PrefExt F σ n → PrefExt G σ (n + 1)

theorem prefExt_anti {S : Type} {P : Behavior S → Prop} {σ : Behavior S} {m n : Nat}
    (hmn : m ≤ n) (h : PrefExt P σ n) : PrefExt P σ m := by
  rcases h with ⟨τ, hAg, hP⟩
  exact ⟨τ, fun i hi => hAg i (Nat.lt_of_lt_of_le hi hmn), hP⟩

theorem safetyClosure_extensive {S : Type} {P : Behavior S → Prop} {σ : Behavior S}
    (h : P σ) : SafetyClosure P σ :=
  fun _ => ⟨σ, fun _ _ => rfl, h⟩

theorem prefExt_safetyClosure_iff {S : Type} (P : Behavior S → Prop) (σ : Behavior S) (n : Nat) :
    PrefExt (SafetyClosure P) σ n ↔ PrefExt P σ n := by
  constructor
  · rintro ⟨τ, hAg, hCl⟩
    rcases hCl n with ⟨ρ, hAg2, hP⟩
    exact ⟨ρ, fun i hi => (hAg i hi).trans (hAg2 i hi), hP⟩
  · rintro ⟨τ, hAg, hP⟩
    exact ⟨τ, hAg, safetyClosure_extensive hP⟩

/-- Safety closure is idempotent: `C(C(P)) ≡ C(P)`. -/
theorem safetyClosure_idempotent {S : Type} (P : Behavior S → Prop) (σ : Behavior S) :
    SafetyClosure (SafetyClosure P) σ ↔ SafetyClosure P σ := by
  constructor
  · intro h n; exact (prefExt_safetyClosure_iff P σ n).mp (h n)
  · exact safetyClosure_extensive

/-- `F -+-> G` is always a safety property, even for arbitrary liveness properties `F` and `G`. -/
theorem guarantees_isSafety {S : Type} (F G : Behavior S → Prop) :
    IsSafety (Guarantees F G) := by
  intro σ hCl n hFn
  rcases hCl (n + 1) with ⟨τ, hAg, hGuar⟩
  have hFτ : PrefExt F τ n := by
    rcases hFn with ⟨ρ, hAgρ, hFρ⟩
    exact ⟨ρ, fun i hi => (hAg i (Nat.lt_succ_of_lt hi)).symm.trans (hAgρ i hi), hFρ⟩
  rcases hGuar n hFτ with ⟨ρ, hAgρ, hGρ⟩
  exact ⟨ρ, fun i hi => (hAg i hi).trans (hAgρ i hi), hGρ⟩

/-- `F -+-> G` depends solely on the safety closures `C(F)` and `C(G)`. -/
theorem guarantees_eq_closures {S : Type} (F G : Behavior S → Prop) (σ : Behavior S) :
    Guarantees F G σ ↔ Guarantees (SafetyClosure F) (SafetyClosure G) σ := by
  simp only [Guarantees, prefExt_safetyClosure_iff]

/-- `F -+-> G` implies `C(F) ⇒ C(G)`. -/
theorem guarantees_implies_closure_imp {S : Type} {F G : Behavior S → Prop} {σ : Behavior S}
    (h : Guarantees F G σ) (hF : SafetyClosure F σ) : SafetyClosure G σ := by
  intro n
  cases n with
  | zero => exact prefExt_anti (Nat.zero_le 1) (h 0 (hF 0))
  | succ k => exact h k (hF k)

/-- **Abadi–Lamport Composition Theorem (`guarantees_composition`):**
Circular assume-guarantee reasoning with `-+->` is sound without circularity:
if `F` and `G` are satisfiable and both `F -+-> G` and `G -+-> F` hold on `σ`,
then `σ` satisfies `C(F) ∧ C(G)`. -/
theorem guarantees_composition {S : Type} {F G : Behavior S → Prop} {σ : Behavior S}
    (hFsat : ∃ τ, F τ) (hGsat : ∃ τ, G τ)
    (hFG : Guarantees F G σ) (hGF : Guarantees G F σ) :
    SafetyClosure F σ ∧ SafetyClosure G σ := by
  have hBoth : ∀ n, PrefExt F σ n ∧ PrefExt G σ n := by
    intro n
    induction n with
    | zero =>
      rcases hFsat with ⟨τF, hτF⟩
      rcases hGsat with ⟨τG, hτG⟩
      exact ⟨⟨τF, fun _ hi => by omega, hτF⟩, ⟨τG, fun _ hi => by omega, hτG⟩⟩
    | succ k ih =>
      exact ⟨hGF k ih.2, hFG k ih.1⟩
  exact ⟨fun n => (hBoth n).1, fun n => (hBoth n).2⟩

/-- Helper: collapsing stuttering steps in the prefix `0..m` of `τ` via `StutterMap f`. -/
private theorem collapse_prefix_stutters {S : Type} {σ₁ σ₂ τ : Behavior S} {f : Nat → Nat}
    (hf : StutterMap f) (hEq : ∀ i, σ₁ i = σ₂ (f i))
    (m : Nat) (hAg : ∀ r, r ≤ m → τ r = σ₁ r) :
    ∃ τ' : Behavior S, StutterRefines τ τ' ∧ ∀ j, j ≤ f m → τ' j = σ₂ j := by
  let k := f m
  let τ' : Behavior S := fun j => if j ≤ k then σ₂ j else τ (m + (j - k))
  let h : Nat → Nat := fun r => if r ≤ m then f r else k + (r - m)
  have hh : StutterMap h := by
    refine ⟨by simp [h, hf.zero], ?_, ?_⟩
    · intro r
      by_cases hlt : r < m
      · have h1 : r ≤ m := Nat.le_of_lt hlt
        have h2 : r + 1 ≤ m := hlt
        simp only [h, h1, h2, ↓reduceIte]
        exact hf.step r
      · by_cases heq : r = m
        · subst heq
          right
          simp only [h, Nat.le_refl, ↓reduceIte, show ¬ (r + 1 ≤ r) by omega, k]
          omega
        · right
          have h1 : ¬ (r ≤ m) := by omega
          have h2 : ¬ (r + 1 ≤ m) := by omega
          simp only [h, h1, h2, ↓reduceIte]
          omega
    · intro n
      refine ⟨m + n, ?_⟩
      by_cases hn : n = 0
      · subst hn; simp [h]
      · have hgt : ¬ (m + n ≤ m) := by omega
        simp only [h, hgt, ↓reduceIte]
        omega
  refine ⟨τ', ⟨h, hh, fun r => ?_⟩, fun j hj => by simp [τ', k, hj]⟩
  by_cases hr : r ≤ m
  · have hfr : f r ≤ k := hf.mono hr
    simp only [h, hr, ↓reduceIte, τ', hfr]
    rw [hAg r hr, hEq r]
  · have hgt : ¬ (k + (r - m) ≤ k) := by omega
    simp only [h, hr, ↓reduceIte, τ', hgt]
    congr 1; omega

/-- Helper: stuttering-refinement invariance of `Guarantees` for stuttering-invariant `F, G`. -/
private theorem stutterRefines_guarantees {S : Type} {F G : Behavior S → Prop}
    (hF : StutterInv F) (hG : StutterInv G) {σ₁ σ₂ : Behavior S}
    (href : StutterRefines σ₁ σ₂) :
    Guarantees F G σ₁ ↔ Guarantees F G σ₂ := by
  rcases href with ⟨f, hf, hEq⟩
  constructor
  · intro h1 n hFn
    cases n with
    | zero =>
      rcases hFn with ⟨τ, _, hFτ⟩
      rcases h1 0 ⟨τ, fun _ hi => by omega, hFτ⟩ with ⟨ρ, hAgρ, hGρ⟩
      refine ⟨ρ, fun i hi => ?_, hGρ⟩
      have hi0 : i = 0 := by omega
      subst hi0
      calc σ₂ 0 = σ₂ (f 0) := by rw [hf.zero]
        _ = σ₁ 0 := (hEq 0).symm
        _ = ρ 0 := hAgρ 0 Nat.zero_lt_one
    | succ k =>
      rcases hFn with ⟨τ, hAgτ, hFτ⟩
      rcases hf.last k with ⟨i, hfi, hfi1⟩
      let τ' : Behavior S := fun r => τ (f r)
      have hFτ' : F τ' := (hF τ' τ (stutterRefines_to_equiv ⟨f, hf, fun _ => rfl⟩)).mpr hFτ
      have hFn1 : PrefExt F σ₁ (i + 1) := by
        refine ⟨τ', fun r hr => ?_, hFτ'⟩
        have hfr : f r < k + 1 := by
          have := hf.mono (show r ≤ i by omega); omega
        simp only [τ', hEq r]
        exact hAgτ (f r) hfr
      rcases h1 (i + 1) hFn1 with ⟨ρ, hAgρ, hGρ⟩
      rcases collapse_prefix_stutters hf hEq (i + 1)
        (fun r hr => (hAgρ r (by omega)).symm) with ⟨ρ', hRef, hAgρ'⟩
      have hGρ' : G ρ' := (hG ρ ρ' (stutterRefines_to_equiv hRef)).mp hGρ
      refine ⟨ρ', fun j hj => ?_, hGρ'⟩
      have hjk : j ≤ f (i + 1) := by omega
      exact (hAgρ' j hjk).symm
  · intro h2 n hFn
    cases n with
    | zero =>
      rcases hFn with ⟨τ, _, hFτ⟩
      rcases h2 0 ⟨τ, fun _ hi => by omega, hFτ⟩ with ⟨ρ, hAgρ, hGρ⟩
      refine ⟨ρ, fun i hi => ?_, hGρ⟩
      have hi0 : i = 0 := by omega
      subst hi0
      rw [hEq 0, hf.zero]
      exact hAgρ 0 (Nat.zero_lt_one)
    | succ m =>
      rcases hFn with ⟨τ, hAgτ, hFτ⟩
      rcases collapse_prefix_stutters hf hEq m
        (fun r hr => (hAgτ r (by omega)).symm) with ⟨τ', hRef, hAgτ'⟩
      have hFτ' : F τ' := (hF τ τ' (stutterRefines_to_equiv hRef)).mp hFτ
      have hFn2 : PrefExt F σ₂ (f m + 1) :=
        ⟨τ', fun j hj => (hAgτ' j (by omega)).symm, hFτ'⟩
      rcases h2 (f m + 1) hFn2 with ⟨ρ, hAgρ, hGρ⟩
      let ρ' : Behavior S := fun r => ρ (f r)
      have hGρ' : G ρ' := (hG ρ' ρ (stutterRefines_to_equiv ⟨f, hf, fun _ => rfl⟩)).mpr hGρ
      refine ⟨ρ', fun r hr => ?_, hGρ'⟩
      have hfr : f r < f m + 2 := by
        have hle : f r ≤ f (m + 1) := hf.mono (by omega)
        rcases hf.step m with hs | hs <;> omega
      simp only [ρ', hEq r]
      exact hAgρ (f r) hfr

/-- **Stuttering Invariance of `Guarantees` (`guarantees_stutter_invariant`):**
Whenever `F` and `G` are stuttering-invariant, `F -+-> G` is stuttering-invariant. -/
theorem guarantees_stutter_invariant {S : Type} {F G : Behavior S → Prop}
    (hF : StutterInv F) (hG : StutterInv G) : StutterInv (Guarantees F G) := by
  intro σ₁ σ₂ ⟨τ, h1, h2⟩
  exact (stutterRefines_guarantees hF hG h1).trans (stutterRefines_guarantees hF hG h2).symm

/-! ## Part 2: Safety `guarantees` & 1-Bit `env_ok` Monitor

For safety specifications `SafetySpec Init Step := Init (σ 0) ∧ NextOrStutter Step σ`,
checking `Guarantees (SafetySpec InitE StepE) (SafetySpec InitM StepM)` reduces exactly
to tracking a single deterministic monitor bit `envOk`.
-/

/-- Canonical TLA+ safety specification: `Init(s₀) ∧ □[Step]_s`. -/
def SafetySpec {S : Type} (Init : S → Prop) (Step : S → S → Prop) (σ : Behavior S) : Prop :=
  Init (σ 0) ∧ NextOrStutter Step σ

/-- Folding a state invariant `□Inv` into `(Init, Step)`:
`Init(s₀) ∧ □Inv ∧ □[Step]_s ↔ (Init ∧ Inv)(s₀) ∧ □[Step ∧ Inv']_s`. -/
theorem safetySpec_with_inv_iff {S : Type} (Init Inv : S → Prop) (Step : S → S → Prop)
    (σ : Behavior S) :
    (Init (σ 0) ∧ (∀ i, Inv (σ i)) ∧ NextOrStutter Step σ) ↔
    SafetySpec (fun s => Init s ∧ Inv s) (fun s s' => Step s s' ∧ Inv s') σ := by
  constructor
  · rintro ⟨hInit, hInv, hNext⟩
    refine ⟨⟨hInit, hInv 0⟩, fun i => ?_⟩
    rcases hNext i with hs | hst
    · exact Or.inl ⟨hs, hInv (i + 1)⟩
    · exact Or.inr hst
  · rintro ⟨⟨hInit, hInv0⟩, hNext⟩
    have hInv : ∀ i, Inv (σ i) := by
      intro i
      induction i with
      | zero => exact hInv0
      | succ k ih =>
        rcases hNext k with ⟨_, hInv1⟩ | hst
        · exact hInv1
        · rw [hst]; exact ih
    refine ⟨hInit, hInv, fun i => ?_⟩
    rcases hNext i with ⟨hs, _⟩ | hst
    · exact Or.inl hs
    · exact Or.inr hst

/-- Finite-prefix extensibility of a `SafetySpec`: every valid finite prefix extends to an
infinite behavior by stuttering its final state forever. -/
theorem prefExt_safetySpec_succ_iff {S : Type} (Init : S → Prop) (Step : S → S → Prop)
    (σ : Behavior S) (k : Nat) :
    PrefExt (SafetySpec Init Step) σ (k + 1) ↔
      Init (σ 0) ∧ ∀ i, i < k → StepOrStutter Step (σ i) (σ (i + 1)) := by
  constructor
  · rintro ⟨τ, hAg, hInit, hNext⟩
    refine ⟨?_, fun i hi => ?_⟩
    · rw [hAg 0 (Nat.zero_lt_succ k)]; exact hInit
    · rw [hAg i (by omega), hAg (i + 1) (by omega)]
      exact hNext i
  · rintro ⟨hInit, hSteps⟩
    let τ : Behavior S := fun i => if i ≤ k then σ i else σ k
    refine ⟨τ, fun i hi => by simp [τ, show i ≤ k by omega], ?_, ?_⟩
    · simp [τ, hInit]
    · intro i
      by_cases hi : i < k
      · simp only [τ, show i ≤ k by omega, show i + 1 ≤ k by omega, ↓reduceIte]
        exact hSteps i hi
      · right
        by_cases heq : i = k
        · subst heq
          have hnot : ¬ (i + 1 ≤ i) := by omega
          simp [τ, hnot]
        · simp [τ, show ¬ (i ≤ k) by omega, show ¬ (i + 1 ≤ k) by omega]

theorem prefExt_safetySpec_zero_iff {S : Type} (Init : S → Prop) (Step : S → S → Prop)
    (σ : Behavior S) :
    PrefExt (SafetySpec Init Step) σ 0 ↔ ∃ s₀, Init s₀ := by
  constructor
  · rintro ⟨τ, _, hInit, _⟩; exact ⟨τ 0, hInit⟩
  · rintro ⟨s₀, hInit⟩
    exact ⟨fun _ => s₀, fun _ hi => by omega, hInit, fun _ => Or.inr rfl⟩

/-- Every `SafetySpec Init Step` is a safety property. -/
theorem safetySpec_isSafety {S : Type} (Init : S → Prop) (Step : S → S → Prop) :
    IsSafety (SafetySpec Init Step) := by
  intro σ hCl
  have h0 := (prefExt_safetySpec_succ_iff Init Step σ 0).mp (hCl 1)
  refine ⟨h0.1, fun i => ?_⟩
  have hi := (prefExt_safetySpec_succ_iff Init Step σ (i + 1)).mp (hCl (i + 2))
  exact hi.2 i (Nat.lt_succ_self i)

/-- The 1-bit deterministic `env_ok` monitor state at index `k`:
true iff `InitE (σ 0)` and every step `0..k-1` satisfied `[StepE]_s`. -/
def envOk {S : Type} (InitE : S → Prop) (StepE : S → S → Prop) (σ : Behavior S) : Nat → Prop
  | 0 => InitE (σ 0)
  | k + 1 => envOk InitE StepE σ k ∧ StepOrStutter StepE (σ k) (σ (k + 1))

theorem envOk_iff_prefix {S : Type} (InitE : S → Prop) (StepE : S → S → Prop)
    (σ : Behavior S) (k : Nat) :
    envOk InitE StepE σ k ↔
      InitE (σ 0) ∧ ∀ i, i < k → StepOrStutter StepE (σ i) (σ (i + 1)) := by
  induction k with
  | zero =>
    simp only [envOk]
    exact ⟨fun h => ⟨h, fun _ hi => by omega⟩, fun h => h.1⟩
  | succ m ih =>
    simp only [envOk, ih]
    constructor
    · rintro ⟨⟨hInit, hPrev⟩, hLast⟩
      refine ⟨hInit, fun i hi => ?_⟩
      by_cases heq : i = m
      · subst heq; exact hLast
      · exact hPrev i (by omega)
    · rintro ⟨hInit, hAll⟩
      exact ⟨⟨hInit, fun i hi => hAll i (Nat.lt_succ_of_lt hi)⟩, hAll m (Nat.lt_succ_self m)⟩

/-- **Stutter Idempotence of `env_ok` (`envOk_stutter_step`):**
A stuttering step `σ (k + 1) = σ k` never changes the `env_ok` monitor bit, so BFS over
`(user_state, env_ok)` requires no synthetic stutter edges. -/
theorem envOk_stutter_step {S : Type} (InitE : S → Prop) (StepE : S → S → Prop)
    (σ : Behavior S) (k : Nat) (hst : σ (k + 1) = σ k) :
    envOk InitE StepE σ (k + 1) ↔ envOk InitE StepE σ k := by
  simp only [envOk, StepOrStutter, hst, or_true, and_true]

/-- The 1-bit monitor acceptance condition along an infinite trace `σ`:
1. At `0`, if `InitE` is satisfiable, `InitM (σ 0)` holds.
2. At every step `k → k + 1`, if `envOk k` holds, `[StepM]_s` holds on `(σ k, σ (k + 1))`. -/
def MonitorHolds {S : Type} (InitE : S → Prop) (StepE : S → S → Prop)
    (InitM : S → Prop) (StepM : S → S → Prop) (σ : Behavior S) : Prop :=
  ((∃ s₀, InitE s₀) → InitM (σ 0)) ∧
  ∀ k : Nat, envOk InitE StepE σ k → StepOrStutter StepM (σ k) (σ (k + 1))

/-- **Exactness of the 1-Bit `env_ok` Monitor (`safety_guarantees_iff_monitor`):**
For safety specifications `(InitE, StepE)` and `(InitM, StepM)`, `guarantees` (`-+->`)
holds on an infinite trace `σ` if and only if the 1-bit `env_ok` monitor holds at every step. -/
theorem safety_guarantees_iff_monitor {S : Type}
    (InitE : S → Prop) (StepE : S → S → Prop)
    (InitM : S → Prop) (StepM : S → S → Prop)
    (σ : Behavior S) :
    Guarantees (SafetySpec InitE StepE) (SafetySpec InitM StepM) σ ↔
      MonitorHolds InitE StepE InitM StepM σ := by
  constructor
  · intro hG
    refine ⟨fun hEsat => ?_, fun k hOk => ?_⟩
    · have hM1 := hG 0 ((prefExt_safetySpec_zero_iff InitE StepE σ).mpr hEsat)
      exact ((prefExt_safetySpec_succ_iff InitM StepM σ 0).mp hM1).1
    · have hEk := (prefExt_safetySpec_succ_iff InitE StepE σ k).mpr
        ((envOk_iff_prefix InitE StepE σ k).mp hOk)
      have hMk1 := (prefExt_safetySpec_succ_iff InitM StepM σ (k + 1)).mp (hG (k + 1) hEk)
      exact hMk1.2 k (Nat.lt_succ_self k)
  · rintro ⟨hInitCheck, hStepCheck⟩ n hEn
    cases n with
    | zero =>
      have hEsat := (prefExt_safetySpec_zero_iff InitE StepE σ).mp hEn
      exact (prefExt_safetySpec_succ_iff InitM StepM σ 0).mpr
        ⟨hInitCheck hEsat, fun _ hi => by omega⟩
    | succ k =>
      have hEk := (prefExt_safetySpec_succ_iff InitE StepE σ k).mp hEn
      have hM0 : InitM (σ 0) := hInitCheck ⟨σ 0, hEk.1⟩
      refine (prefExt_safetySpec_succ_iff InitM StepM σ (k + 1)).mpr ⟨hM0, fun j hj => ?_⟩
      have hOkJ : envOk InitE StepE σ j :=
        (envOk_iff_prefix InitE StepE σ j).mpr
          ⟨hEk.1, fun i hi => hEk.2 i (by omega)⟩
      exact hStepCheck j hOkJ

/-- Simplified monitor equivalence when the environment assumption `InitE` is satisfiable. -/
theorem safety_guarantees_iff_monitor_nonempty {S : Type}
    {InitE : S → Prop} (hEsat : ∃ s₀, InitE s₀)
    (StepE : S → S → Prop) (InitM : S → Prop) (StepM : S → S → Prop)
    (σ : Behavior S) :
    Guarantees (SafetySpec InitE StepE) (SafetySpec InitM StepM) σ ↔
      (InitM (σ 0) ∧ ∀ k, envOk InitE StepE σ k → StepOrStutter StepM (σ k) (σ (k + 1))) := by
  rw [safety_guarantees_iff_monitor]
  simp only [MonitorHolds, hEsat, true_implies]

/-- **Separation Witness (`guarantees_strict_vs_imp_witness`):**
`F -+-> G` is strictly stronger than `F ⇒ G`: a behavior where both environment and system
break their step relations simultaneously on step `0 → 1` satisfies `F ⇒ G` vacuously,
yet violates `F -+-> G` (because `F` held through state `0`, so `G` must still hold on `0 → 1`). -/
theorem guarantees_strict_vs_imp_witness :
    ∃ (InitE InitM : Bool → Prop) (StepE StepM : Bool → Bool → Prop) (σ : Behavior Bool),
      (SafetySpec InitE StepE σ → SafetySpec InitM StepM σ) ∧
      ¬ Guarantees (SafetySpec InitE StepE) (SafetySpec InitM StepM) σ := by
  let InitE : Bool → Prop := fun b => b = false
  let InitM : Bool → Prop := fun b => b = false
  let StepE : Bool → Bool → Prop := fun _ _ => False
  let StepM : Bool → Bool → Prop := fun _ _ => False
  let σ : Behavior Bool := fun i => decide (i ≠ 0)
  refine ⟨InitE, InitM, StepE, StepM, σ, ?_, ?_⟩
  · intro ⟨_, hNextE⟩
    exfalso
    rcases hNextE 0 with hF | hst
    · exact hF
    · simp [σ] at hst
  · intro hG
    rw [safety_guarantees_iff_monitor] at hG
    have hOk0 : envOk InitE StepE σ 0 := by simp [envOk, InitE, σ]
    rcases hG.2 0 hOk0 with hF | hst
    · exact hF
    · simp [σ] at hst

/-! ## Part 3: Finite-Domain Temporal Quantification (`\EE x: T . F`, `\AA x: T . F`) -/

/-- A finite typed domain `T` enumerated by a complete list `elems`. -/
class Fintype (T : Type) where
  elems : List T
  complete : ∀ x : T, x ∈ elems

instance : Fintype Bool where
  elems := [false, true]
  complete := fun b => by cases b <;> simp

instance (n : Nat) : Fintype (Fin n) where
  elems := List.finRange n
  complete := fun i => List.mem_finRange i

instance {α β : Type} [Fintype α] [Fintype β] : Fintype (α × β) where
  elems := (Fintype.elems (T := α)).flatMap fun a =>
    (Fintype.elems (T := β)).map fun b => (a, b)
  complete := fun ⟨a, b⟩ => by
    simp only [List.mem_flatMap, List.mem_map]
    exact ⟨a, Fintype.complete a, b, Fintype.complete b, rfl⟩

def Fintype.toFiniteStates (T : Type) [Fintype T] : FiniteStates T where
  states := Fintype.elems
  complete := Fintype.complete

@[instance_reducible]
def FiniteStates.toFintype {T : Type} (fs : FiniteStates T) : Fintype T where
  elems := fs.states
  complete := fs.complete

/-- Combine a visible behavior `σ : Behavior S` with a hidden-variable trace `χ : Behavior T`. -/
def pairBehavior {S T : Type} (σ : Behavior S) (χ : Behavior T) : Behavior (S × T) :=
  fun i => (σ i, χ i)

/-- Synchronous (non-stutter-inserting) behavioral existential over `[Fintype T]`. -/
def existsVarSync {S T : Type} [Fintype T] (F : Behavior (S × T) → Prop) (σ : Behavior S) : Prop :=
  ∃ χ : Behavior T, F (pairBehavior σ χ)

/-- Synchronous behavioral universal over `[Fintype T]`. -/
def forallVarSync {S T : Type} [Fintype T] (F : Behavior (S × T) → Prop) (σ : Behavior S) : Prop :=
  ∀ χ : Behavior T, F (pairBehavior σ χ)

/-- TLA+ stuttering-closed temporal existential `\EE x : T . F`:
there exists a stuttering-equivalent visible behavior `σ'` and a trace `χ : Behavior T`
such that `(σ', χ) ⊨ F`. -/
def existsVar {S T : Type} [Fintype T] (F : Behavior (S × T) → Prop) (σ : Behavior S) : Prop :=
  ∃ σ' : Behavior S, StutterEquiv σ σ' ∧ ∃ χ : Behavior T, F (pairBehavior σ' χ)

/-- TLA+ stuttering-closed temporal universal `\AA x : T . F`:
for every stuttering-equivalent visible behavior `σ'` and every trace `χ : Behavior T`,
`(σ', χ) ⊨ F`. -/
def forallVar {S T : Type} [Fintype T] (F : Behavior (S × T) → Prop) (σ : Behavior S) : Prop :=
  ∀ σ' : Behavior S, StutterEquiv σ σ' → ∀ χ : Behavior T, F (pairBehavior σ' χ)

/-- `\EE x : T . F` is unconditionally stuttering-invariant. -/
theorem existsVar_stutter_invariant {S T : Type} [Fintype T] (F : Behavior (S × T) → Prop) :
    StutterInv (existsVar F) := by
  intro σ₁ σ₂ h12
  constructor
  · rintro ⟨σ', h1', χ, hF⟩
    exact ⟨σ', h12.symm.trans h1', χ, hF⟩
  · rintro ⟨σ', h2', χ, hF⟩
    exact ⟨σ', h12.trans h2', χ, hF⟩

/-- `\AA x : T . F` is unconditionally stuttering-invariant. -/
theorem forallVar_stutter_invariant {S T : Type} [Fintype T] (F : Behavior (S × T) → Prop) :
    StutterInv (forallVar F) := by
  intro σ₁ σ₂ h12
  constructor
  · intro h1 σ' h2' χ
    exact h1 σ' (h12.trans h2') χ
  · intro h2 σ' h1' χ
    exact h2 σ' (h12.symm.trans h1') χ

/-- Exact De Morgan duality: `\AA x : T . F ↔ ¬ \EE x : T . ¬ F`. -/
theorem forallVar_iff_neg_existsVar_neg {S T : Type} [Fintype T]
    (F : Behavior (S × T) → Prop) (σ : Behavior S) :
    forallVar F σ ↔ ¬ existsVar (fun ρ => ¬ F ρ) σ := by
  constructor
  · intro hA ⟨σ', heq, χ, hnot⟩
    exact hnot (hA σ' heq χ)
  · intro hNot σ' heq χ
    exact Classical.byContradiction fun hF => hNot ⟨σ', heq, χ, hF⟩

/-! ## Part 4: König's Lemma & Exact Belief-Set Subset Tracking

Proves König's Lemma over any `[Fintype T]` and establishes that on-the-fly belief-set
tracking (`BitSet<T>` in `spock_engine`) is both **sound** and **complete** for safety
specifications under `\EE x : T . F`.
-/

/-- Finite-list pigeonhole for downward-closed families of predicates over `Nat`. -/
private theorem list_infinite_pigeonhole {T : Type} (xs : List T) (Q : T → Nat → Prop)
    (hDown : ∀ x k₁ k₂, k₁ ≤ k₂ → Q x k₂ → Q x k₁)
    (hAll : ∀ k, ∃ x ∈ xs, Q x k) :
    ∃ x ∈ xs, ∀ k, Q x k := by
  induction xs with
  | nil =>
    rcases hAll 0 with ⟨_, hmem, _⟩
    cases hmem
  | cons a rest ih =>
    by_cases ha : ∀ k, Q a k
    · exact ⟨a, List.mem_cons_self, ha⟩
    · rcases Classical.not_forall.mp ha with ⟨k₀, hk₀⟩
      have hRest : ∀ k, ∃ x ∈ rest, Q x k := by
        intro k
        rcases hAll (max k k₀) with ⟨x, hmem, hQx⟩
        rcases List.mem_cons.mp hmem with rfl | hmemRest
        · exact False.elim (hk₀ (hDown x k₀ (max k k₀) (Nat.le_max_right k k₀) hQx))
        · exact ⟨x, hmemRest, hDown x k (max k k₀) (Nat.le_max_left k k₀) hQx⟩
      rcases ih hRest with ⟨x, hmemRest, hQx⟩
      exact ⟨x, List.mem_cons_of_mem a hmemRest, hQx⟩

/-- `Reaches P Edge n x k`: from `(n, x)` there exists an `Edge`-path of length `k`
staying in `P`. -/
private def Reaches {T : Type} (P : Nat → T → Prop) (Edge : Nat → T → T → Prop) :
    Nat → T → Nat → Prop
  | n, x, 0 => P n x
  | n, x, k + 1 => P n x ∧ ∃ y, Edge n x y ∧ Reaches P Edge (n + 1) y k

private theorem reaches_head {T : Type} {P : Nat → T → Prop} {Edge : Nat → T → T → Prop}
    {n k : Nat} {x : T} (h : Reaches P Edge n x k) : P n x := by
  cases k with
  | zero => exact h
  | succ _ => exact h.1

private theorem reaches_down {T : Type} {P : Nat → T → Prop} {Edge : Nat → T → T → Prop} :
    ∀ {k₁ k₂ : Nat}, k₁ ≤ k₂ → ∀ {n x}, Reaches P Edge n x k₂ → Reaches P Edge n x k₁ := by
  have hStep : ∀ k n x, Reaches P Edge n x (k + 1) → Reaches P Edge n x k := by
    intro k
    induction k with
    | zero => intro n x h; exact h.1
    | succ m ih =>
      intro n x ⟨hP, y, hE, hR⟩
      exact ⟨hP, y, hE, ih (n + 1) y hR⟩
  intro k₁ k₂ hle
  induction hle with
  | refl => intro _ _ h; exact h
  | @step m _ ih => intro n x h; exact ih (hStep m n x h)

/-- **König's Lemma (`konig_lemma`):**
In any level-indexed DAG over a finite domain `[Fintype T]` where every level `n` is
nonempty and every node at level `n + 1` has a parent at level `n`, there exists an
infinite path `w : Nat → T` with `∀ n, P n (w n) ∧ Edge n (w n) (w (n + 1))`. -/
theorem konig_lemma {T : Type} [Fintype T]
    (P : Nat → T → Prop) (Edge : Nat → T → T → Prop)
    (hNonempty : ∀ n, ∃ x, P n x)
    (hParent : ∀ n y, P (n + 1) y → ∃ x, P n x ∧ Edge n x y) :
    ∃ w : Nat → T, (∀ n, P n (w n)) ∧ (∀ n, Edge n (w n) (w (n + 1))) := by
  have hExistsReaches : ∀ k n, ∃ x, Reaches P Edge n x k := by
    intro k
    induction k with
    | zero => intro n; exact hNonempty n
    | succ m ih =>
      intro n
      rcases ih (n + 1) with ⟨z, hz⟩
      rcases hParent n z (reaches_head hz) with ⟨x, hPx, hExz⟩
      exact ⟨x, hPx, z, hExz, hz⟩
  let Good (n : Nat) (x : T) : Prop := ∀ k, Reaches P Edge n x k
  have hRoot : ∃ x₀, Good 0 x₀ := by
    rcases list_infinite_pigeonhole (Fintype.elems (T := T)) (fun x k => Reaches P Edge 0 x k)
      (fun _ _ _ hle h => reaches_down hle h)
      (fun k => by rcases hExistsReaches k 0 with ⟨x, hx⟩; exact ⟨x, Fintype.complete x, hx⟩)
      with ⟨x₀, _, hx₀⟩
    exact ⟨x₀, hx₀⟩
  have hStep : ∀ n x, Good n x → ∃ y, Edge n x y ∧ Good (n + 1) y := by
    intro n x hGx
    rcases list_infinite_pigeonhole (Fintype.elems (T := T))
      (fun y k => Edge n x y ∧ Reaches P Edge (n + 1) y k)
      (fun _ _ _ hle ⟨hE, hR⟩ => ⟨hE, reaches_down hle hR⟩)
      (fun k => by
        rcases hGx (k + 1) with ⟨_, y, hE, hR⟩
        exact ⟨y, Fintype.complete y, hE, hR⟩)
      with ⟨y, _, hy⟩
    exact ⟨y, (hy 0).1, fun k => (hy k).2⟩
  let go : (n : Nat) → { x : T // Good n x } :=
    Nat.rec
      ⟨Classical.choose hRoot, Classical.choose_spec hRoot⟩
      (fun n prev =>
        let hNext := hStep n prev.1 prev.2
        ⟨Classical.choose hNext, (Classical.choose_spec hNext).2⟩)
  refine ⟨fun n => (go n).1, fun n => (go n).2 0, fun n => ?_⟩
  exact (Classical.choose_spec (hStep n (go n).1 (go n).2)).1

/-! ### Synchronous Belief-Set Tracking (No Hidden-Only Stuttering Steps) -/

def beliefInitSync {S T : Type} (Init : S × T → Prop) (s₀ : S) : T → Prop :=
  fun x => Init (s₀, x)

def beliefStepSync {S T : Type} (Step : (S × T) → (S × T) → Prop)
    (s s' : S) (B : T → Prop) : T → Prop :=
  fun x' => ∃ x, B x ∧ StepOrStutter Step (s, x) (s', x')

def beliefAtSync {S T : Type} (Init : S × T → Prop) (Step : (S × T) → (S × T) → Prop)
    (σ : Behavior S) : Nat → (T → Prop)
  | 0 => beliefInitSync Init (σ 0)
  | n + 1 => beliefStepSync Step (σ n) (σ (n + 1)) (beliefAtSync Init Step σ n)

/-- **Synchronous Belief-Set Exactness (`safety_existsVarSync_iff_beliefSync_nonempty`):**
For finite `T`, a synchronous witness `χ : Behavior T` for `SafetySpec Init Step` exists
iff every synchronous belief set `beliefAtSync Init Step σ n` is nonempty. -/
theorem safety_existsVarSync_iff_beliefSync_nonempty {S T : Type} [Fintype T]
    (Init : S × T → Prop) (Step : (S × T) → (S × T) → Prop) (σ : Behavior S) :
    existsVarSync (SafetySpec Init Step) σ ↔
      ∀ n : Nat, ∃ x : T, beliefAtSync Init Step σ n x := by
  constructor
  · rintro ⟨χ, hInit, hNext⟩ n
    refine ⟨χ n, ?_⟩
    induction n with
    | zero => exact hInit
    | succ k ih => exact ⟨χ k, ih, hNext k⟩
  · intro hNonempty
    rcases konig_lemma
      (beliefAtSync Init Step σ)
      (fun n x y => StepOrStutter Step (σ n, x) (σ (n + 1), y))
      hNonempty
      (fun n y hy => by rcases hy with ⟨x, hx, hst⟩; exact ⟨x, hx, hst⟩)
      with ⟨w, hwP, hwE⟩
    exact ⟨w, hwP 0, hwE⟩

/-! ### Full TLA+ Stuttering-Closed Belief-Set Tracking (`\EE x : T . F`)

In TLA+, `\EE x : T . F` allows inserting finitely many visible stuttering steps at any
state `s` while the hidden variable `x` executes internal transitions `(s, x) → (s, x')`.
Closing the belief set under `StutterReach Step s` makes `beliefStep` exact for full
stuttering-closed `\EE`, stutter-idempotent, and complete for history, finite-domain
prophecy, and stuttering auxiliary variables simultaneously. -/

/-- Reflexive-transitive closure of hidden-only steps `(s, x) → (s, x')` at fixed `s`. -/
inductive StutterReach {S T : Type} (Step : (S × T) → (S × T) → Prop) (s : S) : T → T → Prop where
  | refl (x : T) : StutterReach Step s x x
  | step {x y z : T} : Step (s, x) (s, y) → StutterReach Step s y z → StutterReach Step s x z

theorem StutterReach.trans {S T : Type} {Step : (S × T) → (S × T) → Prop} {s : S}
    {x y z : T} (h1 : StutterReach Step s x y) (h2 : StutterReach Step s y z) :
    StutterReach Step s x z := by
  induction h1 with
  | refl _ => exact h2
  | step hxy _ ih => exact .step hxy (ih h2)

theorem StutterReach.of_stepOrStutter {S T : Type} {Step : (S × T) → (S × T) → Prop} {s : S}
    {x y : T} (h : StepOrStutter Step (s, x) (s, y)) : StutterReach Step s x y := by
  rcases h with hs | hst
  · exact .step hs (.refl y)
  · cases hst; exact .refl x

/-- Initial belief set at `s₀`, closed under finite hidden-only transitions at `s₀`. -/
def beliefInit {S T : Type} (Init : S × T → Prop) (Step : (S × T) → (S × T) → Prop)
    (s₀ : S) : T → Prop :=
  fun x' => ∃ x₀, Init (s₀, x₀) ∧ StutterReach Step s₀ x₀ x'

/-- One-step belief-set image from `s` to `s'`, closed under hidden-only transitions at `s'`. -/
def beliefStep {S T : Type} (Step : (S × T) → (S × T) → Prop)
    (s s' : S) (B : T → Prop) : T → Prop :=
  fun x'' => ∃ x, B x ∧ ∃ x', StepOrStutter Step (s, x) (s', x') ∧ StutterReach Step s' x' x''

/-- Belief set along behavior `σ` at step `n`. -/
def beliefAt {S T : Type} (Init : S × T → Prop) (Step : (S × T) → (S × T) → Prop)
    (σ : Behavior S) : Nat → (T → Prop)
  | 0 => beliefInit Init Step (σ 0)
  | n + 1 => beliefStep Step (σ n) (σ (n + 1)) (beliefAt Init Step σ n)

/-- Every belief set `beliefAt Init Step σ n` is closed under `StutterReach Step (σ n)`. -/
theorem beliefAt_closed {S T : Type} (Init : S × T → Prop) (Step : (S × T) → (S × T) → Prop)
    (σ : Behavior S) (n : Nat) {x y : T}
    (hx : beliefAt Init Step σ n x) (hr : StutterReach Step (σ n) x y) :
    beliefAt Init Step σ n y := by
  cases n with
  | zero =>
    rcases hx with ⟨x₀, hInit, hr₀⟩
    exact ⟨x₀, hInit, hr₀.trans hr⟩
  | succ k =>
    rcases hx with ⟨a, ha, b, hst, hrb⟩
    exact ⟨a, ha, b, hst, hrb.trans hr⟩

/-- **Stutter Idempotence of `beliefStep` (`beliefStep_stutter_idempotent`):**
For any `B` closed under hidden-only steps at `s`, stuttering `s → s` leaves `B` unchanged.
Consequently, BFS over `(user_state, BitSet<T>)` needs no synthetic stutter edges. -/
theorem beliefStep_stutter_idempotent {S T : Type} (Step : (S × T) → (S × T) → Prop)
    (s : S) (B : T → Prop)
    (hClosed : ∀ x y, B x → StutterReach Step s x y → B y) :
    ∀ x, beliefStep Step s s B x ↔ B x := by
  intro x
  constructor
  · rintro ⟨a, ha, b, hst, hrb⟩
    exact hClosed a x ha ((StutterReach.of_stepOrStutter hst).trans hrb)
  · intro hx
    exact ⟨x, hx, x, Or.inr rfl, .refl x⟩

/-- `beliefAt` agrees at synchronized indices under stuttering refinement. -/
theorem beliefAt_stutterRefines {S T : Type} (Init : S × T → Prop)
    (Step : (S × T) → (S × T) → Prop) {σ₁ σ₂ : Behavior S} {f : Nat → Nat}
    (hf : StutterMap f) (hEq : ∀ i, σ₁ i = σ₂ (f i)) :
    ∀ i x, beliefAt Init Step σ₁ i x ↔ beliefAt Init Step σ₂ (f i) x := by
  intro i
  induction i with
  | zero =>
    intro x
    simp only [beliefAt, hEq 0, hf.zero]
  | succ k ih =>
    intro x
    have hEqPrev : σ₁ k = σ₂ (f k) := hEq k
    have hEqNext : σ₁ (k + 1) = σ₂ (f (k + 1)) := hEq (k + 1)
    rcases hf.step k with hs | hs
    · have hst : σ₁ (k + 1) = σ₁ k := by rw [hEqNext, hs, ← hEqPrev]
      simp only [beliefAt]
      rw [hst, beliefStep_stutter_idempotent Step (σ₁ k) _ (fun a b => beliefAt_closed Init Step σ₁ k)]
      rw [hs]
      exact ih x
    · simp only [beliefAt, hs]
      rw [hEqPrev, hEqNext, hs]
      constructor
      · rintro ⟨a, ha, b, hstep, hr⟩
        exact ⟨a, (ih a).mp ha, b, hstep, hr⟩
      · rintro ⟨a, ha, b, hstep, hr⟩
        exact ⟨a, (ih a).mpr ha, b, hstep, hr⟩

/-- A nonempty finite chain of hidden-only `Step` transitions at fixed `s`. -/
private structure HiddenChain {S T : Type} (Step : (S × T) → (S × T) → Prop)
    (s : S) (a b : T) where
  nodes : List T
  nonempty : nodes ≠ []
  head_eq : nodes.head nonempty = a
  last_eq : nodes.getLast nonempty = b
  steps : ∀ (r : Nat) (hr : r + 1 < nodes.length),
    Step (s, nodes[r]'(Nat.lt_of_succ_lt hr)) (s, nodes[r + 1]'hr)

private theorem list_len_pos {α : Type} {xs : List α} (hne : xs ≠ []) : 0 < xs.length := by
  cases xs with
  | nil => exact False.elim (hne rfl)
  | cons _ _ => exact Nat.zero_lt_succ _

private theorem list_getD_eq {α : Type} (xs : List α) (i : Nat) (d : α) (h : i < xs.length) :
    xs.getD i d = xs[i]'h := by
  simp [List.getD, h]

private theorem getElem_zero_eq_head {α : Type} (xs : List α) (hne : xs ≠ []) :
    xs[0]'(list_len_pos hne) = xs.head hne := by
  cases xs with
  | nil => exact False.elim (hne rfl)
  | cons _ _ => rfl

private theorem getElem_last_eq_getLast {α : Type} (xs : List α) (hne : xs ≠ []) :
    xs[xs.length - 1]'(Nat.sub_lt (list_len_pos hne) Nat.zero_lt_one) =
      xs.getLast hne := by
  induction xs with
  | nil => exact False.elim (hne rfl)
  | cons a tl ih =>
    cases tl with
    | nil => rfl
    | cons b rest =>
      have hne' : b :: rest ≠ [] := List.cons_ne_nil b rest
      have := ih hne'
      simpa [List.getLast_cons hne'] using this

private theorem stutterReach_to_chain {S T : Type} {Step : (S × T) → (S × T) → Prop}
    {s : S} {a b : T} (h : StutterReach Step s a b) : Nonempty (HiddenChain Step s a b) := by
  induction h with
  | refl x =>
    exact ⟨⟨[x], List.cons_ne_nil _ _, rfl, rfl, fun r hr => by simp at hr⟩⟩
  | @step x y z hxy _ ih =>
    rcases ih with ⟨c⟩
    refine ⟨⟨x :: c.nodes, List.cons_ne_nil _ _, rfl, ?_, ?_⟩⟩
    · simp only [List.getLast_cons c.nonempty, c.last_eq]
    · intro r hr
      cases r with
      | zero =>
        have hhead : c.nodes[0]'(list_len_pos c.nonempty) = y :=
          (getElem_zero_eq_head c.nodes c.nonempty).trans c.head_eq
        simpa [hhead] using hxy
      | succ m =>
        exact c.steps m (by simpa using hr)

/-- Segment locator for splicing nonempty finite chains of lengths `len n > 0` into `Nat`. -/
private def locate (len : Nat → Nat) : Nat → Nat × Nat
  | 0 => (0, 0)
  | i + 1 =>
      let p := locate len i
      if p.2 + 1 < len p.1 then (p.1, p.2 + 1) else (p.1 + 1, 0)

private theorem locate_snd_lt (len : Nat → Nat) (hlen : ∀ n, 0 < len n) (i : Nat) :
    (locate len i).2 < len (locate len i).1 := by
  induction i with
  | zero => exact hlen 0
  | succ k _ =>
    simp only [locate]
    split
    · assumption
    · exact hlen _

private theorem locate_reaches_all (len : Nat → Nat) (hlen : ∀ n, 0 < len n) :
    ∀ n, ∃ i, locate len i = (n, 0) := by
  intro n
  induction n with
  | zero => exact ⟨0, rfl⟩
  | succ m ih =>
    rcases ih with ⟨i, hi⟩
    have hWalk : ∀ r, r < len m → locate len (i + r) = (m, r) := by
      intro r
      induction r with
      | zero => intro _; exact hi
      | succ d ihd =>
        intro hd
        have hprev := ihd (by omega)
        rw [← Nat.add_assoc]
        simp only [locate, hprev, hd, ↓reduceIte]
    have hLast := hWalk (len m - 1) (by have := hlen m; omega)
    refine ⟨i + (len m - 1) + 1, ?_⟩
    simp only [locate, hLast]
    have hnot : ¬ (len m - 1 + 1 < len m) := by have := hlen m; omega
    simp only [hnot, ↓reduceIte]

private theorem locate_fst_stutterMap (len : Nat → Nat) (hlen : ∀ n, 0 < len n) :
    StutterMap (fun i => (locate len i).1) := by
  refine ⟨rfl, ?_, ?_⟩
  · intro i
    simp only [locate]
    split
    · exact Or.inl rfl
    · exact Or.inr rfl
  · intro n
    rcases locate_reaches_all len hlen n with ⟨i, hi⟩
    exact ⟨i, by rw [hi]; exact Nat.le_refl n⟩

/-- **Soundness & Completeness of Belief-Set Tracking (`safety_existsVar_iff_belief_nonempty`):**
Over any finite typed domain `[Fintype T]`, a behavior `σ` satisfies `\EE x : T . SafetySpec Init Step`
if and only if every on-the-fly belief set `beliefAt Init Step σ n` is nonempty.
- **Completeness (`→`):** any stuttering-equivalent witness `(σ', χ)` projects into `beliefAt σ n`
  at every step `n`.
- **Soundness (`←`):** if every `beliefAt σ n` is nonempty, König's Lemma extracts an infinite
  witness backbone `w : Nat → T`, and splicing finite hidden-step chains produces a stuttering
  expansion `(σ', χ)` satisfying `SafetySpec Init Step`. -/
theorem safety_existsVar_iff_belief_nonempty {S T : Type} [Fintype T]
    (Init : S × T → Prop) (Step : (S × T) → (S × T) → Prop) (σ : Behavior S) :
    existsVar (SafetySpec Init Step) σ ↔
      ∀ n : Nat, ∃ x : T, beliefAt Init Step σ n x := by
  constructor
  · -- Completeness
    rintro ⟨σ', ⟨τ, ⟨f₁, hf₁, hEq₁⟩, ⟨f₂, hf₂, hEq₂⟩⟩, χ, hInit, hNext⟩ n
    have hMem : ∀ j, beliefAt Init Step σ' j (χ j) := by
      intro j
      induction j with
      | zero => exact ⟨χ 0, hInit, .refl (χ 0)⟩
      | succ k ih => exact ⟨χ k, ih, χ (k + 1), hNext k, .refl (χ (k + 1))⟩
    rcases hf₂.surj (f₁ n) with ⟨j, hj⟩
    refine ⟨χ j, ?_⟩
    have h1 := (beliefAt_stutterRefines Init Step hf₂ hEq₂ j (χ j)).mp (hMem j)
    rw [hj] at h1
    exact (beliefAt_stutterRefines Init Step hf₁ hEq₁ n (χ j)).mpr h1
  · -- Soundness via König's Lemma + hidden-chain splicing
    intro hNonempty
    let Edge (n : Nat) (x y : T) : Prop :=
      ∃ x', StepOrStutter Step (σ n, x) (σ (n + 1), x') ∧ StutterReach Step (σ (n + 1)) x' y
    rcases konig_lemma (beliefAt Init Step σ) Edge hNonempty
      (fun n y hy => by rcases hy with ⟨x, hx, x', hst, hr⟩; exact ⟨x, hx, x', hst, hr⟩)
      with ⟨w, hwP, hwE⟩
    -- Extract a finite hidden-step chain for segment 0 and each segment n + 1.
    have hSeg0 : ∃ x₀, Init (σ 0, x₀) ∧ Nonempty (HiddenChain Step (σ 0) x₀ (w 0)) := by
      rcases hwP 0 with ⟨x₀, hInit, hr⟩
      exact ⟨x₀, hInit, stutterReach_to_chain hr⟩
    have hSegSucc : ∀ n, ∃ x', StepOrStutter Step (σ n, w n) (σ (n + 1), x') ∧
        Nonempty (HiddenChain Step (σ (n + 1)) x' (w (n + 1))) := by
      intro n
      rcases hwE n with ⟨x', hst, hr⟩
      exact ⟨x', hst, stutterReach_to_chain hr⟩
    let segStart : Nat → T
      | 0 => Classical.choose hSeg0
      | n + 1 => Classical.choose (hSegSucc n)
    let segChain : (n : Nat) → HiddenChain Step (σ n) (segStart n) (w n)
      | 0 => Classical.choice (Classical.choose_spec hSeg0).2
      | n + 1 => Classical.choice (Classical.choose_spec (hSegSucc n)).2
    let len : Nat → Nat := fun n => (segChain n).nodes.length
    have hlen : ∀ n, 0 < len n := fun n => list_len_pos (segChain n).nonempty
    let f : Nat → Nat := fun i => (locate len i).1
    let σ' : Behavior S := fun i => σ (f i)
    let getSeg : Nat × Nat → T := fun p => (segChain p.1).nodes.getD p.2 (w 0)
    let χ : Behavior T := fun i => getSeg (locate len i)
    refine ⟨σ', (stutterRefines_to_equiv ⟨f, locate_fst_stutterMap len hlen, fun _ => rfl⟩).symm,
            χ, ?_, ?_⟩
    · -- Initial state
      have h0 : χ 0 = segStart 0 := by
        show getSeg (0, 0) = segStart 0
        simp only [getSeg, list_getD_eq _ _ _ (hlen 0)]
        rw [getElem_zero_eq_head _ (segChain 0).nonempty, (segChain 0).head_eq]
      simp only [pairBehavior, σ', f, locate]
      rw [h0]
      exact (Classical.choose_spec hSeg0).1
    · -- Every step is either an internal hidden step in `segChain n` or the cross-segment step
      intro i
      have hlt0 := locate_snd_lt len hlen i
      rcases hloc : locate len i with ⟨n, r⟩
      have hlt : r < (segChain n).nodes.length := by
        simpa [hloc, len] using hlt0
      by_cases hIn : r + 1 < len n
      · left
        have hloc1 : locate len (i + 1) = (n, r + 1) := by
          simp only [locate, hloc, hIn, ↓reduceIte]
        have hχi : χ i = (segChain n).nodes[r]'hlt := by
          show getSeg (locate len i) = _
          rw [hloc]
          exact list_getD_eq _ _ _ hlt
        have hIn' : r + 1 < (segChain n).nodes.length := hIn
        have hχi1 : χ (i + 1) = (segChain n).nodes[r + 1]'hIn' := by
          show getSeg (locate len (i + 1)) = _
          rw [hloc1]
          exact list_getD_eq _ _ _ hIn'
        simp only [pairBehavior, σ', f, hloc, hloc1, hχi, hχi1]
        exact (segChain n).steps r hIn'
      · have hreq : r = (segChain n).nodes.length - 1 := by
          have : ¬ (r + 1 < (segChain n).nodes.length) := hIn
          omega
        have hloc1 : locate len (i + 1) = (n + 1, 0) := by
          simp only [locate, hloc, hIn, ↓reduceIte]
        have hχi : χ i = w n := by
          have h1 : χ i = (segChain n).nodes[r]'hlt := by
            show getSeg (locate len i) = _
            rw [hloc]
            exact list_getD_eq _ _ _ hlt
          rw [h1]
          have hsub : (segChain n).nodes[r]'hlt =
              (segChain n).nodes[(segChain n).nodes.length - 1]'(Nat.sub_lt (hlen n) Nat.zero_lt_one) := by
            congr 1
          rw [hsub, getElem_last_eq_getLast _ (segChain n).nonempty, (segChain n).last_eq]
        have hχi1 : χ (i + 1) = segStart (n + 1) := by
          have h1 : χ (i + 1) = (segChain (n + 1)).nodes[0]'(hlen (n + 1)) := by
            show getSeg (locate len (i + 1)) = _
            rw [hloc1]
            exact list_getD_eq _ _ _ (hlen (n + 1))
          rw [h1, getElem_zero_eq_head _ (segChain (n + 1)).nonempty, (segChain (n + 1)).head_eq]
        simp only [pairBehavior, σ', f, hloc, hloc1, hχi, hχi1]
        exact (Classical.choose_spec (hSegSucc n)).1

/-- **Finite-Domain Prophecy Witness (`prophecy_existsVar_witness`):**
Demonstrates that `\EE x : Bool . F` (checked via `beliefAt`) automatically discharges a
prophecy-variable refinement where no state-only refinement mapping `f : Option Bool → Bool`
exists: visible state starts at `none` and transitions to `some b`, while hidden prophecy
variable `x : Bool` guesses `b` at step 0 and stays constant (`x' = x`) until verified. -/
theorem prophecy_existsVar_witness :
    let Init : Option Bool × Bool → Prop := fun p => p.1 = none
    let Step : (Option Bool × Bool) → (Option Bool × Bool) → Prop :=
      fun p q => p.1 = none ∧ q.1 = some p.2 ∧ q.2 = p.2
    -- 1. No state-only refinement mapping `f : Option Bool → Bool` works for both choices.
    (¬ ∃ f : Option Bool → Bool,
        ∀ b : Bool,
          let σ : Behavior (Option Bool) := fun i => if i = 0 then none else some b
          SafetySpec Init Step (pairBehavior σ (fun i => f (σ i)))) ∧
    -- 2. Yet `\EE x : Bool . SafetySpec Init Step` holds for BOTH `b = false` and `b = true`,
    --    and `beliefAt` tracks `{false, true}` at step 0 then `{b}` at step ≥ 1!
    (∀ b : Bool,
      let σ : Behavior (Option Bool) := fun i => if i = 0 then none else some b
      existsVar (SafetySpec Init Step) σ ∧
      (∀ x : Bool, beliefAt Init Step σ 0 x) ∧
      (∀ x : Bool, beliefAt Init Step σ 1 x ↔ x = b)) := by
  intro Init Step
  refine ⟨?_, ?_⟩
  · rintro ⟨f, hf⟩
    have hFalse := hf false
    have hTrue := hf true
    rcases hFalse.2 0 with ⟨_, hEqF, _⟩ | hstF
    · rcases hTrue.2 0 with ⟨_, hEqT, _⟩ | hstT
      · simp [pairBehavior] at hEqF hEqT
        rw [hEqF] at hEqT
        exact Bool.noConfusion hEqT
      · simp [pairBehavior] at hstT
    · simp [pairBehavior] at hstF
  · intro b σ
    have hB0 : ∀ x : Bool, beliefAt Init Step σ 0 x := by
      intro x
      exact ⟨x, rfl, .refl x⟩
    have hB1 : ∀ x : Bool, beliefAt Init Step σ 1 x ↔ x = b := by
      intro x
      constructor
      · rintro ⟨a, _, c, hst, hrc⟩
        have hcb : c = b := by
          rcases hst with ⟨_, hq1, hq2⟩ | hstEq
          · simp only [σ] at hq1
            cases hq1; exact hq2
          · have hfst := congrArg Prod.fst hstEq
            simp [σ] at hfst
        cases hrc with
        | refl _ => exact hcb
        | step hstep _ => simp [Step, σ] at hstep
      · intro hxb
        subst hxb
        exact ⟨x, hB0 x, x, Or.inl ⟨rfl, rfl, rfl⟩, .refl x⟩
    refine ⟨?_, hB0, hB1⟩
    rw [safety_existsVar_iff_belief_nonempty]
    intro n
    cases n with
    | zero => exact ⟨b, hB0 b⟩
    | succ k =>
      refine ⟨b, ?_⟩
      induction k with
      | zero => exact (hB1 b).mpr rfl
      | succ m ihm =>
        exact ⟨b, ihm, b, Or.inr rfl, .refl b⟩

/-! ## Part 5: Universal Behavioral Quantification (`\AA x : T . F`) & Product Graph

Checking `\AA x : T . F` over a system `(M, Fair)` (with stuttering-invariant fairness `Fair`)
reduces directly to checking `F` on the `S × T` product system where `s` follows `Next_S ∨ UNCHANGED s`
and `x` ranges nondeterministically over `T`.
-/

/-- Product-system initial predicate: `s` satisfies `M.init`, `x : T` is arbitrary. -/
def ProdInit {S T : Type} (M : TransitionSystem S) : (S × T) → Prop :=
  fun p => M.init p.1

/-- Product-system transition relation: `s` steps via `[M.next]_s`, `x' : T` is arbitrary. -/
def ProdNext {S T : Type} (M : TransitionSystem S) : (S × T) → (S × T) → Prop :=
  fun p q => StepOrStutter M.next p.1 q.1

/-- **Product-Graph Equivalence for `\AA x : T . F` (`forallVar_iff_product`):**
For any transition system `M : TransitionSystem S`, stuttering-invariant fairness `Fair`,
and arbitrary temporal property `F : Behavior (S × T) → Prop` (safety or liveness),
every fair behavior of `M` satisfies `forallVar F` iff every fair behavior of the `S × T`
product system satisfies `F`. -/
theorem forallVar_iff_product {S T : Type} [Fintype T]
    (M : TransitionSystem S) (Fair : Behavior S → Prop) (hFairStut : StutterInv Fair)
    (F : Behavior (S × T) → Prop) :
    (∀ σ : Behavior S, SafetySpec M.init M.next σ → Fair σ → forallVar F σ) ↔
    (∀ ρ : Behavior (S × T),
      SafetySpec (ProdInit M) (ProdNext M) ρ → Fair (fun i => (ρ i).1) → F ρ) := by
  constructor
  · intro hAll ρ ⟨hInit, hNext⟩ hFair
    let σ : Behavior S := fun i => (ρ i).1
    let χ : Behavior T := fun i => (ρ i).2
    have hNextS : NextOrStutter M.next σ := by
      intro i
      rcases hNext i with (hs | hst) | hpair
      · exact Or.inl hs
      · exact Or.inr hst
      · exact Or.inr (congrArg Prod.fst hpair)
    have hPairEq : pairBehavior σ χ = ρ := by
      funext i; rfl
    rw [← hPairEq]
    exact hAll σ ⟨hInit, hNextS⟩ hFair σ (StutterEquiv.refl σ) χ
  · intro hProd σ hSpec hFair σ' hEq χ
    have hStut := stuttering_invariance (R := M.next) (A := M.next) hEq (.state fun _ => True)
    have hInit' : M.init (σ' 0) := by rw [← hStut.1]; exact hSpec.1
    have hNext' : NextOrStutter M.next σ' := hStut.2.1.mp hSpec.2
    have hFair' : Fair σ' := (hFairStut σ σ' hEq).mp hFair
    refine hProd (pairBehavior σ' χ) ⟨hInit', ?_⟩ hFair'
    intro i
    exact Or.inl (hNext' i)

/-- Synchronous product-graph equivalence for `forallVarSync`. -/
theorem forallVarSync_iff_product {S T : Type} [Fintype T]
    (M : TransitionSystem S) (Fair : Behavior S → Prop)
    (F : Behavior (S × T) → Prop) :
    (∀ σ : Behavior S, SafetySpec M.init M.next σ → Fair σ → forallVarSync F σ) ↔
    (∀ ρ : Behavior (S × T),
      SafetySpec (ProdInit M) (ProdNext M) ρ → Fair (fun i => (ρ i).1) → F ρ) := by
  constructor
  · intro hAll ρ ⟨hInit, hNext⟩ hFair
    let σ : Behavior S := fun i => (ρ i).1
    let χ : Behavior T := fun i => (ρ i).2
    have hNextS : NextOrStutter M.next σ := by
      intro i
      rcases hNext i with (hs | hst) | hpair
      · exact Or.inl hs
      · exact Or.inr hst
      · exact Or.inr (congrArg Prod.fst hpair)
    have hPairEq : pairBehavior σ χ = ρ := by funext i; rfl
    rw [← hPairEq]
    exact hAll σ ⟨hInit, hNextS⟩ hFair χ
  · intro hProd σ hSpec hFair χ
    refine hProd (pairBehavior σ χ) ⟨hSpec.1, fun i => Or.inl (hSpec.2 i)⟩ hFair

end TypedTLA

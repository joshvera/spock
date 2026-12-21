import TypedTLA.Temporal
import TypedTLA.COI
import TypedTLA.Symmetry

/-!
# Typed TLA: RFD0007 State Views (`view = ..`)

Mechanizes RFD0007 state-view quotient exploration (`crates/spock_engine/src/search.rs`,
commit `f496fc7`, and `crates/spock_engine/tests/view.rs`):

1. **Concrete-Trace Soundness (`view_explorer_concrete_trace_sound`)**:
   - Every state kept by a view-quotient BFS explorer (`ViewExplorer`) is a genuinely
     reachable state of `M` with a valid concrete finite trace of the exact BFS depth `k`,
     even when `view` is NOT a congruence — so `view` never invents spurious safety traces.
2. **Congruent View Soundness, Completeness & Exact Shortest Depth
   (`view_congruence_reach_iff`, `view_congruence_safety_sound_and_complete`,
    `view_congruence_shortest_depth_exact`)**:
   - When `view : S → V` is a bisimulation/congruence for `(M, Inv)` (states with equal view
     agree on `Inv` and simulate each other's `M.next` steps up to view equality), view-quotient
     BFS finds an `Inv` violation **if and only if** `M` has a reachable `Inv` violation, AND
     preserves the exact shortest counterexample depth!
3. **Combined Symmetry + View Soundness (`view_symmetry_equivariant_congruence`,
   `view_symmetry_commuting_rep_congruence`)**:
   - Proves that composing a `G`-equivariant congruent view `view : S → V` with a canonical
     view-orbit quotient `repV : V → V` yields a `ViewCongruence M (repV ∘ view) Inv`.
   - Consequently, whenever `search.rs`'s key `view (rep s)` agrees with `repV (view s)`
     (in particular, for every symmetry-invariant view or atom-prefix view), `view ∘ rep` is
     a sound & complete safety congruence!
4. **Sharpness Counterexamples**:
   - **`view_noncongruent_drops_violation_counterexample`**: formalizes `tests/view.rs` — two
     initial states `(0, false)` and `(1, true)` share `view = 0`; a valid `ViewExplorer`
     keeping `(0, false)` reports `Inv` holds and drops the genuine violation at `(1, true)`.
   - **`view_noncongruent_breaks_liveness_counterexample`**: a concrete finite countdown
     `(0, 2) → (1, 1) → (0, 0) → (2, 0)` where `phase = 2` is ALWAYS reached on every
     weakly fair concrete behavior (`◇(phase = 2)` holds on `M`), yet projecting the
     non-congruent view `view (phase, fuel) = phase` creates a quotient 2-cycle `0 ↔ 1`
     whose weakly fair quotient behavior `0, 1, 0, 1, ...` spuriously violates `◇(phase = 2)`!
-/

namespace TypedTLA

/-- A view function `view : S → V` is a bisimulation/congruence for `(M, Inv)` iff
    states with equal view agree on `Inv` and simulate each other's `M.next` transitions
    up to equal view. -/
structure ViewCongruence {S V : Type}
    (M : TransitionSystem S) (view : S → V) (Inv : S → Prop) : Prop where
  inv_cong  : ∀ s₁ s₂, view s₁ = view s₂ → (Inv s₁ ↔ Inv s₂)
  step_cong : ∀ s₁ s₂ s₁', view s₁ = view s₂ → M.next s₁ s₁' →
      ∃ s₂', M.next s₂ s₂' ∧ view s₁' = view s₂'

/-- Abstract specification of RFD0007 view-quotient BFS (`crates/spock_engine/src/search.rs`):
    `R k s` means concrete state `s` was retained as the representative of `view s` at BFS
    level `k`.
    - `init_real`: every kept level-0 state is a genuine initial state of `M`.
    - `init_cover`: every initial state's view class has a kept level-0 representative.
    - `step_real`: every kept level-(k+1) state is a real `M.next` successor of a kept level-k state.
    - `step_cover`: every `M.next` successor of a kept level-k state has its view class
      represented at some level `j ≤ k + 1`. -/
structure ViewExplorer {S V : Type}
    (M : TransitionSystem S) (view : S → V) (R : Nat → S → Prop) : Prop where
  init_real  : ∀ s, R 0 s → M.init s
  init_cover : ∀ s, M.init s → ∃ r, R 0 r ∧ view r = view s
  step_real  : ∀ k s', R (k + 1) s' → ∃ r, R k r ∧ M.next r s'
  step_cover : ∀ k r s', R k r → M.next r s' →
      ∃ j r', j ≤ k + 1 ∧ R j r' ∧ view r' = view s'

/-- **Concrete-Trace Soundness (`view_explorer_concrete_trace_sound`):**
    For ANY view function (even non-congruent!), every state `s` kept at level `k` by a
    `ViewExplorer` is genuinely reachable at depth `k` in `M` (`ReachAt M k s`) AND admits a
    concrete `ValidFiniteTrace M tr` of length `k + 1` ending at `s`. -/
theorem view_explorer_concrete_trace_sound {S V : Type}
    {M : TransitionSystem S} {view : S → V} {R : Nat → S → Prop}
    (hexp : ViewExplorer M view R) :
    ∀ k s, R k s →
      ReachAt M k s ∧
      ∃ tr, ValidFiniteTrace M (tr ++ [s]) ∧ (tr ++ [s]).length = k + 1 := by
  intro k
  induction k with
  | zero =>
    intro s hs
    have hi := hexp.init_real s hs
    exact ⟨.zero hi, [], .single hi, rfl⟩
  | succ k ih =>
    intro s' hs'
    rcases hexp.step_real k s' hs' with ⟨r, hr, hstep⟩
    rcases ih r hr with ⟨hreach, tr, htr, hlen⟩
    refine ⟨.succ hreach hstep, tr ++ [r], ?_, ?_⟩
    · have hsnoc := ValidFiniteTrace.snoc htr hstep
      simpa [List.append_assoc] using hsnoc
    · simp only [List.length_append, List.length_cons, List.length_nil] at hlen ⊢
      omega

/-- **View-Congruence Reachability Coverage (`view_congruence_reach_iff`):**
    When `view` is a `ViewCongruence`, every concrete state `s` reachable at depth `k` in `M`
    has a kept representative `r` at some depth `j ≤ k` with `view r = view s`. -/
theorem view_congruence_reach_iff {S V : Type}
    {M : TransitionSystem S} {view : S → V} {Inv : S → Prop} {R : Nat → S → Prop}
    (hcong : ViewCongruence M view Inv) (hexp : ViewExplorer M view R) :
    ∀ k s, ReachAt M k s → ∃ j r, j ≤ k ∧ R j r ∧ view r = view s := by
  intro k
  induction k with
  | zero =>
    intro s h0
    cases h0 with
    | zero hi =>
      rcases hexp.init_cover s hi with ⟨r, hr, hv⟩
      exact ⟨0, r, Nat.le_refl 0, hr, hv⟩
  | succ k ih =>
    intro s' hsucc
    cases hsucc with
    | @succ _ s _ hr hstep =>
      rcases ih s hr with ⟨j, r, hjk, hRr, hv_rs⟩
      rcases hcong.step_cong s r s' hv_rs.symm hstep with ⟨rNext, hstepR, hv_next⟩
      rcases hexp.step_cover j r rNext hRr hstepR with ⟨j', r', hj'le, hRr', hv_r'⟩
      exact ⟨j', r', by omega, hRr', hv_r'.trans hv_next.symm⟩

/-- **View-Congruence Safety Soundness & Completeness (`view_congruence_safety_sound_and_complete`):**
    Under a congruent view `view`, view-quotient BFS detects an invariant violation **if and only
    if** the full unreduced system `M` has a reachable invariant violation! -/
theorem view_congruence_safety_sound_and_complete {S V : Type}
    {M : TransitionSystem S} {view : S → V} {Inv : S → Prop} {R : Nat → S → Prop}
    (hcong : ViewCongruence M view Inv) (hexp : ViewExplorer M view R) :
    (∃ k r, R k r ∧ ¬ Inv r) ↔ (∃ k s, ReachAt M k s ∧ ¬ Inv s) := by
  constructor
  · rintro ⟨k, r, hRr, hni⟩
    exact ⟨k, r, (view_explorer_concrete_trace_sound hexp k r hRr).1, hni⟩
  · rintro ⟨k, s, hreach, hni⟩
    rcases view_congruence_reach_iff hcong hexp k s hreach with ⟨j, r, _, hRr, hv⟩
    exact ⟨j, r, hRr, fun hInvR => hni ((hcong.inv_cong r s hv).mp hInvR)⟩

/-- **View-Congruence Exact Shortest Counterexample Depth (`view_congruence_shortest_depth_exact`):**
    Under a congruent view, `k` is the shortest violation depth in the view explorer **iff**
    `k` is the shortest violation depth in `M`! -/
theorem view_congruence_shortest_depth_exact {S V : Type}
    {M : TransitionSystem S} {view : S → V} {Inv : S → Prop} {R : Nat → S → Prop}
    (hcong : ViewCongruence M view Inv) (hexp : ViewExplorer M view R) (k : Nat) :
    ((∃ r, R k r ∧ ¬ Inv r) ∧ (∀ j < k, ∀ r, R j r → Inv r)) ↔
    ((∃ s, ReachAt M k s ∧ ¬ Inv s) ∧ (∀ j < k, ∀ s, ReachAt M j s → Inv s)) := by
  have hprefix : (∀ j < k, ∀ r, R j r → Inv r) ↔ (∀ j < k, ∀ s, ReachAt M j s → Inv s) := by
    constructor
    · intro hR j hj s hreach
      rcases view_congruence_reach_iff hcong hexp j s hreach with ⟨j', r, hj'le, hRr, hv⟩
      have hInvR : Inv r := hR j' (by omega) r hRr
      exact (hcong.inv_cong r s hv).mp hInvR
    · intro hM j hj r hRr
      exact hM j hj r (view_explorer_concrete_trace_sound hexp j r hRr).1
  constructor
  · rintro ⟨⟨r, hRr, hni⟩, hpre⟩
    exact ⟨⟨r, (view_explorer_concrete_trace_sound hexp k r hRr).1, hni⟩, hprefix.mp hpre⟩
  · rintro ⟨⟨s, hreach, hni⟩, hpre⟩
    have hpreR := hprefix.mpr hpre
    rcases view_congruence_reach_iff hcong hexp k s hreach with ⟨j, r, hjk, hRr, hv⟩
    have hniR : ¬ Inv r := fun hInvR => hni ((hcong.inv_cong r s hv).mp hInvR)
    have hjeq : j = k := by
      rcases Nat.lt_or_eq_of_le hjk with hlt | heq
      · exact False.elim (hniR (hpreR j hlt r hRr))
      · exact heq
    subst hjeq
    exact ⟨⟨r, hRr, hniR⟩, hpreR⟩

/-! ### Combined Symmetry + View Quotient (RFD0007) -/

/-- **Combined Symmetry + Equivariant View Congruence (`view_symmetry_equivariant_congruence`):**
    If `M` and `Inv` are `G`-symmetric (`SymmetricSpec sym M Inv`), `view : S → V` is a
    `G`-equivariant `ViewCongruence` (`view (g • s) = g •_V view s`), and `repV : V → V` is a
    canonical orbit selector on `V`, then the combined symmetry+view quotient `fun s => repV (view s)`
    is a `ViewCongruence` for `(M, Inv)` (hence sound & complete for safety and shortest depth!). -/
theorem view_symmetry_equivariant_congruence {G S V : Type}
    {sym : SymmetryAction G S} {symV : SymmetryAction G V} {repV : V → V}
    {M : TransitionSystem S} {view : S → V} {Inv : S → Prop}
    (hsym : SymmetricSpec sym M Inv)
    (hqV : OrbitQuotient symV repV)
    (hequiv : ∀ g s, view (sym.act g s) = symV.act g (view s))
    (hcong : ViewCongruence M view Inv) :
    ViewCongruence M (fun s => repV (view s)) Inv where
  inv_cong := by
    intro s₁ s₂ hveq
    rcases hqV.rep_in_orbit (view s₁) with ⟨g₁, hg₁⟩
    rcases hqV.rep_in_orbit (view s₂) with ⟨g₂, hg₂⟩
    have hveq' : view (sym.act g₁ s₁) = view (sym.act g₂ s₂) := by
      rw [hequiv g₁ s₁, hequiv g₂ s₂, hg₁, hg₂, hveq]
    have h1 : Inv s₁ ↔ Inv (sym.act g₁ s₁) :=
      ⟨hsym.inv_sym g₁ s₁, fun h => by
        have := hsym.inv_sym (sym.inv g₁) (sym.act g₁ s₁) h
        rwa [sym.act_inv_left] at this⟩
    have h2 : Inv s₂ ↔ Inv (sym.act g₂ s₂) :=
      ⟨hsym.inv_sym g₂ s₂, fun h => by
        have := hsym.inv_sym (sym.inv g₂) (sym.act g₂ s₂) h
        rwa [sym.act_inv_left] at this⟩
    exact h1.trans ((hcong.inv_cong _ _ hveq').trans h2.symm)
  step_cong := by
    intro s₁ s₂ s₁' hveq hstep₁
    rcases hqV.rep_in_orbit (view s₁) with ⟨g₁, hg₁⟩
    rcases hqV.rep_in_orbit (view s₂) with ⟨g₂, hg₂⟩
    have hveq' : view (sym.act g₁ s₁) = view (sym.act g₂ s₂) := by
      rw [hequiv g₁ s₁, hequiv g₂ s₂, hg₁, hg₂, hveq]
    have hstepG1 : M.next (sym.act g₁ s₁) (sym.act g₁ s₁') :=
      hsym.next_sym g₁ s₁ s₁' hstep₁
    rcases hcong.step_cong (sym.act g₁ s₁) (sym.act g₂ s₂) (sym.act g₁ s₁') hveq' hstepG1 with
      ⟨t', hstepG2, hv_t'⟩
    let s₂' := sym.act (sym.inv g₂) t'
    have hstep₂ : M.next s₂ s₂' := by
      have := hsym.next_sym (sym.inv g₂) (sym.act g₂ s₂) t' hstepG2
      rwa [sym.act_inv_left] at this
    have hv_eq_orbit : OrbitEquiv symV (view s₁') (view s₂') := by
      have h1 : OrbitEquiv symV (view s₁') (view t') := ⟨g₁, by rw [← hequiv, hv_t']⟩
      have h2 : OrbitEquiv symV (view s₂') (view t') := by
        refine ⟨g₂, ?_⟩
        rw [← hequiv]
        simp only [s₂', sym.act_inv_right]
      exact h1.trans h2.symm
    exact ⟨s₂', hstep₂, hqV.rep_canonical _ _ hv_eq_orbit⟩

/-- **Commuting `view ∘ rep` Congruence (`view_symmetry_commuting_rep_congruence`):**
    When `search.rs`'s key `view (rep s)` agrees with `repV (view s)` (including all
    symmetry-invariant views where `symV.act g v = v` and `repV = id`, as well as atom-prefix
    views), `fun s => view (rep s)` is a `ViewCongruence` for `(M, Inv)`! -/
theorem view_symmetry_commuting_rep_congruence {G S V : Type}
    {sym : SymmetryAction G S} {symV : SymmetryAction G V} {rep : S → S} {repV : V → V}
    {M : TransitionSystem S} {view : S → V} {Inv : S → Prop}
    (hsym : SymmetricSpec sym M Inv)
    (hqV : OrbitQuotient symV repV)
    (hequiv : ∀ g s, view (sym.act g s) = symV.act g (view s))
    (hcomm : ∀ s, view (rep s) = repV (view s))
    (hcong : ViewCongruence M view Inv) :
    ViewCongruence M (fun s => view (rep s)) Inv := by
  have h := view_symmetry_equivariant_congruence hsym hqV hequiv hcong
  refine ⟨fun s₁ s₂ heq => h.inv_cong s₁ s₂ (by rwa [← hcomm s₁, ← hcomm s₂]), ?_⟩
  intro s₁ s₂ s₁' heq hstep
  rcases h.step_cong s₁ s₂ s₁' (by rwa [← hcomm s₁, ← hcomm s₂]) hstep with ⟨s₂', hstep₂, hveq'⟩
  exact ⟨s₂', hstep₂, by rw [hcomm s₁', hcomm s₂']; exact hveq'⟩

/-! ### Sharpness Counterexamples for Non-Congruent Views -/

/-- **Counterexample 1: Non-Congruent View Drops Safety Violation
    (`view_noncongruent_drops_violation_counterexample`):**
    Exact mechanization of `crates/spock_engine/tests/view.rs`:
    - State `(tag : Nat, bad : Bool)`, initial states `(0, false)` and `(1, true)`, `next = id`.
    - Invariant `Inv s := s.2 = false`, constant view `view _ := ()`.
    - A valid `ViewExplorer` that keeps `(0, false)` at depth 0 finds NO invariant violation
      (`∀ k r, R k r → Inv r`), even though `(1, true)` is a reachable depth-0 violation! -/
theorem view_noncongruent_drops_violation_counterexample :
    ∃ (M : TransitionSystem (Nat × Bool)) (view : Nat × Bool → Unit) (Inv : Nat × Bool → Prop)
      (R : Nat → Nat × Bool → Prop),
      ViewExplorer M view R ∧
      (∀ k r, R k r → Inv r) ∧
      (∃ s, ReachAt M 0 s ∧ ¬ Inv s) := by
  let M : TransitionSystem (Nat × Bool) := {
    init := fun s => s = (0, false) ∨ s = (1, true)
    next := fun s s' => s' = s
  }
  let view : Nat × Bool → Unit := fun _ => ()
  let Inv : Nat × Bool → Prop := fun s => s.2 = false
  let R : Nat → Nat × Bool → Prop := fun k s => k = 0 ∧ s = (0, false)
  refine ⟨M, view, Inv, R, ?_, ?_, ?_⟩
  · refine ⟨?_, ?_, ?_, ?_⟩
    · intro s ⟨_, hs⟩; exact Or.inl hs
    · intro s _; exact ⟨(0, false), ⟨rfl, rfl⟩, rfl⟩
    · intro k s' ⟨hk, _⟩; omega
    · intro k r s' ⟨hk, hr⟩ hstep
      exact ⟨0, (0, false), Nat.zero_le _, ⟨rfl, rfl⟩, rfl⟩
  · intro k r ⟨_, hr⟩; rw [hr]
  · exact ⟨(1, true), .zero (Or.inr rfl), by decide⟩

/-- Quotient transition system induced by a view `view : S → V` (existential edge abstraction:
    `v₁ →_V v₂` iff `∃ s₁ s₂, view s₁ = v₁ ∧ view s₂ = v₂ ∧ M.next s₁ s₂`). -/
def viewQuotientSystem {S V : Type} (M : TransitionSystem S) (view : S → V) :
    TransitionSystem V where
  init v    := ∃ s, M.init s ∧ view s = v
  next v v' := ∃ s s', view s = v ∧ view s' = v' ∧ M.next s s'

/-- **Counterexample 2: Non-Congruent View Breaks Liveness
    (`view_noncongruent_breaks_liveness_counterexample`):**
    Even when `view (phase, fuel) = phase` respects the liveness predicate `P(phase) := (phase = 2)`:
    - Concrete `M` over `(phase : Nat, fuel : Nat)` starts at `(0, 2)` and counts down:
      `(0, 2) → (1, 1) → (0, 0) → (2, 0)` (with terminal stutter at `(2, 0)`).
    - Every concrete weakly fair behavior of `M` MUST reach `phase = 2` (`◇(phase = 2)` holds!).
    - Yet projecting `view (phase, fuel) = phase` collapses `(0, 2)` and `(0, 0)` into a single
      view state `0`, creating a spurious 2-cycle `0 → 1 → 0 → 1 → ...` in `viewQuotientSystem M view`
      that IS weakly fair (every step is non-stuttering: `0 ≠ 1`) and NEVER reaches `phase = 2`! -/
theorem view_noncongruent_breaks_liveness_counterexample :
    ∃ (M : TransitionSystem (Nat × Nat)) (view : Nat × Nat → Nat),
      let φ : TemporalFormula Nat := .eventually (.state (fun p => p = 2))
      let φC : TemporalFormula (Nat × Nat) := .eventually (.state (fun s => s.1 = 2))
      -- On concrete `M`, EVERY weakly fair behavior satisfies `◇(phase = 2)`:
      (∀ σ, M.init (σ 0) → NextOrStutter M.next σ → WeakFair M.next σ → Satisfies σ φC) ∧
      -- On the view quotient `viewQuotientSystem M view`, a weakly fair behavior VIOLATES `◇(phase = 2)`:
      (let MQ := viewQuotientSystem M view
       ∃ τ, MQ.init (τ 0) ∧ NextOrStutter MQ.next τ ∧ WeakFair MQ.next τ ∧ ¬ Satisfies τ φ) := by
  let M : TransitionSystem (Nat × Nat) := {
    init := fun s => s = (0, 2)
    next := fun s s' =>
      (s = (0, 2) ∧ s' = (1, 1)) ∨
      (s = (1, 1) ∧ s' = (0, 0)) ∨
      (s = (0, 0) ∧ s' = (2, 0))
  }
  let view : Nat × Nat → Nat := Prod.fst
  refine ⟨M, view, ?_, ?_⟩
  · -- Concrete `M`: every state is one of `(0,2)`, `(1,1)`, `(0,0)`, `(2,0)`, and the first
    -- three all have `Enabled M.next s` with strictly decreasing fuel, so `WF` forces `(2,0)`!
    intro σ hinit hnext hwf
    have hreach : ∀ i, σ i = (0, 2) ∨ σ i = (1, 1) ∨ σ i = (0, 0) ∨ σ i = (2, 0) := by
      intro i
      induction i with
      | zero => exact Or.inl hinit
      | succ i ih =>
        rcases hnext i with hn | heq
        · rcases hn with ⟨_, h⟩ | ⟨_, h⟩ | ⟨_, h⟩
          · exact Or.inr (Or.inl h)
          · exact Or.inr (Or.inr (Or.inl h))
          · exact Or.inr (Or.inr (Or.inr h))
        · rw [heq]; exact ih
    have hstep_dec : ∀ i, NonStutterStep M.next (σ i) (σ (i + 1)) →
        (σ (i + 1)).2 < (σ i).2 ∨ (σ (i + 1)).1 = 2 := by
      intro i ⟨hn, _⟩
      rcases hn with ⟨h1, h2⟩ | ⟨h1, h2⟩ | ⟨h1, h2⟩
      · left; rw [h1, h2]; decide
      · left; rw [h1, h2]; decide
      · right; rw [h2]
    -- Show by cases on `WF`: either `¬ Enabled` holds at some `m` (which forces `σ m = (2,0)`),
    -- OR non-stuttering steps occur infinitely often (which after 3 steps must hit `(2,0)`!).
    rcases hwf with hdis | hact
    · rcases hdis 0 with ⟨m, _, hne⟩
      rcases hreach m with h | h | h | h
      · exfalso; apply hne; rw [h]; exact ⟨(1, 1), Or.inl ⟨rfl, rfl⟩, by decide⟩
      · exfalso; apply hne; rw [h]; exact ⟨(0, 0), Or.inr (Or.inl ⟨rfl, rfl⟩), by decide⟩
      · exfalso; apply hne; rw [h]; exact ⟨(2, 0), Or.inr (Or.inr ⟨rfl, rfl⟩), by decide⟩
      · exact ⟨m, by simp [Satisfies, Behavior.drop, h]⟩
    · -- Any non-stuttering step strictly decreases `rank` where `rank (0,2)=3, (1,1)=2, (0,0)=1, (2,0)=0`,
      -- and once `(2,0)` is reached, no further `M.next` step is possible!
      have hno_step_from_20 : ∀ i, σ i = (2, 0) → ¬ M.next (σ i) (σ (i + 1)) := by
        intro i hi hn
        rw [hi] at hn
        rcases hn with ⟨h, _⟩ | ⟨h, _⟩ | ⟨h, _⟩ <;> cases h
      -- Even simpler: pick 3 successive non-stuttering steps; `M.next` has no cycle, so the 3rd must end at `(2,0)`!
      let rank : Nat × Nat → Nat := fun s =>
        if s = (0, 2) then 3 else if s = (1, 1) then 2 else if s = (0, 0) then 1 else 0
      have hrank_le : ∀ i, rank (σ (i + 1)) ≤ rank (σ i) := by
        intro i
        rcases hnext i with hn | heq
        · rcases hn with ⟨h1, h2⟩ | ⟨h1, h2⟩ | ⟨h1, h2⟩ <;> rw [h1, h2] <;> decide
        · rw [heq]; exact Nat.le_refl _
      have hrank_mono : ∀ i j, i ≤ j → rank (σ j) ≤ rank (σ i) := by
        intro i j hij
        induction hij with
        | refl => exact Nat.le_refl _
        | @step m _ ih => exact Nat.le_trans (hrank_le m) ih
      have hrank_lt : ∀ i, NonStutterStep M.next (σ i) (σ (i + 1)) →
          rank (σ (i + 1)) < rank (σ i) := by
        intro i ⟨hn, _⟩
        rcases hn with ⟨h1, h2⟩ | ⟨h1, h2⟩ | ⟨h1, h2⟩ <;> rw [h1, h2] <;> decide
      rcases hact 0 with ⟨m₁, _, hs₁⟩
      rcases hact (m₁ + 1) with ⟨m₂, hm₂, hs₂⟩
      rcases hact (m₂ + 1) with ⟨m₃, hm₃, hs₃⟩
      have hr0 : rank (σ 0) = 3 := by rw [hinit]; decide
      have h1 : rank (σ (m₁ + 1)) < 3 :=
        Nat.lt_of_lt_of_le (hrank_lt m₁ hs₁) (by rw [← hr0]; exact hrank_mono 0 m₁ (Nat.zero_le _))
      have h2 : rank (σ (m₂ + 1)) < rank (σ (m₁ + 1)) :=
        Nat.lt_of_lt_of_le (hrank_lt m₂ hs₂) (hrank_mono (m₁ + 1) m₂ hm₂)
      have h3 : rank (σ (m₃ + 1)) < rank (σ (m₂ + 1)) :=
        Nat.lt_of_lt_of_le (hrank_lt m₃ hs₃) (hrank_mono (m₂ + 1) m₃ hm₃)
      have hr3 : rank (σ (m₃ + 1)) = 0 := by omega
      rcases hreach (m₃ + 1) with h | h | h | h
      · rw [h] at hr3; simp [rank] at hr3
      · rw [h] at hr3; simp [rank] at hr3
      · rw [h] at hr3; simp [rank] at hr3
      · exact ⟨m₃ + 1, by simp [Satisfies, Behavior.drop, h]⟩
  · -- On the view quotient `MQ`, alternating `0, 1, 0, 1, ...` is weakly fair and never hits `2`!
    let τ : Behavior Nat := fun i => i % 2
    have hstepQ : ∀ i, (viewQuotientSystem M view).next (τ i) (τ (i + 1)) := by
      intro i
      change ∃ s s', s.1 = i % 2 ∧ s'.1 = (i + 1) % 2 ∧ M.next s s'
      cases h : i % 2 with
      | zero =>
        have h1 : (i + 1) % 2 = 1 := by omega
        exact ⟨(0, 2), (1, 1), rfl, h1.symm, Or.inl ⟨rfl, rfl⟩⟩
      | succ k =>
        have hk : k = 0 := by omega
        subst hk
        have h1 : (i + 1) % 2 = 0 := by omega
        exact ⟨(1, 1), (0, 0), rfl, h1.symm, Or.inr (Or.inl ⟨rfl, rfl⟩)⟩
    refine ⟨τ, ⟨(0, 2), rfl, rfl⟩, fun i => Or.inl (hstepQ i), ?_, ?_⟩
    · right
      intro k
      refine ⟨k, Nat.le_refl k, hstepQ k, ?_⟩
      change (k + 1) % 2 ≠ k % 2
      omega
    · intro ⟨k, hk⟩
      simp only [Satisfies, Behavior.drop, Nat.add_zero, τ] at hk
      omega

end TypedTLA

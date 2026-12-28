import TypedTLA.Temporal
import TypedTLA.Inductive

/-!
# Typed TLA: Cone-of-Influence (COI) Dead-Field Projection

Mechanizes the soundness, completeness, shortest-counterexample preservation, concrete trace
replay, and inductive-proof equivalence of Cone-of-Influence dead-field projection over a
split state space `L × D` (live fields `L`, provably dead fields `D`):

1. **`coi_k_step_reach_iff`**: Strong bisimulation at every BFS depth `k` — a projected state
   `l` is reachable in `k` steps in `M_L` iff `(l, d)` is reachable in `k` steps in `M` for some
   dead component `d`.
2. **`coi_safety_sound_and_complete`**: Exact safety equivalence between `M` and `M_L`.
3. **`coi_shortest_violation_depth`**: Exact preservation of shortest counterexample length `k`.
4. **`coi_deadlock_sound_and_complete`** & **`coi_deadlock_at_depth_iff`**: Exact preservation
   of reachable deadlocks (with optional `Terminal` predicate) and shortest deadlock depth.
5. **`coi_trace_replay_complete`**: Every valid finite trace in `M_L` lifts to a genuine
   concrete finite trace in `M` with identical live projection (`replay_projected_trace`).
6. **`coi_inductive_sound_and_complete`**: Inductive invariance (`Init → Inv` and
   `Inv ∧ Next → Inv'`) is equivalent on `M` and `M_L` (justifying COI → EPR in `spock prove`).
7. **`coi_stutter_liveness_counterexample`**: Sharpness counterexample showing why COI is
   gated off when liveness / fairness / step-properties are present: projecting a flipping dead
   field turns a non-stuttering concrete transition into a stuttering self-loop.
-/

namespace TypedTLA

/-- A transition system `M` over `L × D` (live × dead fields) admits a valid COI projection
to `M_L` over `L` when dead fields never affect `init`, `next`'s live transitions, `Inv`, or
`Terminal`, and dead-field writes always succeed (are total & type-safe). -/
structure CoiValid {L D : Type}
    (M : TransitionSystem (L × D)) (Inv : (L × D) → Prop) (Term : (L × D) → Prop)
    (M_L : TransitionSystem L) (Inv_L : L → Prop) (Term_L : L → Prop) : Prop where
  init_proj : ∀ s, M.init s → M_L.init s.1
  init_lift : ∀ l, M_L.init l → ∃ d, M.init (l, d)
  next_proj : ∀ s s', M.next s s' → M_L.next s.1 s'.1
  next_lift : ∀ l d l', M_L.next l l' → ∃ d', M.next (l, d) (l', d')
  inv_proj  : ∀ s, Inv s ↔ Inv_L s.1
  term_proj : ∀ s, Term s ↔ Term_L s.1

/-- Exact `k`-step reachability (strict `M.next` steps, matching BFS depth `k`). -/
inductive ReachAt {S : Type} (M : TransitionSystem S) : Nat → S → Prop where
  | zero {s} : M.init s → ReachAt M 0 s
  | succ {k s s'} : ReachAt M k s → M.next s s' → ReachAt M (k + 1) s'

/-- A state `s` is a non-terminal deadlock in `M` iff it has no `M.next` successor and
does not satisfy `Term`. -/
def IsDeadlock {S : Type} (M : TransitionSystem S) (Term : S → Prop) (s : S) : Prop :=
  (∀ s', ¬ M.next s s') ∧ ¬ Term s

/-- A finite concrete trace `tr = [s₀, s₁, ..., s_k]` is valid in `M`. -/
inductive ValidFiniteTrace {S : Type} (M : TransitionSystem S) : List S → Prop where
  | single {s₀} : M.init s₀ → ValidFiniteTrace M [s₀]
  | snoc {tr s s'} :
      ValidFiniteTrace M (tr ++ [s]) →
      M.next s s' →
      ValidFiniteTrace M (tr ++ [s, s'])

/-- Inductive invariance of `Inv` on `M` (initiation + consecution). -/
def IsInductive {S : Type} (M : TransitionSystem S) (Inv : S → Prop) : Prop :=
  (∀ s, M.init s → Inv s) ∧ (∀ s s', Inv s → M.next s s' → Inv s')

/-- **COI Depth-Preserving Strong Bisimulation (`coi_k_step_reach_iff`):**
For every BFS depth `k` and live state `l`, `l` is reachable at depth `k` in `M_L`
iff `(l, d)` is reachable at depth `k` in `M` for some dead component `d`. -/
theorem coi_k_step_reach_iff {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L) :
    ∀ k l, (∃ d, ReachAt M k (l, d)) ↔ ReachAt M_L k l := by
  intro k
  induction k with
  | zero =>
    intro l
    constructor
    · rintro ⟨d, h0⟩
      cases h0 with
      | zero hi => exact .zero (h.init_proj (l, d) hi)
    · intro h0
      cases h0 with
      | zero hi =>
        rcases h.init_lift l hi with ⟨d, hdi⟩
        exact ⟨d, .zero hdi⟩
  | succ k ih =>
    intro l'
    constructor
    · rintro ⟨d', hs⟩
      cases hs with
      | @succ _ s _ hr hstep =>
        have hrl : ReachAt M_L k s.1 := (ih s.1).mp ⟨s.2, hr⟩
        exact .succ hrl (h.next_proj s (l', d') hstep)
    · intro hs
      cases hs with
      | @succ _ l _ hrl hstep =>
        rcases (ih l).mpr hrl with ⟨d, hr⟩
        rcases h.next_lift l d l' hstep with ⟨d', hstepC⟩
        exact ⟨d', .succ hr hstepC⟩

/-- Stuttering-closed reachability in `M` projects and lifts identically. -/
theorem coi_reachable_iff {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L) :
    ∀ l, (∃ d, Reachable M.init M.next (l, d)) ↔ Reachable M_L.init M_L.next l := by
  intro l
  constructor
  · rintro ⟨d, hr⟩
    have aux : ∀ s, Reachable M.init M.next s → Reachable M_L.init M_L.next s.1 := by
      intro s hs
      induction hs with
      | init hi => exact .init (h.init_proj _ hi)
      | step _ hst ihs =>
        rcases hst with hn | rfl
        · exact .step ihs (Or.inl (h.next_proj _ _ hn))
        · exact ihs
    exact aux (l, d) hr
  · intro hrl
    induction hrl with
    | init hi =>
      rcases h.init_lift _ hi with ⟨d, hdi⟩
      exact ⟨d, .init hdi⟩
    | step _ hst ih =>
      rcases ih with ⟨d, hr⟩
      rcases hst with hn | rfl
      · rcases h.next_lift _ d _ hn with ⟨d', hstepC⟩
        exact ⟨d', .step hr (Or.inl hstepC)⟩
      · exact ⟨d, hr⟩

/-- **COI Safety Soundness & Completeness (`coi_safety_sound_and_complete`):**
`M` has a reachable `Inv` violation iff `M_L` has a reachable `Inv_L` violation. -/
theorem coi_safety_sound_and_complete {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L) :
    (∃ s, Reachable M.init M.next s ∧ ¬ Inv s) ↔
    (∃ l, Reachable M_L.init M_L.next l ∧ ¬ Inv_L l) := by
  constructor
  · rintro ⟨⟨l, d⟩, hr, hni⟩
    refine ⟨l, (coi_reachable_iff h l).mp ⟨d, hr⟩, ?_⟩
    intro hi
    exact hni ((h.inv_proj (l, d)).mpr hi)
  · rintro ⟨l, hrl, hni⟩
    rcases (coi_reachable_iff h l).mpr hrl with ⟨d, hr⟩
    refine ⟨(l, d), hr, ?_⟩
    intro hi
    exact hni ((h.inv_proj (l, d)).mp hi)

/-- **COI Shortest Counterexample Depth Preservation (`coi_shortest_violation_depth`):**
For every BFS depth `k`, `M` has a depth-`k` violation iff `M_L` has a depth-`k` violation. -/
theorem coi_shortest_violation_depth {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L) (k : Nat) :
    (∃ s, ReachAt M k s ∧ ¬ Inv s) ↔
    (∃ l, ReachAt M_L k l ∧ ¬ Inv_L l) := by
  constructor
  · rintro ⟨⟨l, d⟩, hr, hni⟩
    refine ⟨l, (coi_k_step_reach_iff h k l).mp ⟨d, hr⟩, ?_⟩
    intro hi
    exact hni ((h.inv_proj (l, d)).mpr hi)
  · rintro ⟨l, hrl, hni⟩
    rcases (coi_k_step_reach_iff h k l).mpr hrl with ⟨d, hr⟩
    refine ⟨(l, d), hr, ?_⟩
    intro hi
    exact hni ((h.inv_proj (l, d)).mp hi)

/-- Deadlock predicates agree across `(l, d)` and `l`. -/
theorem coi_isDeadlock_iff {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L) (l : L) (d : D) :
    IsDeadlock M Term (l, d) ↔ IsDeadlock M_L Term_L l := by
  constructor
  · rintro ⟨hno, hnt⟩
    refine ⟨?_, fun ht => hnt ((h.term_proj (l, d)).mpr ht)⟩
    intro l' hstep
    rcases h.next_lift l d l' hstep with ⟨d', hstepC⟩
    exact hno (l', d') hstepC
  · rintro ⟨hno, hnt⟩
    refine ⟨?_, fun ht => hnt ((h.term_proj (l, d)).mp ht)⟩
    intro s' hstepC
    exact hno s'.1 (h.next_proj (l, d) s' hstepC)

/-- **COI Deadlock Soundness & Completeness (`coi_deadlock_sound_and_complete`):**
`M` has a reachable deadlock iff `M_L` has a reachable deadlock. -/
theorem coi_deadlock_sound_and_complete {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L) :
    (∃ s, Reachable M.init M.next s ∧ IsDeadlock M Term s) ↔
    (∃ l, Reachable M_L.init M_L.next l ∧ IsDeadlock M_L Term_L l) := by
  constructor
  · rintro ⟨⟨l, d⟩, hr, hdl⟩
    exact ⟨l, (coi_reachable_iff h l).mp ⟨d, hr⟩, (coi_isDeadlock_iff h l d).mp hdl⟩
  · rintro ⟨l, hrl, hdl⟩
    rcases (coi_reachable_iff h l).mpr hrl with ⟨d, hr⟩
    exact ⟨(l, d), hr, (coi_isDeadlock_iff h l d).mpr hdl⟩

/-- **COI Shortest Deadlock Depth Preservation (`coi_deadlock_at_depth_iff`):** -/
theorem coi_deadlock_at_depth_iff {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L) (k : Nat) :
    (∃ s, ReachAt M k s ∧ IsDeadlock M Term s) ↔
    (∃ l, ReachAt M_L k l ∧ IsDeadlock M_L Term_L l) := by
  constructor
  · rintro ⟨⟨l, d⟩, hr, hdl⟩
    exact ⟨l, (coi_k_step_reach_iff h k l).mp ⟨d, hr⟩, (coi_isDeadlock_iff h l d).mp hdl⟩
  · rintro ⟨l, hrl, hdl⟩
    rcases (coi_k_step_reach_iff h k l).mpr hrl with ⟨d, hr⟩
    exact ⟨(l, d), hr, (coi_isDeadlock_iff h l d).mpr hdl⟩

/-- **COI Concrete Trace Replay Completeness (`coi_trace_replay_complete`):**
Every valid finite trace `tr` in the COI-projected model `M_L` lifts to a genuine concrete
valid finite trace `ctr` in the original model `M` whose live projection is `tr`. -/
theorem coi_trace_replay_complete {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L) {tr : List L}
    (htr : ValidFiniteTrace M_L tr) :
    ∃ ctr : List (L × D), ValidFiniteTrace M ctr ∧ ctr.map Prod.fst = tr := by
  induction htr with
  | @single l₀ hi =>
    rcases h.init_lift l₀ hi with ⟨d₀, hdi⟩
    exact ⟨[(l₀, d₀)], .single hdi, rfl⟩
  | @snoc pref l l' hpref hstep ih =>
    rcases ih with ⟨ctr, hctr, hmap⟩
    -- Extract the last concrete state `(l, d)` from `ctr` using `ctr.map Prod.fst = pref ++ [l]`.
    cases hctr with
    | @single s₀ hi₀ =>
      have hlen : (pref ++ [l]).length = 1 := by rw [← hmap]; rfl
      have hprefEmpty : pref = [] := by
        cases pref with
        | nil => rfl
        | cons x xs => simp at hlen
      subst hprefEmpty
      have hs0 : s₀.1 = l := by simpa using hmap
      rcases s₀ with ⟨l0, d0⟩
      simp at hs0
      subst hs0
      rcases h.next_lift l0 d0 l' hstep with ⟨d', hstepC⟩
      refine ⟨[(l0, d0), (l', d')], ?_, by simp⟩
      exact ValidFiniteTrace.snoc (tr := []) (.single hi₀) hstepC
    | @snoc cpref cs₀ cs₁ hprev hstPrev =>
      have hlastEq : (cpref ++ [cs₀, cs₁]).map Prod.fst = pref ++ [l] := hmap
      have hcs1 : cs₁.1 = l := by
        have h1 := congrArg List.getLast? hlastEq
        simp at h1
        exact h1
      rcases cs₁ with ⟨l1, d1⟩
      simp at hcs1
      subst hcs1
      rcases h.next_lift l1 d1 l' hstep with ⟨d', hstepC⟩
      refine ⟨(cpref ++ [cs₀]) ++ [(l1, d1), (l', d')], ?_, ?_⟩
      · have hprev' : ValidFiniteTrace M ((cpref ++ [cs₀]) ++ [(l1, d1)]) := by
          simpa [List.append_assoc] using ValidFiniteTrace.snoc hprev hstPrev
        exact ValidFiniteTrace.snoc hprev' hstepC
      · have hfront : (cpref ++ [cs₀]).map Prod.fst = pref := by
          have h2 : (cpref ++ [cs₀]).map Prod.fst ++ [l1] = pref ++ [l1] := by
            simpa [List.map_append, List.append_assoc] using hlastEq
          exact (List.append_inj_left' h2 rfl)
        rw [List.map_append, hfront]
        rfl

/-- **COI Inductive Proof Soundness & Completeness (`coi_inductive_sound_and_complete`):**
An invariant `Inv` is inductive for `M` iff `Inv_L` is inductive for `M_L`
(justifies applying COI before the in-process EPR prover in `spock prove`). -/
theorem coi_inductive_sound_and_complete {L D : Type}
    {M : TransitionSystem (L × D)} {Inv Term : (L × D) → Prop}
    {M_L : TransitionSystem L} {Inv_L Term_L : L → Prop}
    (h : CoiValid M Inv Term M_L Inv_L Term_L)
    (hNonEmptyDead : Nonempty D) :
    IsInductive M Inv ↔ IsInductive M_L Inv_L := by
  constructor
  · rintro ⟨hInit, hStep⟩
    refine ⟨?_, ?_⟩
    · intro l hiL
      rcases h.init_lift l hiL with ⟨d, hi⟩
      exact (h.inv_proj (l, d)).mp (hInit (l, d) hi)
    · intro l l' hInvL hNextL
      rcases hNonEmptyDead with ⟨d⟩
      rcases h.next_lift l d l' hNextL with ⟨d', hNext⟩
      have hInv : Inv (l, d) := (h.inv_proj (l, d)).mpr hInvL
      exact (h.inv_proj (l', d')).mp (hStep (l, d) (l', d') hInv hNext)
  · rintro ⟨hInitL, hStepL⟩
    refine ⟨?_, ?_⟩
    · intro s hi
      exact (h.inv_proj s).mpr (hInitL s.1 (h.init_proj s hi))
    · intro s s' hInv hNext
      have hInvL : Inv_L s.1 := (h.inv_proj s).mp hInv
      exact (h.inv_proj s').mpr (hStepL s.1 s'.1 hInvL (h.next_proj s s' hNext))

/-- **Sharpness Counterexample (`coi_stutter_liveness_counterexample`):**
Why COI is disabled when liveness / fairness / step-properties are checked:
A concrete system over `Unit × Bool` whose dead `Bool` flips `false ↔ true` has a
*non-stuttering* step `((), false) → ((), true)` (`s ≠ s'`), whereas its COI projection over
`Unit` collapses that step into a *stuttering* self-loop `() → ()` (`l = l'`), breaking
stuttering-sensitive fairness (`WF(Next)`) and step properties (`⟨Next⟩_v`). -/
theorem coi_stutter_liveness_counterexample :
    let M : TransitionSystem (Unit × Bool) :=
      { init := fun s => s = ((), false),
        next := fun s s' => s'.1 = s.1 ∧ s'.2 = !s.2 }
    let M_L : TransitionSystem Unit :=
      { init := fun _ => True,
        next := fun _ _ => True }
    CoiValid M (fun _ => True) (fun _ => False) M_L (fun _ => True) (fun _ => False) ∧
    (M.next ((), false) ((), true) ∧ ((), false) ≠ ((), true)) ∧
    (M_L.next () () ∧ (() : Unit) = ()) := by
  refine ⟨?_, ?_, trivial, rfl⟩
  · refine ⟨fun _ _ => trivial, fun _ _ => ⟨false, rfl⟩, fun _ _ _ => trivial,
            fun l d _ _ => ⟨!d, rfl, rfl⟩, fun _ => Iff.rfl, fun _ => Iff.rfl⟩
  · refine ⟨⟨rfl, rfl⟩, ?_⟩
    intro heq
    cases heq

/-! ### Non-Vacuity & Adversarial Sharpness Witnesses -/

/-- **Non-Vacuity Witness (`coi_nonvacuous_witness`):**
Inhabits `CoiValid` on a concrete system `M` over `Nat × Bool` with strict state collapse
(two distinct reachable concrete states `(0, false)` and `(0, true)` project to the same live
state `0`), proving that `coi_safety_sound_and_complete`, `coi_shortest_violation_depth`,
and `coi_deadlock_sound_and_complete` are all non-vacuous. -/
theorem coi_nonvacuous_witness :
    let M : TransitionSystem (Nat × Bool) :=
      { init := fun s => s = (0, false)
        next := fun s s' => s.1 < 2 ∧ (s' = (s.1 + 1, !s.2) ∨ s' = (s.1, !s.2)) }
    let M_L : TransitionSystem Nat :=
      { init := fun l => l = 0
        next := fun l l' => l < 2 ∧ (l' = l + 1 ∨ l' = l) }
    let Inv_L : Nat → Prop := fun l => l < 2
    let Inv : (Nat × Bool) → Prop := fun s => Inv_L s.1
    let Term_L : Nat → Prop := fun _ => False
    let Term : (Nat × Bool) → Prop := fun s => Term_L s.1
    CoiValid M Inv Term M_L Inv_L Term_L ∧
    -- Strict quotient collapse: two distinct reachable concrete states share live projection `0`:
    (Reachable M.init M.next (0, false) ∧ Reachable M.init M.next (0, true)) ∧
    -- Non-trivial violation at exact shortest depth 2 in both `M` and `M_L`:
    (∃ l, ReachAt M_L 2 l ∧ ¬ Inv_L l) ∧
    (∀ l, ReachAt M_L 1 l → Inv_L l) ∧
    (∃ s, ReachAt M 2 s ∧ ¬ Inv s) ∧
    (∀ s, ReachAt M 1 s → Inv s) ∧
    -- Non-trivial reachable deadlock in `M`:
    (∃ s, Reachable M.init M.next s ∧ IsDeadlock M Term s) := by
  intro M M_L Inv_L Inv Term_L Term
  have hValid : CoiValid M Inv Term M_L Inv_L Term_L := by
    refine ⟨?_, ?_, ?_, ?_, fun _ => Iff.rfl, fun _ => Iff.rfl⟩
    · intro ⟨l, d⟩ h; exact congrArg Prod.fst h
    · intro l hl; subst hl; exact ⟨false, rfl⟩
    · intro ⟨l, d⟩ ⟨l', d'⟩ ⟨hlt, hstep⟩
      refine ⟨hlt, ?_⟩
      rcases hstep with h1 | h2
      · left; simpa using congrArg Prod.fst h1
      · right; simpa using congrArg Prod.fst h2
    · intro l d l' ⟨hlt, hstep⟩
      refine ⟨!d, hlt, ?_⟩
      rcases hstep with rfl | rfl
      · exact Or.inl rfl
      · exact Or.inr rfl
  have hReach0F : Reachable M.init M.next (0, false) := .init rfl
  have hReach0T : Reachable M.init M.next (0, true) :=
    .step hReach0F (Or.inl ⟨by decide, Or.inr rfl⟩)
  have hML2 : ReachAt M_L 2 2 :=
    .succ (.succ (.zero rfl) ⟨by decide, Or.inl rfl⟩) ⟨by decide, Or.inl rfl⟩
  have hML1_ok : ∀ l, ReachAt M_L 1 l → Inv_L l := by
    intro l h1
    cases h1 with
    | succ h0 hst =>
      cases h0 with
      | zero hinit =>
        subst hinit
        rcases hst with ⟨_, rfl | rfl⟩ <;> decide
  have hM2 : ∃ s, ReachAt M 2 s ∧ ¬ Inv s :=
    (coi_shortest_violation_depth hValid 2).mpr ⟨2, hML2, by decide⟩
  have hM1_ok : ∀ s, ReachAt M 1 s → Inv s := by
    intro s hs
    have hl : ReachAt M_L 1 s.1 := (coi_k_step_reach_iff hValid 1 s.1).mp ⟨s.2, hs⟩
    exact hML1_ok s.1 hl
  have hDeadL : ∃ l, Reachable M_L.init M_L.next l ∧ IsDeadlock M_L Term_L l := by
    refine ⟨2, ?_, ?_, id⟩
    · exact .step (.step (.init rfl) (Or.inl ⟨by decide, Or.inl rfl⟩))
        (Or.inl ⟨by decide, Or.inl rfl⟩)
    · intro l' ⟨hlt, _⟩
      exact absurd hlt (by decide)
  have hDeadM : ∃ s, Reachable M.init M.next s ∧ IsDeadlock M Term s :=
    (coi_deadlock_sound_and_complete hValid).mpr hDeadL
  exact ⟨hValid, ⟨hReach0F, hReach0T⟩, ⟨2, hML2, by decide⟩, hML1_ok, hM2, hM1_ok, hDeadM⟩

/-- **Adversarial Sharpness Witness (`coi_dead_guard_violation_counterexample`):**
If a dead field `d` guards a transition (violating `CoiValid.step_lift`), projecting `d` out
can create a FALSE POSITIVE violation, proving that `CoiValid.step_lift` is essential. -/
theorem coi_dead_guard_violation_counterexample :
    let M : TransitionSystem (Bool × Bool) :=
      { init := fun s => s = (false, false)
        next := fun s s' => s.2 = true ∧ s' = (true, true) }
    let M_L : TransitionSystem Bool :=
      { init := fun l => l = false
        next := fun _ l' => l' = true }
    let Inv : Bool → Prop := fun l => l = false
    (∀ s, Reachable M.init M.next s → Inv s.1) ∧
    (∃ l, Reachable M_L.init M_L.next l ∧ ¬ Inv l) := by
  intro M M_L Inv
  have heq : ∀ x, Reachable M.init M.next x → x = (false, false) := by
    intro x hx
    induction hx with
    | init hi => exact hi
    | step _ hs2 ih2 =>
      rcases hs2 with ⟨hd, _⟩ | rfl
      · rw [ih2] at hd; cases hd
      · exact ih2
  constructor
  · intro s hr; rw [heq s hr]
  · exact ⟨true, .step (.init rfl) (Or.inl rfl), by decide⟩

end TypedTLA

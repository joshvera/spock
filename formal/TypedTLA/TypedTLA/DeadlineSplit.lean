import TypedTLA.Bounded

/-!
# Two ways to miss a response deadline

Adapted from Josh Vera's Vrai DeadlineSplit, commit
618409aff5db815e4f5f0f46e999e7b2b9165d03 (MIT, see VRAI-LICENSE).
Here both positions are absolute indices on the same progressing behavior.
The clock starts at the trigger and counts changes, including the edge into
the cut. A state goal first true at a crossing arrives too late. A goal true
at a deadlock within budget arrives in time.
-/

namespace TypedTLA.DeadlineSplit

variable {S : Type} {M : TransitionSystem S} {s : S} {σ : Behavior S} {t k i : Nat}
  {P Q : S → Prop}

/-- The first over-budget position. The goal is absent strictly before it. -/
def Crossing (σ : Behavior S) (t k : Nat) (Q : S → Prop) (i : Nat) : Prop :=
  t ≤ i ∧ k < changesBetween σ t i ∧
    ∀ j, t ≤ j → j < i → changesBetween σ t j ≤ k ∧ ¬ Q (σ j)

/-- A terminal position within budget. The goal is absent through the cut. -/
def Parked (M : TransitionSystem S) (σ : Behavior S) (t k : Nat) (Q : S → Prop) (i : Nat) : Prop :=
  t ≤ i ∧ changesBetween σ t i ≤ k ∧ ¬ Enabled M.next (σ i) ∧
    ∀ j, t ≤ j → j ≤ i → ¬ Q (σ j)

private theorem maximum_count (bounded : ∀ j, t ≤ j → changesBetween σ t j ≤ k) :
    ∃ i, t ≤ i ∧ ∀ j, t ≤ j → changesBetween σ t j ≤ changesBetween σ t i := by
  induction k with
  | zero => exact ⟨t, Nat.le_refl _, by rw [changesBetween_self]; exact bounded⟩
  | succ k ih =>
    by_cases hit : ∃ i, t ≤ i ∧ changesBetween σ t i = k + 1
    · obtain ⟨i, le, eq⟩ := hit
      exact ⟨i, le, by rw [eq]; exact bounded⟩
    · apply ih
      intro j le
      have ne : changesBetween σ t j ≠ k + 1 := fun eq => hit ⟨j, le, eq⟩
      have := bounded j le
      omega

/-- Once the count stops increasing, weak fairness of Next rules out an enabled exit. -/
private theorem terminal_of_max (progress : WeakFair M.next σ) (le : t ≤ i)
    (top : ∀ j, t ≤ j → changesBetween σ t j ≤ changesBetween σ t i) :
    ¬ Enabled M.next (σ i) := by
  have stable (m : Nat) (hm : i ≤ m) : σ m = σ i := by
    have bound := top m (Nat.le_trans le hm)
    rw [changesBetween_split σ le hm] at bound
    exact changesBetween_zero_eq σ hm (by omega)
  rcases progress with disabled | steps
  · obtain ⟨m, hm, dead⟩ := disabled i
    rw [stable m hm] at dead
    exact dead
  · obtain ⟨m, hm, _, diff⟩ := steps i
    exact False.elim (diff ((stable (m + 1) (by omega)).trans (stable m hm).symm))

private theorem terminal_persists (runs : NextOrStutter M.next σ)
    (dead : ¬ Enabled M.next (σ i)) {m : Nat} (le : i ≤ m) : σ m = σ i := by
  obtain ⟨d, rfl⟩ := Nat.exists_eq_add_of_le le
  clear le
  induction d with
  | zero => rfl
  | succ d ih =>
    have move := runs (i + d)
    rw [ih] at move
    exact move.elim (fun edge => Classical.byContradiction fun ne => dead ⟨_, edge, ne⟩) id

/-- The same trigger must start the clock and the search for a response. -/
theorem miss_iff (run : ProgressValid M s σ) :
    ¬ (P (σ t) → ∃ j, t ≤ j ∧ changesBetween σ t j ≤ k ∧ Q (σ j)) ↔
    P (σ t) ∧ ∃ i, Crossing σ t k Q i ∨ Parked M σ t k Q i := by
  constructor
  · intro miss
    have trigger : P (σ t) :=
      Classical.byContradiction fun no => miss fun h => False.elim (no h)
    have absent (j : Nat) (le : t ≤ j) (few : changesBetween σ t j ≤ k) : ¬ Q (σ j) :=
      fun goal => miss fun _ => ⟨j, le, few, goal⟩
    refine ⟨trigger, ?_⟩
    by_cases over : ∃ j, t ≤ j ∧ k < changesBetween σ t j
    · obtain ⟨n, hn⟩ := over
      obtain ⟨i, _, ⟨le, high⟩, before⟩ :=
        least_nat_witness (Q := fun j => t ≤ j ∧ k < changesBetween σ t j) hn
      refine ⟨i, .inl ⟨le, high, ?_⟩⟩
      intro j hj lt
      have few := Nat.le_of_not_gt fun h => before j lt ⟨hj, h⟩
      exact ⟨few, absent j hj few⟩
    · have bounded : ∀ j, t ≤ j → changesBetween σ t j ≤ k :=
        fun j le => Nat.le_of_not_gt fun high => over ⟨j, le, high⟩
      obtain ⟨i, le, top⟩ := maximum_count bounded
      exact ⟨i, .inr ⟨le, bounded i le, terminal_of_max run.2 le top,
        fun j hj _ => absent j hj (bounded j hj)⟩⟩
  · rintro ⟨trigger, i, witness⟩ response
    obtain ⟨j, hj, few, goal⟩ := response trigger
    rcases witness with ⟨le, high, before⟩ | ⟨_, _, dead, through⟩
    · by_cases lt : j < i
      · exact (before j hj lt).2 goal
      · exact Nat.not_lt_of_ge (Nat.le_trans
          (changesBetween_mono_right σ le (Nat.le_of_not_lt lt)) few) high
    · by_cases le : j ≤ i
      · exact through j hj le goal
      · have same := terminal_persists run.1.2 dead (Nat.le_of_not_ge le)
        rw [same] at goal
        exact through i (by omega) (Nat.le_refl i) goal

/-- Failure of the bounded response check on reachable states in RFD0012. -/
theorem dp_failure_iff (M : TransitionSystem S) (k : Nat) (P Q : S → Prop) (s : S) :
    ¬ (∀ u, ReachableFrom M.next s u → P u → boundedAF M Q k u) ↔
    ∃ σ, ProgressValid M s σ ∧ ∃ t, P (σ t) ∧
      ∃ i, Crossing σ t k Q i ∨ Parked M σ t k Q i := by
  rw [← leadsToWithin_iff_dp, Classical.not_forall]
  apply exists_congr
  intro σ
  rw [Classical.not_imp]
  apply and_congr_right
  intro run
  simp only [SatisfiesBounded, Nat.zero_le, forall_const]
  rw [Classical.not_forall]
  exact exists_congr fun t => miss_iff (P := P) (Q := Q) (t := t) (k := k) run

/-- Follow the only change from false to true, then stutter at a deadlock.
The response arrives at the first crossing for budget zero, in time for budget
one. A trigger at true cannot use the earlier false state as a response. -/
theorem boundary_witness :
    let M : TransitionSystem Bool := ⟨(· = false), fun a b => a = false ∧ b = true⟩
    let σ := consBehavior false (constBehavior true)
    ProgressValid M false σ ∧
    Crossing σ 0 0 (· = true) 1 ∧
    SatisfiesBounded σ 0 (.leadsToWithin 1 (.state (· = false)) (.state (· = true))) ∧
    Parked M σ 1 1 (· = false) 1 := by
  intro M σ
  have dead : ¬ Enabled M.next true := by simp [Enabled, NonStutterStep, M]
  have step : changesBetween σ 0 1 = 1 := by
    simp [σ, constBehavior, changesBetween, countChangesFrom, consBehavior]
  refine ⟨progressValid_cons (.inl ⟨rfl, rfl⟩)
    (constBehavior_progressValid_of_deadlock M dead), ?_, ?_, ?_⟩
  · refine ⟨by omega, by omega, ?_⟩
    intro j _ hj
    have : j = 0 := by omega
    subst j
    simp [changesBetween_self, σ, consBehavior]
  · intro t _ trigger
    cases t with
    | zero => exact ⟨1, by omega, by omega, rfl⟩
    | succ t => cases trigger
  · refine ⟨Nat.le_refl _, by simp [changesBetween_self], dead, ?_⟩
    intro j hj le
    have : j = 1 := by omega
    subst j
    decide

/-- Without progress, waiting forever at an enabled state misses the response
without crossing a deadline or reaching a terminal state. -/
theorem progress_required :
    let M : TransitionSystem Bool := ⟨(· = false), fun a b => a = false ∧ b = true⟩
    let σ := constBehavior false
    ValidFrom M false σ ∧ ¬ ProgressValid M false σ ∧
    ¬ SatisfiesBounded σ 0 (.leadsToWithin 1 (.state (· = false)) (.state (· = true))) ∧
    ¬ ∃ i, Crossing σ 0 1 (· = true) i ∨ Parked M σ 0 1 (· = true) i := by
  intro M σ
  have enabled (j : Nat) : Enabled M.next (σ j) := ⟨true, ⟨rfl, rfl⟩, by simp [σ, constBehavior]⟩
  refine ⟨constBehavior_validFrom M false, ?_, ?_, ?_⟩
  · rintro ⟨_, disabled | steps⟩
    · obtain ⟨m, _, dead⟩ := disabled 0
      exact dead (enabled m)
    · obtain ⟨_, _, _, diff⟩ := steps 0
      exact diff rfl
  · intro sat
    obtain ⟨_, _, _, goal⟩ := sat 0 (Nat.le_refl _) rfl
    cases goal
  · have zero (i : Nat) : changesBetween σ 0 i = 0 := by
      simp only [changesBetween, Nat.sub_zero]
      induction i with
      | zero => rfl
      | succ i ih => rw [countChangesFrom, ih]; simp [σ, constBehavior]
    rintro ⟨i, ⟨_, high, _⟩ | ⟨_, _, dead, _⟩⟩
    · rw [zero] at high
      omega
    · exact dead (enabled i)

end TypedTLA.DeadlineSplit

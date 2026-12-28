import TypedTLA.TemporalOps
import TypedTLA.Eval

/-!
# Which source contracts do the reductions implement?

Compare Specifying Systems §16.2.4 (p. 316), RFD0027's prefix operator and
RFD0001's short-circuit evaluation and fairness on a view. These statements
separate total mathematical predicates from demanded computations that fail.
-/

namespace TypedTLA

/-- The book's definition on a common domain of behaviors. In particular
the empty prefix uses existential satisfaction, even for an impossible F. -/
def TlaWhilePlus {S : Type} (F G : Behavior S → Prop) (σ : Behavior S) : Prop :=
  let sat := fun n (P : Behavior S → Prop) =>
    ∃ τ : Behavior S, (∀ i, i < n → τ i = σ i) ∧ P τ
  (F σ → G σ) ∧ ∀ n : Nat, sat n F → sat (n + 1) G

/-- The two obligations that migration must preserve. -/
theorem tlaWhilePlus_iff {S : Type} (F G : Behavior S → Prop) (σ : Behavior S) :
    TlaWhilePlus F G σ ↔ Guarantees F G σ ∧ (F σ → G σ) := by
  have sat (n : Nat) (P : Behavior S → Prop) :
      (∃ τ : Behavior S, (∀ i, i < n → τ i = σ i) ∧ P τ) ↔ PrefExt P σ n := by
    constructor <;> rintro ⟨τ, h, hp⟩ <;> exact ⟨τ, fun i hi => (h i hi).symm, hp⟩
  simp only [TlaWhilePlus, sat, Guarantees]
  exact and_comm

theorem tlaWhilePlus_of_safety {S : Type} (F G : Behavior S → Prop)
    (safe : IsSafety G) (σ : Behavior S) :
    TlaWhilePlus F G σ ↔ Guarantees F G σ := by
  rw [tlaWhilePlus_iff]
  exact ⟨And.left, fun h => ⟨h, guarantees_implies_imp_of_safety safe h⟩⟩

/-- The observable bit stays false. Every finite prefix still allows
a future true bit. Compare migrate_soundness.rs, NoProgress. -/
theorem whilePlus_progress_counterexample :
    let σ : Behavior Bool := fun _ => false
    let F := fun τ : Behavior Bool => ∀ i, τ i = false
    let G := fun τ : Behavior Bool => Satisfies τ (.eventually (.state (· = true)))
    Guarantees F G σ ∧ ¬ TlaWhilePlus F G σ := by
  intro σ F G
  refine ⟨(guarantees_eventually_state_iff F (· = true) σ).mpr (fun _ => ⟨true, rfl⟩), ?_⟩
  intro h
  have progress := ((tlaWhilePlus_iff F G σ).mp h).2 (fun _ => rfl)
  simp [G, Satisfies, Behavior.drop, σ] at progress

/-- The model inhabits a fair initial state with b=false. Projecting
evaluation to the predicate "returned true" loses the distinction between
vacuity and error, even if one checks every state in the domain. -/
theorem vacuity_requires_definedness :
    let env : Bool → ValEnv := fun b _ => some (.bool b)
    let partialAtom := Expr.or (.var "b") (.eq (.div (.intLit 1) (.intLit 0)) (.intLit 0))
    let masked := Expr.and (.boolLit false) partialAtom
    let demanded := Expr.and partialAtom (.boolLit false)
    (∀ b, eval (env b) masked = .ok (.bool false)) ∧
    (∀ b, eval (env b) masked = .ok (.bool true) ↔
          eval (env b) demanded = .ok (.bool true)) ∧
    eval (env false) demanded = .err ∧ eval (env true) demanded = .ok (.bool false) := by
  intro env partialAtom masked demanded
  refine ⟨fun _ => rfl, ?_, rfl, rfl⟩
  intro b
  cases b <;> decide

/-- RFD0001: apply the same projection to enabledness and taken steps.
An action may have successors outside the model's Next relation. -/
def changesOn {S V : Type} (A : S → S → Prop) (view : S → V) (s t : S) : Prop :=
  A s t ∧ view t ≠ view s

theorem taken_on_view {S V : Type} (A : S → S → Prop) (view : S → V) (s t : S) :
    NonStutterStep (changesOn A view) s t ↔ A s t ∧ view t ≠ view s :=
  ⟨And.left, fun h => ⟨h, fun eq => h.2 (congrArg view eq)⟩⟩

theorem enabled_on_view {S V : Type} (A : S → S → Prop) (view : S → V) (s : S) :
    Enabled (changesOn A view) s ↔ ∃ t, A s t ∧ view t ≠ view s := by
  simp only [Enabled, taken_on_view]

/-- The 0,1 cycle in fairness_oracle.py never reaches 2. Serving 0 is
invisible, serving 1 would change the view but leaves this graph. Using
full-state fairness or testing enabledness only inside Next flips SF. -/
theorem projected_fairness_counterexample :
    let serve : Nat → Nat → Prop := fun s t => t = (if s = 0 then 1 else 2)
    let σ : Behavior Nat := fun i => i % 2
    let visible := changesOn serve (· = 2)
    WeakFair visible σ ∧ ¬ StrongFair visible σ ∧ StrongFair serve σ ∧
      StrongFair (fun s t => visible s t ∧ t < 2) σ := by
  intro serve σ visible
  refine ⟨Or.inl ?_, ?_, Or.inr ?_, Or.inl ⟨0, ?_⟩⟩
  · intro k
    refine ⟨2*k, by omega, ?_⟩
    simp [visible, enabled_on_view, σ]
    simp [serve]
  · rintro (⟨k,h⟩ | h)
    · apply h (2*k+1) (by omega)
      rw [enabled_on_view]
      exact ⟨2, by simp [serve, σ, show (2*k+1)%2 = 1 by omega]⟩
    · obtain ⟨m, _, step⟩ := h 0
      have := (taken_on_view serve (· = 2) _ _).mp step
      exact this.2 (propext ⟨fun h => by unfold σ at h; omega, fun h => by unfold σ at h; omega⟩)
  · intro k
    refine ⟨2*k, by omega, ?_⟩
    simp [NonStutterStep, σ, serve, show (2*k+1)%2 = 1 by omega]
  · rintro m _ ⟨t, ⟨⟨_, change⟩, bound⟩, _⟩
    apply change
    unfold σ
    exact propext ⟨fun h => by omega, fun h => by omega⟩

end TypedTLA

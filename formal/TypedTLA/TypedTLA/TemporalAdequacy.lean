import TypedTLA.TemporalOps

/-!
# Testing the assumptions of the temporal reductions

RFD0027 distinguishes the observed behavior from typed continuations, and
behavioral quantification from synchronous quantification. The witnesses
below separate these choices. The second half connects the projected
automaton to the *edge*-based breakpoint update in `exists_var.rs`.
All operands here denote total predicates. These results do not address
lowering, evaluation errors, or the correctness of executable bit sets.
-/

namespace TypedTLA

open Classical

/-- RFD0027, finite-prefix extensibility. The model starts and stays at
false. Replacing either operand by a recognizer that rejects everything
agrees on every model behavior but can change the verdict in either
direction. For the assumption, only the empty prefix exposes the error. -/
theorem guarantees_model_agreement_insufficient :
    let σ : Behavior Bool := fun _ => false
    let F : Behavior Bool → Prop := fun τ => τ 0 = true
    let G : Behavior Bool → Prop := fun τ => ∃ i, τ i = true
    let reject : Behavior Bool → Prop := fun _ => False
    let accept : Behavior Bool → Prop := fun _ => True
    (∀ τ : Behavior Bool, (∀ i, τ i = false) → (F τ ↔ reject τ) ∧ (G τ ↔ reject τ)) ∧
    (∀ k, PrefExt F σ (k + 1) → PrefExt reject σ (k + 2)) ∧
    ¬ Guarantees F reject σ ∧ Guarantees reject reject σ ∧
    Guarantees accept G σ ∧ ¬ Guarantees accept reject σ := by
  intro σ F G reject accept
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_⟩
  · intro τ h
    simp [F, G, reject, h]
  · rintro k ⟨τ, agree, first⟩
    exact Bool.noConfusion ((agree 0 (by omega)).trans first)
  · intro h
    obtain ⟨_, _, hFalse⟩ := h 0 ⟨fun _ => true, fun _ hi => by omega, rfl⟩
    exact hFalse
  · rintro _ ⟨_, _, hFalse⟩
    exact False.elim hFalse
  · intro n _
    refine ⟨fun i => decide (n < i), fun i hi => ?_, n + 1, by simp⟩
    simp [σ, show ¬ n < i by omega]
  · intro h
    obtain ⟨_, _, hFalse⟩ := h 0 ⟨σ, fun _ _ => rfl, trivial⟩
    exact hFalse

/-- RFD0027, behavioral quantification. To move from false to true the
hidden flag must first be set while the visible bit stays false. A
synchronous product gets both the existential and its dual wrong. -/
theorem hidden_step_required :
    let σ : Behavior Bool := fun i => decide (0 < i)
    let F := SafetySpec (fun p : Bool × Bool => p = (false, false))
      (fun p q => (p = (false, false) ∧ q = (false, true)) ∨
                  (p = (false, true) ∧ q = (true, true)))
    existsVar F σ ∧ ¬ existsVarSync F σ ∧
    ¬ forallVar (fun τ => ¬ F τ) σ ∧ forallVarSync (fun τ => ¬ F τ) σ := by
  intro σ F
  have yes : existsVar F σ := by
    let τ : Behavior Bool := fun i => σ (i - 1)
    have refines : StutterRefines τ σ :=
      ⟨fun i => i - 1, ⟨rfl, fun i => by omega, fun n => ⟨n + 1, by omega⟩⟩, fun _ => rfl⟩
    refine ⟨τ, (stutterRefines_to_equiv refines).symm, σ, rfl, ?_⟩
    rintro (_ | _ | n)
    · exact Or.inl (Or.inl ⟨rfl, rfl⟩)
    · exact Or.inl (Or.inr ⟨rfl, rfl⟩)
    · exact Or.inr rfl
  have no : ¬ existsVarSync F σ := by
    rintro ⟨χ, initial, steps⟩
    rcases steps 0 with (⟨_, h⟩ | ⟨h, _⟩) | h
    · exact Bool.noConfusion (congrArg Prod.fst h)
    · exact Bool.noConfusion (congrArg Prod.snd (initial.symm.trans h))
    · exact Bool.noConfusion (congrArg Prod.fst h)
  refine ⟨yes, no, ?_, fun χ h => no ⟨χ, h⟩⟩
  obtain ⟨τ, equiv, χ, body⟩ := yes
  exact fun all => all τ equiv χ body

namespace StepTNBA

variable {Q S : Type} (A : StepTNBA Q S) (σ : Behavior S)

/-- The two sets in `MiyanoHayashiSys::expand`. The first follows all
edges. The second follows accepting edges from the pending set, restarting
from the entire active set whenever the pending set becomes empty. -/
noncomputable def breakpoint : Nat → (Q → Prop) × (Q → Prop)
  | 0 => (fun q => A.init q (σ 0), fun _ => False)
  | i + 1 =>
    let st := breakpoint i
    let fromSet := if ∃ q, st.2 q then st.2 else st.1
    (fun r => ∃ q, st.1 q ∧ A.step q (σ i) (σ (i + 1)) r,
     fun r => ∃ q, fromSet q ∧ A.step q (σ i) (σ (i + 1)) r ∧ A.accStep q (σ i) (σ (i + 1)) r)

theorem pending_active (i : Nat) (q : Q) :
    (A.breakpoint σ i).2 q → (A.breakpoint σ i).1 q := by
  induction i generalizing q with
  | zero => exact False.elim
  | succ i ih =>
    rintro ⟨r, hr, step, _⟩
    refine ⟨r, ?_, step⟩
    split at hr
    · exact ih r hr
    · exact hr

/-- The exact meaning of the breakpoint algorithm *without* a weakness
assumption. Failure to reset infinitely often characterizes an eventually
all-accepting run, which need not coincide with Büchi acceptance. -/
theorem breakpoint_iff [Fintype Q] :
    InfOften (fun i => ∀ q, ¬ (A.breakpoint σ i).2 q) ↔
    ¬ ∃ ρ, A.Run σ ρ ∧ ∃ N, ∀ i, N ≤ i → A.accStep (ρ i) (σ i) (σ (i + 1)) (ρ (i + 1)) := by
  constructor
  · rintro resets ⟨ρ, ⟨initial, steps⟩, N, acc⟩
    have active : ∀ i, (A.breakpoint σ i).1 (ρ i) := by
      intro i
      induction i with
      | zero => exact initial
      | succ i ih => exact ⟨ρ i, ih, steps i⟩
    obtain ⟨n, hn, empty⟩ := resets N
    have pending : ∀ i, n < i → (A.breakpoint σ i).2 (ρ i) := by
      intro i
      induction i with
      | zero => omega
      | succ i ih =>
        intro hi
        refine ⟨ρ i, ?_, steps i, acc i (by omega)⟩
        split
        · next exists_pending =>
          rcases exists_pending with ⟨q, hq⟩
          apply ih
          by_cases heq : n = i
          · subst i
            exact False.elim (empty q hq)
          · omega
        · exact active i
    obtain ⟨m, hm, clear⟩ := resets (n + 1)
    exact clear (ρ m) (pending m hm)
  · intro none
    apply Classical.byContradiction
    intro h
    obtain ⟨N, never⟩ := Classical.not_forall.mp h
    have nonempty : ∀ i, N ≤ i → ∃ q, (A.breakpoint σ i).2 q := by
      intro i hi
      exact Classical.byContradiction fun empty =>
        never ⟨i, hi, fun q hq => empty ⟨q, hq⟩⟩
    -- Choose a single infinite branch, using all active states before N
    -- and only pending states afterwards. This retains the legal prefix.
    let P := fun i => if i < N then (A.breakpoint σ i).1 else (A.breakpoint σ i).2
    let E := fun i q r => A.step q (σ i) (σ (i + 1)) r ∧
      (N ≤ i → A.accStep q (σ i) (σ (i + 1)) r)
    have ancestor : ∀ i j, i ≤ j → (∃ q, (A.breakpoint σ j).1 q) →
        ∃ q, (A.breakpoint σ i).1 q := by
      intro i j hij
      induction hij with
      | refl => exact id
      | step _ ih =>
        rintro ⟨_, q, hq, _⟩
        exact ih ⟨q, hq⟩
    have populated : ∀ i, ∃ q, P i q := by
      intro i
      unfold P
      split
      · obtain ⟨q, hq⟩ := nonempty N (Nat.le_refl _)
        exact ancestor i N (by omega) ⟨q, A.pending_active σ N q hq⟩
      · exact nonempty i (by omega)
    have parents : ∀ i r, P (i + 1) r → ∃ q, P i q ∧ E i q r := by
      intro i r hr
      by_cases hi : i < N
      · have ar : (A.breakpoint σ (i + 1)).1 r := by
          unfold P at hr
          split at hr
          · exact hr
          · exact A.pending_active σ _ _ hr
        obtain ⟨q, aq, step⟩ := ar
        exact ⟨q, by simpa only [P, hi, ite_true] using aq, step, fun h => by omega⟩
      · have hi' : ¬ i + 1 < N := by omega
        simp only [P, hi', ite_false] at hr
        obtain ⟨q, hq, step, acc⟩ := hr
        refine ⟨q, ?_, step, fun _ => acc⟩
        simpa only [P, hi, nonempty i (by omega), ite_true, ite_false] using hq
    obtain ⟨ρ, hp, he⟩ := konig_lemma P E populated parents
    refine none ⟨ρ, ⟨?_, fun i => (he i).1⟩, N, fun i => (he i).2⟩
    have h0 := hp 0
    unfold P at h0
    split at h0
    · exact h0
    · exact False.elim h0

/-- A mixed accepting/rejecting cycle defeats the weak fast path. The
singleton control is always active, but every other edge clears its
obligation. Thus the breakpoint "complement" accepts the same word. -/
theorem mixed_cycle_counterexample :
    let B : StepTNBA Bool Bool :=
      { init := fun q _ => q = false
        step := fun q _ _ r => r = q
        accStep := fun _ s _ _ => s = true }
    let w : Behavior Bool := fun i => decide (i % 2 = 0)
    B.Accepts w ∧ InfOften (fun i => ∀ q, ¬ (B.breakpoint w i).2 q) := by
  intro B w
  constructor
  · refine ⟨fun _ => false, ⟨rfl, fun _ => rfl⟩, fun n => ⟨2 * n, by omega, ?_⟩⟩
    simp [B, w]
  · rw [breakpoint_iff]
    rintro ⟨ρ, _, N, acc⟩
    have h := acc (2 * N + 1) (by omega)
    simp [B, w] at h

end StepTNBA

/-- Control edges forget valuations. Weakness of a larger control graph
(e.g. before evaluating any guards) suffices as it only merges SCCs. -/
def StepNBA.ControlEdge {Q S : Type} (A : StepNBA Q S) (q r : Q) : Prop :=
  ∃ s t, A.step q s t r

variable {Q S T : Type} {A : StepNBA Q (S × T)}

/-- The acceptance bit must witness a visit on this very hidden path. -/
private theorem HiddenReach.control_path {s : S} {p r : Q × T} {seen : Bool}
    (h : HiddenReach A s p r seen) :
    GraphReach A.ControlEdge p.1 r.1 ∧
    (seen = true → ∃ q, A.acc q ∧ GraphReach A.ControlEdge p.1 q ∧
      GraphReach A.ControlEdge q r.1) := by
  induction h with
  | refl q x =>
    exact ⟨.refl q, fun yes => ⟨q, of_decide_eq_true yes, .refl q, .refl q⟩⟩
  | @step q₁ q₂ q₃ x₁ x₂ x₃ b edge _ ih =>
    have step : A.ControlEdge q₁ q₂ := ⟨_, _, edge⟩
    refine ⟨.step step ih.1, fun yes => ?_⟩
    rcases Bool.or_eq_true_iff.mp yes with first | later
    · exact ⟨q₁, of_decide_eq_true first, .refl q₁, .step step ih.1⟩
    · obtain ⟨q, acc, left, right⟩ := ih.2 later
      exact ⟨q, acc, .step step left, right⟩

private theorem flatten_reach {E : Q → Q → Prop} {p r : Q}
    (path : GraphReach (GraphReach E) p r) : GraphReach E p r := by
  induction path with
  | refl q => exact .refl q
  | step first _ ih => exact first.trans ih

/-- In the `nba.is_weak()` branch, an accepting edge arbitrarily late
forces the final control SCC of the original automaton to be accepting.
This also covers visits strictly inside hidden-only segments. -/
theorem projected_weak_persistence [Fintype Q]
    (weak : ∀ p r, SameScc A.ControlEdge p r → (A.acc p ↔ A.acc r))
    (σ : Behavior S) (ρ : Nat → Q × T) (run : (projNba A).AcceptingRun σ ρ) :
    ∃ N, ∀ i, N ≤ i → (projNba A).accStep (ρ i) (σ i) (σ (i + 1)) (ρ (i + 1)) := by
  obtain ⟨⟨_, steps⟩, frequent⟩ := run
  let x := fun i => (ρ i).1
  have path : ∀ i, GraphReach A.ControlEdge (x i) (x (i + 1)) := by
    intro i
    obtain ⟨_, _, chain, step⟩ := steps i
    exact chain.control_path.1.trans (.step ⟨_, _, step⟩ (.refl _))
  obtain ⟨N, _, tail⟩ := run_eventually_in_scc x path
  have same : ∀ i, N ≤ i → SameScc A.ControlEdge (x N) (x i) := by
    intro i hi
    exact ⟨flatten_reach (tail i hi).1, flatten_reach (tail i hi).2⟩
  obtain ⟨k, hk, _, _, chain, step, acc⟩ := frequent N
  have finalAcc : A.acc (x N) := by
    rcases acc with seen | last
    · obtain ⟨q, accept, left, right⟩ := chain.control_path.2 seen
      have back : GraphReach A.ControlEdge q (x N) :=
        right.trans (.step ⟨_, _, step⟩ (same (k + 1) (by omega)).2)
      exact (weak _ q ⟨(same k hk).1.trans left, back⟩).mpr accept
    · exact (weak _ _ (same (k + 1) (by omega))).mpr last
  refine ⟨N, fun i hi => ?_⟩
  obtain ⟨r, b, hidden, edge⟩ := steps i
  exact ⟨r, b, hidden, edge, Or.inr ((weak _ _ (same (i + 1) (by omega))).mp finalAcc)⟩

/-- RFD0027, phase 2. The transition-based breakpoint update complements
behavioral hiding for weak input automata. Only the finite control and
hidden domains are required. This is a word-level result before live
pruning. It does not justify the separate model-restricted weakness test
or the general rank-based branch. -/
theorem projected_weak_breakpoint_iff [Fintype Q] [Fintype T]
    (weak : ∀ p r, SameScc A.ControlEdge p r → (A.acc p ↔ A.acc r))
    (stut : StutterInv A.Accepts) (σ : Behavior S) :
    InfOften (fun i => ∀ q, ¬ ((projNba A).breakpoint σ i).2 q) ↔ ¬ existsVar A.Accepts σ := by
  rw [StepTNBA.breakpoint_iff, ← projNba_accepts_iff_exists_witness A stut σ]
  constructor
  · rintro no ⟨ρ, run⟩
    exact no ⟨ρ, run.1, projected_weak_persistence weak σ ρ run⟩
  · rintro no ⟨ρ, run, N, acc⟩
    exact no ⟨ρ, run, fun i => ⟨N + i, by omega, acc (N + i) (by omega)⟩⟩

/-- A concrete weak automaton remembers whether *both* initial bits were
true. After hiding the second bit, the breakpoint complement accepts
exactly when the first bit was false. Both verdicts occur with the same
automaton, and neither weakness nor stutter invariance is assumed. -/
theorem projected_weak_initial_bits (σ : Behavior Bool) :
    let B : StepNBA Bool (Bool × Bool) :=
      { init := fun q p => q = (p.1 && p.2)
        step := fun q _ _ r => q = r
        acc := fun q => q = true }
    InfOften (fun i => ∀ q, ¬ ((projNba B).breakpoint σ i).2 q) ↔ σ 0 = false := by
  intro B
  have same : ∀ p r, GraphReach B.ControlEdge p r → p = r := by
    intro p r path
    induction path with
    | refl => rfl
    | step edge _ ih =>
      obtain ⟨_, _, eq⟩ := edge
      exact Eq.trans eq ih
  have weak : ∀ p r, SameScc B.ControlEdge p r → (B.acc p ↔ B.acc r) := by
    intro p r scc
    rw [same p r scc.1]
  have accepts : ∀ w, B.Accepts w ↔ (w 0).1 = true ∧ (w 0).2 = true := by
    intro w
    constructor
    · rintro ⟨ρ, ⟨init, step⟩, often⟩
      have fixed : ∀ i, ρ 0 = ρ i := by
        intro i
        induction i with
        | zero => rfl
        | succ i ih => exact ih.trans (step i)
      obtain ⟨i, _, acc⟩ := often 0
      exact Bool.and_eq_true_iff.mp (init.symm.trans ((fixed i).trans acc))
    · intro both
      exact ⟨fun _ => true, ⟨(Bool.and_eq_true_iff.mpr both).symm, fun _ => rfl⟩,
        fun i => ⟨i, Nat.le_refl _, rfl⟩⟩
  have first : ∀ {D : Type} {v w : Behavior D}, StutterEquiv v w → v 0 = w 0 := by
    rintro D v w ⟨_, ⟨f, hf, fv⟩, ⟨g, hg, gw⟩⟩
    rw [fv 0, gw 0, hf.zero, hg.zero]
  have stut : StutterInv B.Accepts := by
    intro v w equiv
    rw [accepts, accepts, first equiv]
  rw [projected_weak_breakpoint_iff weak stut]
  constructor
  · intro none
    cases h : σ 0 with
    | false => rfl
    | true =>
      exact False.elim (none ⟨σ, .refl _, fun _ => true, (accepts _).mpr ⟨h, rfl⟩⟩)
  · rintro initial ⟨τ, equiv, χ, acc⟩
    exact Bool.noConfusion (initial.symm.trans ((first equiv).trans ((accepts _).mp acc).1))

end TypedTLA

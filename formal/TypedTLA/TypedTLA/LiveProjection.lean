import TypedTLA.TemporalAdequacy

/-!
# Live pruning and weak complementation on the reachable product

RFD0027, phase 2 of `exists_var`. Here a node is a pair (model vertex,
projected control), as in `ProjAutomaton::prune_live_graph`. Forgetting
the model vertex would let incompatible transitions compose. Every model
path is considered, so a later fairness filter can only restrict the result.

The SCC rule below specifies the local update in `live_projection`. We
assume the reachable product edges and their acceptance bits are correct,
and SCCs are processed with successor bits already available. This does
not verify the Rust graph builder, Tarjan traversal, or bitset storage.
-/

namespace TypedTLA

structure LiveProjection (S Q : Type) where
  initial : S → Prop
  next : S → S → Prop
  machine : StepTNBA Q S

namespace LiveProjection

variable {S Q : Type} (G : LiveProjection S Q)

def Edge (x y : S × Q) : Prop :=
  G.next x.1 y.1 ∧ G.machine.step x.2 x.1 y.1 y.2

def Marked (x y : S × Q) : Prop :=
  G.machine.accStep x.2 x.1 y.1 y.2

def Reachable (x : S × Q) : Prop :=
  ∃ a, G.initial a.1 ∧ G.machine.init a.2 a.1 ∧ GraphReach G.Edge a x

/-- The semantic target of the live bit. The return path can be empty,
but the marked edge must really exist, even in a singleton SCC. -/
def Live (x : S × Q) : Prop :=
  G.Reachable x ∧ ∃ p q, GraphReach G.Edge x p ∧ G.Edge p q ∧ G.Marked p q ∧ GraphReach G.Edge q p

/-- Sink-first update. A marked edge leaving the SCC is insufficient.
Only the destination bit matters on such an edge. -/
def SccRule (mask : S × Q → Prop) : Prop :=
  ∀ x, mask x ↔ G.Reachable x ∧ ∃ p q, SameScc G.Edge x p ∧ G.Edge p q ∧
    ((SameScc G.Edge x q ∧ G.Marked p q) ∨ (¬ SameScc G.Edge x q ∧ mask q))

/-- An internal accepting edge and an internal rejecting edge cannot
coexist in a reachable SCC. Edges leaving it are deliberately ignored. -/
def Weak : Prop :=
  ∀ x y p q, G.Reachable x → G.Edge x y → G.Edge p q →
    SameScc G.Edge x y → SameScc G.Edge x p → SameScc G.Edge x q →
    G.Marked x y → G.Marked p q

private theorem first_exit {x y : S × Q} (path : GraphReach G.Edge x y)
    (outside : ¬ SameScc G.Edge x y) :
    ∃ p q, SameScc G.Edge x p ∧ G.Edge p q ∧ ¬ SameScc G.Edge x q ∧ GraphReach G.Edge q y := by
  induction path with
  | refl x => exact False.elim (outside (.refl x))
  | @step a b c edge tail ih =>
    by_cases same : SameScc G.Edge a b
    · obtain ⟨p, q, near, e, far, rest⟩ := ih (fun h => outside (same.trans h))
      exact ⟨p, q, same.trans near, e, fun h => far (same.symm.trans h), rest⟩
    · exact ⟨a, b, .refl _, edge, same, tail⟩

theorem live_satisfies_rule : G.SccRule G.Live := by
  intro x
  constructor
  · rintro ⟨⟨a, start, init, path⟩, p, q, left, edge, mark, back⟩
    refine ⟨⟨a, start, init, path⟩, ?_⟩
    by_cases same : SameScc G.Edge x p
    · have internal : SameScc G.Edge p q := ⟨.step edge (.refl _), back⟩
      exact ⟨p, q, same, edge, Or.inl ⟨same.trans internal, mark⟩⟩
    · obtain ⟨u, v, near, exit, far, rest⟩ := G.first_exit left same
      have reachable : G.Reachable v :=
        ⟨a, start, init, (path.trans near.1).trans (.step exit (.refl _))⟩
      exact ⟨u, v, near, exit, Or.inr ⟨far, reachable, p, q, rest, edge, mark, back⟩⟩
  · rintro ⟨root, p, q, near, e, (⟨inside, mark⟩ | ⟨_, _, u, v, path, edge, acc, back⟩)⟩
    · exact ⟨root, p, q, near.1, e, mark, inside.2.trans near.1⟩
    · exact ⟨root, u, v, near.1.trans (.step e path), edge, acc, back⟩

variable [Fintype S] [Fintype Q] {mask : S × Q → Prop}

/-- On finite products the sink-first rule determines the unique live
mask. Every edge leaving an SCC strictly shrinks the set of descendants. -/
theorem mask_iff_live (rule : G.SccRule mask) (x : S × Q) : mask x ↔ G.Live x := by
  suffices ∀ n x, predCard (GraphReach G.Edge x) = n → (mask x ↔ G.Live x) from this _ x rfl
  intro n
  induction n using Nat.strongRecOn with
  | ind n ih =>
    intro a count
    rw [rule a, G.live_satisfies_rule a]
    apply and_congr_right
    intro _
    apply exists_congr
    intro p
    apply exists_congr
    intro q
    apply and_congr_right
    intro near
    apply and_congr_right
    intro edge
    apply or_congr_right
    apply and_congr_right
    intro outside
    have path := near.1.trans (GraphReach.step edge (.refl _))
    have lt : predCard (GraphReach G.Edge q) < predCard (GraphReach G.Edge a) :=
      predCard_strict_lt (fun _ h => path.trans h)
        ⟨a, .refl _, fun h => outside ⟨path, h⟩⟩
    rw [count] at lt
    exact ih _ lt q rfl

/-- Rust masks the initial subset and both destination sets, including
the accepting successors, rather than filtering the source a second time. -/
def masked (bits : S × Q → Prop) : StepTNBA Q S where
  init q s := G.machine.init q s ∧ bits (s, q)
  step q s t r := G.machine.step q s t r ∧ bits (t, r)
  accStep q s t r := G.machine.accStep q s t r ∧ bits (t, r)

def Legal (σ : Behavior S) : Prop :=
  G.initial (σ 0) ∧ ∀ i, G.next (σ i) (σ (i + 1))

variable {σ : Behavior S} {ρ : Nat → Q}

/-- Every accepting run stays live even before reaching its final SCC.
For a weak product, its suffix consists exclusively of accepting edges. -/
private theorem accepting_tail (legal : G.Legal σ) (run : G.machine.AcceptingRun σ ρ) :
    (∀ i, G.Live (σ i, ρ i)) ∧
    (G.Weak → ∃ N, ∀ i, N ≤ i → G.machine.accStep (ρ i) (σ i) (σ (i + 1)) (ρ (i + 1))) := by
  let v := fun i => (σ i, ρ i)
  have step : ∀ i, G.Edge (v i) (v (i + 1)) := fun i => ⟨legal.2 i, run.1.2 i⟩
  have segment : ∀ i j, i ≤ j → GraphReach G.Edge (v i) (v j) := by
    intro i j le
    induction le with
    | refl => exact .refl _
    | @step j _ ih => exact ih.trans (.step (step j) (.refl _))
  have reachable : ∀ i, G.Reachable (v i) :=
    fun i => ⟨v 0, legal.1, run.1.1, segment 0 i (Nat.zero_le _)⟩
  obtain ⟨N, _, tail⟩ := run_eventually_in_scc v step
  obtain ⟨m, hm, marked⟩ := run.2 N
  have same : ∀ i, N ≤ i → SameScc G.Edge (v m) (v i) :=
    fun i hi => (tail m hm).symm.trans (tail i hi)
  constructor
  · intro i
    refine ⟨reachable i, v m, v (m + 1), ?_, step m, marked, (same (m + 1) (by omega)).2⟩
    by_cases early : i ≤ m
    · exact segment i m early
    · exact (same i (by omega)).2
  · intro weak
    exact ⟨N, fun i hi => weak _ _ _ _ (reachable m) (step m) (step i)
      (same (m + 1) (by omega)) (same i hi) (same (i + 1) (by omega)) marked⟩

/-- The mask preserves the same accepting run on every legal word.
Thus an empty masked set of initial pairs precludes every accepting run,
even if some fair model behavior exists. -/
theorem masked_accepting_run_iff (rule : G.SccRule mask) (legal : G.Legal σ) :
    (G.masked mask).AcceptingRun σ ρ ↔ G.machine.AcceptingRun σ ρ := by
  constructor
  · rintro ⟨⟨initial, steps⟩, frequent⟩
    refine ⟨⟨initial.1, fun i => (steps i).1⟩, fun n => ?_⟩
    obtain ⟨i, hi, marked, _⟩ := frequent n
    exact ⟨i, hi, marked⟩
  · intro run
    have live : ∀ i, mask (σ i, ρ i) :=
      fun i => (G.mask_iff_live rule _).mpr ((G.accepting_tail legal run).1 i)
    refine ⟨⟨⟨run.1.1, live 0⟩, fun i => ⟨run.1.2 i, live (i + 1)⟩⟩, fun n => ?_⟩
    obtain ⟨i, hi, marked⟩ := run.2 n
    exact ⟨i, hi, marked, live (i + 1)⟩

private theorem masked_breakpoint_of_persistence (rule : G.SccRule mask) (legal : G.Legal σ)
    (persistent : ∀ r, G.machine.AcceptingRun σ r →
      ∃ N, ∀ i, N ≤ i → G.machine.accStep (r i) (σ i) (σ (i + 1)) (r (i + 1))) :
    InfOften (fun i => ∀ q, ¬ ((G.masked mask).breakpoint σ i).2 q) ↔ ¬ G.machine.Accepts σ := by
  rw [StepTNBA.breakpoint_iff]
  constructor
  · rintro no ⟨ρ, run⟩
    obtain ⟨N, tail⟩ := persistent ρ run
    have path := ((G.masked_accepting_run_iff rule legal).mpr run).1
    exact no ⟨ρ, path, N, fun i hi => ⟨tail i hi, (path.2 i).2⟩⟩
  · rintro no ⟨ρ, path, N, tail⟩
    exact no ⟨ρ, (G.masked_accepting_run_iff rule legal).mp
      ⟨path, fun i => ⟨N + i, by omega, tail (N + i) (by omega)⟩⟩⟩

/-- The `is_weak_live` branch needs homogeneity only on reachable
internal edges. No weakness assumption on the input automaton is needed. -/
theorem masked_breakpoint_iff (rule : G.SccRule mask) (weak : G.Weak) (legal : G.Legal σ) :
    InfOften (fun i => ∀ q, ¬ ((G.masked mask).breakpoint σ i).2 q) ↔ ¬ G.machine.Accepts σ :=
  G.masked_breakpoint_of_persistence rule legal (fun _ run => (G.accepting_tail legal run).2 weak)

/-- Instantiation for stuttering-closed hiding. The restriction to legal
model paths applies to the visible observation, not the hidden witness. -/
theorem projected_breakpoint_iff {T : Type} [Fintype T] (A : StepNBA Q (S × T))
    (stut : StutterInv A.Accepts) (initial : S → Prop) (next : S → S → Prop)
    (bits : S × (Q × T) → Prop) :
    let P : LiveProjection S (Q × T) := ⟨initial, next, projNba A⟩
    P.SccRule bits → P.Weak → P.Legal σ →
      (InfOften (fun i => ∀ q, ¬ ((P.masked bits).breakpoint σ i).2 q) ↔ ¬ existsVar A.Accepts σ) := by
  intro P rule weak legal
  rw [P.masked_breakpoint_iff rule weak legal, projNba_accepts_iff_exists_witness A stut σ]

/-- The full fast-path guard `is_nba_weak || live.is_weak_live` with
pruning enabled. In the first branch, persistence comes from the original
control SCCs even when hidden-only steps visit accepting controls. -/
theorem fast_path_iff {T : Type} [Fintype T] (A : StepNBA Q (S × T))
    (stut : StutterInv A.Accepts) (initial : S → Prop) (next : S → S → Prop)
    (bits : S × (Q × T) → Prop) :
    let P : LiveProjection S (Q × T) := ⟨initial, next, projNba A⟩
    P.SccRule bits → ((∀ p r, SameScc A.ControlEdge p r → (A.acc p ↔ A.acc r)) ∨ P.Weak) →
      P.Legal σ →
      (InfOften (fun i => ∀ q, ¬ ((P.masked bits).breakpoint σ i).2 q) ↔ ¬ existsVar A.Accepts σ) := by
  rintro P rule (input | product) legal
  · rw [← projNba_accepts_iff_exists_witness A stut σ]
    exact P.masked_breakpoint_of_persistence rule legal (projected_weak_persistence input σ)
  · exact projected_breakpoint_iff A stut initial next bits rule product legal

/-- One control loop is accepting at true and rejecting at false.
The unrestricted automaton can alternate those edges as in
`mixed_cycle_counterexample`. Here the model stays put. The two edges
now lie in distinct SCCs, so masking discards just the rejecting loop
and the weak test correctly distinguishes both initial observations. -/
theorem split_loops (b : Bool) :
    let G : LiveProjection Bool Bool :=
      { initial := fun _ => True
        next := fun s t => s = t
        machine :=
          { init := fun q _ => q = false
            step := fun q _ _ r => r = q
            accStep := fun _ s _ _ => s = true } }
    G.Weak ∧ (G.Live (b, false) ↔ b = true) ∧
      (InfOften (fun i => ∀ q, ¬ ((G.masked G.Live).breakpoint (fun _ => b) i).2 q) ↔
        b = false) := by
  intro P
  have fixed : ∀ x y, GraphReach P.Edge x y → x.1 = y.1 := by
    intro x y path
    induction path with
    | refl => rfl
    | step edge _ ih => exact Eq.trans edge.1 ih
  have weak : P.Weak := by
    intro x y p q _ _ _ _ near _ marked
    exact (fixed x p near.1).symm.trans marked
  refine ⟨weak, ⟨?_, ?_⟩, ?_⟩
  · rintro ⟨_, p, q, path, _, marked, _⟩
    exact (fixed _ _ path).trans marked
  · intro yes
    exact ⟨⟨(b, false), trivial, rfl, .refl _⟩,
      (b, false), (b, false), .refl _, ⟨rfl, rfl⟩, yes, .refl _⟩
  · have legal : P.Legal (fun _ => b) := ⟨trivial, fun _ => rfl⟩
    rw [P.masked_breakpoint_iff P.live_satisfies_rule weak legal]
    constructor
    · intro none
      cases h : b with
      | false => rfl
      | true =>
        exact False.elim (none ⟨fun _ => false, ⟨rfl, fun _ => rfl⟩,
          fun i => ⟨i, Nat.le_refl _, h⟩⟩)
    · rintro no ⟨ρ, _, frequent⟩
      obtain ⟨_, _, yes⟩ := frequent 0
      exact Bool.noConfusion (no.symm.trans yes)

end LiveProjection
end TypedTLA

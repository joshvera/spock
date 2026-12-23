# Typed TLA — Lean 4 Mechanization

Zero-`sorry`, zero-Mathlib, zero-custom-axiom Lean 4 mechanization of the core meta-theory
of **Typed Temporal Logic of Actions (Typed TLA)** (`paper/typed-tla.tex`).

## Verify

```sh
lake build
```

Tested with Lean `v4.36.0` (builds and verifies all proofs + `#print axioms` audit in seconds).

## Mechanized Theorems

| Paper Result | Lean 4 File | Theorem Identifier |
|---|---|---|
| Strict total order `≺_τ` & `DecidableEq Val` | `TypedTLA/Order.lean` | `Val.cmp_eq_iff`, `Val.cmp_swap`, `Val.cmp_lt_trans`, `Val.lt_trichotomy` |
| Prop. 3.1 (Well-Ordering of Finite Subsets) | `TypedTLA/Order.lean` | `well_order_fin`, `chooseMin_ext` |
| Prop. 3.2 (Order Independence of Well-Defined Quantifiers) | `TypedTLA/Order.lean` | `forall_order_indep` |
| Thm. 3.3 (Static Type Soundness across Full Expression Algebra: Int, BitVec, Sums/`match`, Sets, Maps, Seqs, Quantifiers, `choose`) | `TypedTLA/Eval.lean` | `type_soundness`, `mapLookup_updateMapEntries_same` |
| Remark 4.1 (Comprehension Filter Counterexample) | `TypedTLA/Eval.lean` | `comprehension_filter_counterexample` |
| Thm. 3.4 (Stuttering Invariance: `□`, `◇`, `⇝`, `WF`, `SF`, and step predicates under `□` and `◇`) | `TypedTLA/Temporal.lean` | `stuttering_invariance` |
| Step predicates: `□([A]_v ∨ ψ)` and `◇(⟨A⟩_v ∧ ψ)` are each other's negation, and are TLA's `□[A]_v` and `◇⟨A⟩_v` | `TypedTLA/Temporal.lean` | `neg_alwaysStep`, `neg_eventuallyStep`, `alwaysStep_false_iff`, `eventuallyStep_true_iff` |
| `WF` and `SF` are formulas of the logic | `TypedTLA/Temporal.lean` | `weakFair_iff_formula`, `strongFair_iff_formula` |
| Lemma 4.1 (Adequacy of `wd`) | `TypedTLA/Inductive.lean` | `wd_adequacy` |
| Thm. 4.2 (Soundness of `wd`-INV) | `TypedTLA/Inductive.lean` | `wd_inv_sound` |
| Thm. 4.3 (Soundness of Two-Stage Premise Strengthening) | `TypedTLA/Inductive.lean` | `two_stage_strengthening_sound` |
| Thm. 4.4 (Soundness of Inductive Total-Map & Interval Discharge) | `TypedTLA/Inductive.lean` | `total_map_interval_discharge_sound` |
| Thm. 4.6 (Refinement of Overflow-Free `M_I64` by `M_Z`) | `TypedTLA/Inductive.lean` | `math_int_refines_i64` |
| Thm. 5.1 (Soundness & Completeness of Frontier Conformance) | `TypedTLA/Trace.lean` | `frontier_sound_and_complete` |
| Monotonicity of Frontier Emptiness | `TypedTLA/Trace.lean` | `frontier_empty_monotone` |
| Unenabled Action Label Discipline | `TypedTLA/Trace.lean` | `unenabled_label_cannot_step` |
| Finite-State Least Fixed Points & Stabilization | `TypedTLA/Fixpoint.lean` | `iterate_stabilizes`, `lfp_fixed`, `lfp_least` |
| CTL Progress Semantics (`WeakFair Next`) & Deadlock Sensitivity | `TypedTLA/Branching.lean` | `unfair_inevitably_degenerate`, `deadlock_blocks_inevitably` |
| Finite-Graph CTL Fixed Points (`EF`, `AG EF`, `AG (e → EF q)`, `AF`, `EG`, `E_fair F`) | `TypedTLA/Branching.lean` | `possibly_iff_lfp`, `alwaysPossibly_iff_reachable_lfp`, `alwaysImpPossibly_iff_reachable_lfp`, `inevitably_iff_lfp`, `potentiallyAlways_iff_not_lfp`, `possiblyFair_iff_lfp` |
| CTL Stuttering Invariance (`CTL \ X` under `StutterBisim`, `EX_⟨Next⟩` self-loop invariance & sharpness) | `TypedTLA/Branching.lean` | `sameNonStutter_holds_iff`, `rawEX_not_selfLoop_invariant`, `stutterBisim_holds_iff`, `possiblyNext_not_stutterBisim_invariant` |
| Past-Time Locality, Recurrences, and LTL+Past Stuttering Invariance (`once`, `historically`, `since`, `prevDistinct` vs `previously`) | `TypedTLA/Past.lean` | `pastOnly_prefix_local`, `once_recurrence`, `historically_recurrence`, `since_recurrence`, `stutterEquiv_past_invariance`, `previously_not_stutter_invariant` |
| Soundness & Bitwise Stutter-Idempotence of Finite-Bitmask Past Monitor | `TypedTLA/Past.lean` | `pastMonitor_sound`, `pastMonitor_stutter_idempotent` |
| Bounded `within(k)` Non-Stuttering Step Counting vs Raw Index Trivialization | `TypedTLA/Bounded.lean` | `stutterRefines_changesBetween`, `rawWithinEventually_not_stutter_invariant`, `rawWithinEventually_trivializes_on_fair_tla`, `stutterEquiv_bounded_invariance` |
| Bounded BFS & `k`-Round DP Decision Procedures (`EF_{≤k}`, `AF_{≤k}`, `⇝_{≤k}`) | `TypedTLA/Bounded.lean` | `possiblyWithin_iff_bfs`, `possiblyWithin_iff_raw_steps`, `inevitablyWithin_iff_dp`, `leadsToWithin_iff_dp` |
| Finite-State Greatest Fixed Points (`gfp`) | `TypedTLA/Probability.lean` | `gfp_fixed`, `gfp_greatest` |
| Qualitative MDP `almost_surely(eventually P)` vs End-Component Traps, Markov BSCCs, and CTL `AF` | `TypedTLA/Probability.lean` | `positivelyExists_iff_supportReach`, `almostSurely_iff_no_trap_before_target`, `markov_almostSurely_iff`, `demonic_almostSurely_iff_inevitably` |
| Infinite-Trace `StepFair` Soundness & Exact `Nat` Cylinder Convergence / Trap Lower Bounds | `TypedTLA/Probability.lean` | `almostSurely_sound_stepFair`, `almostSurely_cylinder_bound`, `not_almostSurely_cylinder_lower_bound` |
| Fixed-Width Integers (`u8..u64`, `i8..i64`): Range Round-Trip & Signedness-Aware `≺_τ` | `TypedTLA/BitVec.lean`, `TypedTLA/Order.lean` | `bvToIntVal_inBounds`, `bvToIntVal_ofInt_eq`, `bv_valLt_iff`, `i8_signed_order_witness` |
| Fixed-Width Checked vs Wrapping vs Saturating Equivalence, Totality, Shift Guard & Litmus Witnesses | `TypedTLA/BitVec.lean`, `TypedTLA/Eval.lean`, `TypedTLA/Inductive.lean` | `type_soundness`, `wd_adequacy`, `wrapping_arith_total`, `saturating_arith_total`, `bitwise_total`, `checked_wrapping_saturating_agree`, `checked_overflow_iff_err`, `shift_guard_iff_nonneg_lt_width`, `i8_min_div_neg_one_err`, `u8_checked_shl_vs_wrapping_shl`, `i8_ashr_vs_u8_lshr`, `u8_three_modes_witness`, `math_int_refines_bv` |
| Nondeterministic Action Evaluation (`require`, `any`, `one_of`), Soundness & `wdAction` Adequacy | `TypedTLA/Actions.lean` | `action_type_soundness`, `wd_action_adequacy`, `disabled_require_short_circuits` |
| Stuttering Refinement Mappings (`refines .. via`, RFD0005): Safety, Temporal Pullback & Composition | `TypedTLA/Refinement.lean` | `RefinementMapping.comp`, `refinement_preserves_nextOrStutter`, `refinement_safety`, `refinement_temporal` |
| Symmetry Reduction & Canonical Orbit Quotients (`choose` Non-Equivariance, RFD0007) | `TypedTLA/Symmetry.lean` | `symmetry_quotient_sound_and_complete`, `choose_breaks_symmetry_counterexample` |
| State and Step Constraints (`CONSTRAINT` / `ACTION_CONSTRAINT` Boundary vs Naive Pre-Filtering) | `TypedTLA/Constraints.lean` | `constrained_sound`, `constrained_iff_interior_prefix`, `naive_prefilter_unsound_witness` |
| Finite-Graph Fair-Cycle Search Soundness & Completeness under `WF` and `SF` (RFD0006) | `TypedTLA/FairCycle.lean` | `fairBuchi_iff_fairCycleWitness` |
| LTL-to-Büchi NNF Tableau & End-to-End Finite-State Liveness Reduction (RFD0006) | `TypedTLA/Tableau.lean` | `satisfiesNNF_toNNF`, `tableau_sound_and_complete`, `ltl_violation_iff_product_fairCycle` |
| Prop. 8.5 (Many-Sorted EPR Herbrand Grounding & Executable Decidability over Arbitrary Structures) | `TypedTLA/EPR.lean` | `decideEPR_iff_satisfiable`, `epr_satisfiable_decidable`, `epr_validVC_decidable`, `epr_solver_litmus` |
| Named `struct` Record Projection/Update & Multi-Arm `enum` Variant Lowering Preservation | `TypedTLA/Structs.lean` | `projFieldExpr_hasType`, `eval_projFieldExpr`, `eval_rebuildSub`, `injectVariantExpr_hasType`, `eval_injectVariantExpr`, `eval_matchArmsExpr` |
| Cone-of-Influence (COI) Dead-Field Projection: Strong Bisimulation, Shortest Depth, Trace Replay, Inductive Proofs, Non-Vacuity & Sharpness | `TypedTLA/COI.lean` | `coi_k_step_reach_iff`, `coi_safety_sound_and_complete`, `coi_shortest_violation_depth`, `coi_deadlock_sound_and_complete`, `coi_deadlock_at_depth_iff`, `coi_trace_replay_complete`, `coi_inductive_sound_and_complete`, `coi_stutter_liveness_counterexample`, `coi_nonvacuous_witness`, `coi_dead_guard_violation_counterexample` |
| Safety & Deadlock BFS Ample-Set Partial-Order Reduction (Field-Mask Independence, Disabled-Dependent Peled C1, C3-BFS Proviso, Non-Vacuity & Sharpness) | `TypedTLA/POR.lean` | `disjoint_rw_implies_indep`, `disjoint_writes_obs_implies_invisible`, `disabled_dependent_implies_peled_C1`, `por_reach_subset_full`, `por_safety_sound_and_complete`, `por_deadlock_sound_and_complete`, `por_without_c3_unsound_counterexample`, `por_nonvacuous_witness`, `por_disabled_dependent_nonvacuous_witness`, `por_bounded_depth_unsound_counterexample` |
| BFS Sleep Sets (RFD0027: Sleepers Covered, Exact States / Order / Marks / Generated Count, Footprint Soundness, Non-Vacuity & Sharpness) | `TypedTLA/POR.lean` | `sleep_covered`, `sleep_bfs_exact`, `indep_diamond`, `disjoint_footprints_sleep_sound`, `sleep_nonvacuous`, `sleep_constraint_writer_unsound` |
| Sized Floats (`f8` OCP E4M3FN, `f16`, `f32`, `f64`): Canonical NaN, IEEE `totalOrder`, Deterministic `min`/`max`, Single-Rounding RNE Decimal Parsing | `TypedTLA/Float.lean` | `FloatVal.fromBits_canonical`, `FloatVal.fromBits_idempotent`, `FloatVal.nan_unique_canonical`, `FloatVal.totalKeyBV_toInt_eq`, `FloatVal.totalKey_inj`, `FloatVal.totalCmp_eq_iff`, `FloatVal.totalCmp_swap`, `FloatVal.totalLt_irrefl`, `FloatVal.totalLt_trans`, `FloatVal.totalLt_trichotomy`, `FloatVal.negZero_lt_posZero`, `FloatVal.f8_canonical_nan_greatest`, `FloatVal.floatMin_comm`, `FloatVal.floatMax_comm`, `FloatVal.floatMin_assoc`, `FloatVal.floatMax_assoc`, `FloatVal.floatMin_signed_zero`, `FloatVal.floatMax_signed_zero`, `parse_small_float_scale_div_exact`, `rne_round_decision_correct`, `double_rounding_f8_witness` |
| Exact Rationals (`Rational` / `SmallRat`): Canonical Reduced Form, Strict Total Order, Cross-Cancelled Arithmetic, 64-Bit Inline `SmallRat` Packing & Overflow Freedom | `TypedTLA/Rational.lean` | `Rat.zero_den_eq_one`, `Rat.mkNorm_cross_mul`, `Rat.eq_iff_cross_mul`, `Rat.cmp_eq_iff`, `Rat.cmp_swap`, `Rat.lt_irrefl`, `Rat.lt_trans`, `Rat.lt_trichotomy`, `Rat.add_sound`, `Rat.sub_sound`, `Rat.mul_sound`, `Rat.div_sound`, `Rat.add_comm`, `Rat.add_assoc`, `Rat.mul_comm`, `Rat.mul_assoc`, `Rat.add_neg_cancel`, `Rat.mul_div_cancel`, `smallRat_roundtrip`, `smallRat_inj`, `smallRat_cross_mul_no_i64_overflow` |
| `#field` Ghost Fields & Non-Interference: Static Taint Soundness, Exact Safety / Deadlock / LTL / Fair Liveness Erasure & Ghost-Only Stutter Sharpness | `TypedTLA/Ghost.lean` | `ghost_taint_expr_noninterf`, `ghost_taint_check_sound`, `ghost_erasure_safety_iff`, `ghost_erasure_deadlock_iff`, `ghost_erasure_ltl_iff`, `ghost_erasure_fair_liveness_iff`, `ghost_only_stutter_liveness_counterexample` |
| Traits, Linearity, Inter-Procedural Commit Rule & SROA Subfield Flattening | `TypedTLA/TraitsSROA.lean` | `linearity_no_double_consume`, `canStop_sound`, `performsEffect_sound`, `commit_rule_sound`, `commit_rule_necessary_counterexample`, `sroa_unflatten_flatten_eq`, `sroa_flatten_unflatten_eq`, `sroa_k_step_reach_iff`, `sroa_safety_deadlock_iff`, `sroa_temporal_iff`, `sroa_fairness_iff`, `sroa_trace_unflatten_iff` |
| RFD0007 State Views (`view = ..`): Concrete-Trace Soundness, Congruent Quotient Safety & Depth, Combined `view ∘ symmetry`, Non-Congruent Safety & Liveness Counterexamples | `TypedTLA/Views.lean` | `view_explorer_concrete_trace_sound`, `view_congruence_reach_iff`, `view_congruence_safety_sound_and_complete`, `view_congruence_shortest_depth_exact`, `view_symmetry_equivariant_congruence`, `view_symmetry_commuting_rep_congruence`, `view_noncongruent_drops_violation_counterexample`, `view_noncongruent_breaks_liveness_counterexample` |
| Defunctionalized HOFs / Closures & `Result<T, E>` / `?` Hoisting: Step-by-Step Closure Equivalence, Capture Preservation, HOF Beta-Reduction, Hygienic `?` Lowering & Short-Circuiting | `TypedTLA/ClosuresTry.lean` | `defunc_eval_equiv`, `hof_beta_reduce_equiv`, `defunc_capture_preservation`, `try_hoist_equiv_gen`, `try_hoist_equiv`, `try_short_circuit_skips_rhs`, `try_hygiene_no_capture` |
| RFD0016 Guard & Write Coverage Transforms (`requires.rs`, `writes.rs`): Stuttering-Probe Invariance, Conjunction Splitting, Unique-Cause MC/DC & Short-Circuit Refusal, Tail-Call Wrappers, Weak-Mutation Dual Evaluation & Blame-Drop Non-Interference | `TypedTLA/CoverageTransforms.lean` | `probe_augment_reach_iff`, `probe_augment_minDist_iff`, `probe_augment_safety_iff`, `probe_first_witness_is_shortest`, `probe_step_property_counterexample`, `splitRequire_eval_eq`, `splitRequire_atomic`, `uniqueCause_goal_iff`, `uniqueCause_any_goal_iff`, `shortCircuit_goal_iff`, `uniqueCause_implies_shortCircuit`, `shortCircuit_avoids_undef_witness`, `tailCall_wrapper_sound_and_complete`, `writeGoal_sound_and_complete`, `writeGoal_vs_guardGoal_separation_witness`, `writeGoal_blame_drop_preserves_remaining` |

## Coverage

All 29 modules plus the root audit module `TypedTLA.lean` (`19,414` lines of pure Lean 4,
213 `#print axioms` checks, zero `sorry`, zero Mathlib, zero custom axioms) mechanize the
complete formal development of `paper/typed-tla.tex` end-to-end (including Prop. 8.5 EPR
decidability, the NNF LTL-to-Büchi tableau reduction, named struct/variant lowering, COI,
and POR) alongside the v0.16–v0.17 language and algorithmic extensions (sized floats, exact
rationals / `SmallRat`, `#field` ghost non-interference, traits / linearity / commit rule /
SROA flattening, RFD0007 state views, defunctionalized closures / HOF beta-reduction /
hygienic `?` hoisting, and RFD0016 guard & write coverage transforms).

## Scope

This is mathematical meta-theory of Spock's calculus and core lowering / model-checking
transforms. It does not verify the Rust checker, its compiled engine, its SMT encoding, or
an application implementation. Features outside these modules—such as `Nat` (RFD0018),
`exists` and multi-arm `any` (RFD0019), rooted modules (RFD0020), and the suite commands
(RFD0021)—are tested in Rust rather than proved here. The Lean `Nat` in these files is
Lean's own natural-number type, used in the proofs, not Spock's `Nat`.

//! Exercise the device verdict directly. CPU replay or a CPU fallback would
//! hide missing fairness and product-graph transitions in these fixtures.

use super::*;
use spock_engine::{LiveAutomaton, LiveFair, LiveLiteral, LivePart};

fn load(ctx: &CudaCtx) -> CudaMod<'_> {
    let _scope = crate::CacheScope::enter(None);
    let mut budget = Duration::from_secs(20);
    compile_and_load(ctx, &kernels::source().unwrap(), &mut budget).unwrap().0
}

fn accepting(
    ctx: &CudaCtx,
    module: &CudaMod<'_>,
    part: LivePart,
    states: &[u32],
    edges: &[(u32, u32, u32)],
) -> bool {
    let upload = |words: &[u32]| {
        let buf = ctx.alloc(size_of_val(words)).unwrap();
        buf.upload_slice(words).unwrap();
        buf
    };
    let bits = upload(states);
    let src = upload(&edges.iter().map(|e| e.0).collect::<Vec<_>>());
    let dst = upload(&edges.iter().map(|e| e.1).collect::<Vec<_>>());
    let labels = upload(&edges.iter().map(|e| e.2).collect::<Vec<_>>());
    let graph = Graph {
        n_init: 1,
        seen_count: states.len(),
        edge_count: edges.len(),
        state_bits: &bits,
        edge_src: &src,
        edge_dst: &dst,
        edge_bits: &labels,
        level_edge_ranges: &[(0, edges.len())],
        depth: 1,
        generated: 1 + edges.len() as u64,
    };
    let live = PackedLiveness { state_preds: vec![], step_preds: vec![], parts: vec![part] };
    match check_graph(ctx, module, &live, graph).unwrap() {
        Some(PackedOutcome::LivenessViolation { .. }) => true,
        None => false,
        other => panic!("unexpected raw CUDA result {other:?}"),
    }
}

fn part() -> LivePart {
    LivePart {
        name: "test".to_owned(),
        automaton: LiveAutomaton {
            initial: vec![0],
            labels: vec![vec![]],
            next: vec![vec![0]],
            accepting: vec![vec![true]],
        },
        fair: vec![],
    }
}

fn fairness(bit: u32, strong: bool) -> LiveFair {
    LiveFair { strong, enabled: bit, enabled_positive: true, taken: bit, taken_positive: true }
}

#[test]
fn cuda_fairness_and_recurrent_subcomponents() {
    let Ok(ctx) = CudaCtx::new() else { return };
    let module = load(&ctx);
    let mut p = part();
    p.fair = vec![fairness(0, false)];
    // A stutter is fair exactly when the obligation is disabled.
    assert!(accepting(&ctx, &module, p.clone(), &[0], &[]));
    assert!(!accepting(&ctx, &module, p.clone(), &[1], &[]));

    // The only witness is in a partial warp in a second block.
    let mut parallel = vec![(0, 1, 0); BLOCK_THREADS as usize];
    parallel.push((1, 0, 1));
    assert!(accepting(&ctx, &module, p.clone(), &[1, 1], &parallel));
    // The second action rules out stuttering. Weak fairness of the first
    // action holds at state 1, but strong fairness must remove state 0.
    p.fair.push(fairness(1, false));
    let cycle = [(0, 1, 2), (1, 0, 2)];
    assert!(accepting(&ctx, &module, p.clone(), &[3, 2], &cycle));
    p.fair[0].strong = true;
    assert!(!accepting(&ctx, &module, p.clone(), &[3, 2], &cycle));
    // After pruning, 1 <-> 2 is still a fair cycle.
    assert!(accepting(&ctx, &module, p, &[3, 2, 2], &[(0, 1, 2), (1, 0, 2), (1, 2, 2), (2, 1, 2)]));
}

#[test]
fn cuda_product_requires_reachable_acceptance_and_stutter_closure() {
    let Ok(ctx) = CudaCtx::new() else { return };
    let module = load(&ctx);
    let mut p = part();
    p.automaton.labels = vec![
        vec![LiveLiteral { step: true, pred: 0, positive: true, stutter: Some(false) }],
        vec![],
    ];
    p.automaton.next = vec![vec![1], vec![1]];
    p.automaton.accepting = vec![vec![false, true]];
    assert!(!accepting(&ctx, &module, p.clone(), &[0, 0], &[(0, 1, 0)]));
    assert!(accepting(&ctx, &module, p.clone(), &[0, 0], &[(0, 1, 1)]));
    // No real edges. A cross-automaton stutter must visit both acceptance sets.
    p.automaton.labels[0].clear();
    p.automaton.accepting.push(vec![true, false]);
    assert!(!accepting(&ctx, &module, p.clone(), &[0], &[]));
    p.automaton.next[1] = vec![0];
    assert!(accepting(&ctx, &module, p, &[0], &[]));
}

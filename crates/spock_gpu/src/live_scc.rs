//! Shared GPU layout for the product automaton and its fairness constraints.

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct LiveSccParams {
    pub(crate) n_states: u32,
    pub(crate) n_edges: u32,
    pub(crate) n_auto: u32,
    pub(crate) n_verts: u32,
    pub(crate) all_acc_mask: u32,
    pub(crate) n_wf: u32,
    pub(crate) n_sf: u32,
    pub(crate) n_active_edges: u32,
    pub(crate) q_state_pos: [u32; 32],
    pub(crate) q_state_neg: [u32; 32],
    pub(crate) q_step_pos: [u32; 32],
    pub(crate) q_step_neg: [u32; 32],
    pub(crate) q_next_mask: [u32; 32],
    pub(crate) q_acc_mask: [u32; 32],
    pub(crate) q_stutter_ok: [u32; 32],
    pub(crate) wf_en_spec: [u32; 32],
    pub(crate) wf_tk_spec: [u32; 32],
    pub(crate) sf_en_spec: [u32; 32],
    pub(crate) sf_tk_spec: [u32; 32],
}

impl LiveSccParams {
    /// The summary pass computes acceptance, component sizes and stutter
    /// cycles before the model-specific kernel evaluates fairness labels.
    pub(crate) fn summary(self) -> Self {
        Self { n_wf: 0, n_sf: 0, ..self }
    }
}

pub(crate) fn build_scc_params(
    part: &spock_engine::LivePart,
    n_states: u32,
    n_edges: u32,
) -> Result<LiveSccParams, String> {
    let auto = &part.automaton;
    let k = auto.labels.len();
    // Packed programs can also come from callers of the public raw GPU APIs.
    // Validate the automaton before seeding vertices or forming bit masks.
    if !(1..=32).contains(&k)
        || auto.next.len() != k
        || auto.initial.iter().chain(auto.next.iter().flatten()).any(|&q| q as usize >= k)
        || auto.accepting.len() > 32
        || auto.accepting.iter().any(|set| set.len() != k)
        || auto
            .labels
            .iter()
            .flatten()
            .any(|lit| lit.pred >= 32 || (lit.step && lit.stutter.is_none()))
        || part.fair.len() > 32
        || part.fair.iter().any(|f| f.enabled >= 32 || f.taken >= 32)
    {
        return Err("invalid GPU liveness automaton or predicate index".to_owned());
    }
    let n_verts = (n_states as u64)
        .checked_mul(k as u64)
        .filter(|&v| v < (1u64 << 31))
        .ok_or_else(|| "liveness product graph exceeds 2^31 GPU vertices".to_owned())?
        as u32;

    let mut sp = LiveSccParams {
        n_states,
        n_edges,
        n_auto: k as u32,
        n_verts,
        all_acc_mask: if auto.accepting.len() == 32 {
            u32::MAX
        } else {
            (1u32 << auto.accepting.len()) - 1
        },
        ..LiveSccParams::default()
    };

    for (q, lits) in auto.labels.iter().enumerate() {
        let mut s_pos = 0u32;
        let mut s_neg = 0u32;
        let mut e_pos = 0u32;
        let mut e_neg = 0u32;
        let mut stutter_ok = true;
        for lit in lits {
            let bit = 1u32 << lit.pred;
            if lit.step {
                if lit.positive {
                    e_pos |= bit;
                } else {
                    e_neg |= bit;
                }
                if lit.stutter != Some(true) {
                    stutter_ok = false;
                }
            } else if lit.positive {
                s_pos |= bit;
            } else {
                s_neg |= bit;
            }
        }
        sp.q_state_pos[q] = s_pos;
        sp.q_state_neg[q] = s_neg;
        sp.q_step_pos[q] = e_pos;
        sp.q_step_neg[q] = e_neg;
        sp.q_stutter_ok[q] = u32::from(stutter_ok);

        let mut nm = 0u32;
        for &next_q in &auto.next[q] {
            nm |= 1u32 << next_q;
        }
        sp.q_next_mask[q] = nm;

        let mut acc = 0u32;
        for (ai, set) in auto.accepting.iter().enumerate() {
            if set.get(q).copied().unwrap_or(false) {
                acc |= 1u32 << ai;
            }
        }
        sp.q_acc_mask[q] = acc;
    }

    let mut n_wf = 0usize;
    let mut n_sf = 0usize;
    for f in &part.fair {
        let en_spec = (f.enabled & 31) | if f.enabled_positive { 0x8000_0000 } else { 0 };
        let tk_spec = (f.taken & 31) | if f.taken_positive { 0x8000_0000 } else { 0 };
        if f.strong {
            sp.sf_en_spec[n_sf] = en_spec;
            sp.sf_tk_spec[n_sf] = tk_spec;
            n_sf += 1;
        } else {
            sp.wf_en_spec[n_wf] = en_spec;
            sp.wf_tk_spec[n_wf] = tk_spec;
            n_wf += 1;
        }
    }
    sp.n_wf = n_wf as u32;
    sp.n_sf = n_sf as u32;
    Ok(sp)
}

pub(crate) const RECURRENCE_ROUNDS: u32 = 64;

/// When Init already fills the graph, a long transient can leave a large
/// product even though very few states can recur. Try a bounded necessary
/// condition before constructing that product. The bound affects cost only.
pub(crate) fn recurrence_params(
    live: &crate::lower::PackedLiveness,
    n_init: usize,
    seen_count: usize,
    edge_count: usize,
) -> Result<Option<LiveSccParams>, String> {
    let [part] = live.parts.as_slice() else { return Ok(None) };
    if n_init != seen_count
        || seen_count < 4096
        || edge_count == 0
        || part.fair.is_empty()
        || part.automaton.accepting.is_empty()
    {
        return Ok(None);
    }
    let states = u32::try_from(seen_count).map_err(|_| "too many liveness states")?;
    let edges = u32::try_from(edge_count).map_err(|_| "too many liveness edges")?;
    let sp = build_scc_params(part, states, edges)?;
    // An acceptance set with an unguarded label will always be possible
    // on every surviving state. Avoid the scan if all sets are like this.
    let mut unconditional = 0;
    for q in 0..sp.n_auto as usize {
        if sp.q_state_pos[q] | sp.q_state_neg[q] == 0 {
            unconditional |= sp.q_acc_mask[q];
        }
    }
    Ok((unconditional != sp.all_acc_mask).then_some(sp))
}

#[cfg(test)]
mod tests {
    use super::*;
    use spock_engine::{LiveAutomaton, LiveLiteral, LivePart};

    #[test]
    fn validate_product_indices_before_packing_masks() {
        let part = LivePart {
            name: "progress".into(),
            automaton: LiveAutomaton {
                initial: vec![0],
                labels: vec![vec![]],
                next: vec![vec![0]],
                accepting: vec![vec![true]; 32],
            },
            fair: vec![],
        };
        let build = |part: &LivePart| build_scc_params(part, 2, 1);
        assert_eq!(build(&part).unwrap().all_acc_mask, u32::MAX);
        for change in [
            (|a: &mut LiveAutomaton| a.initial[0] = 1) as fn(&mut LiveAutomaton),
            |a| a.next[0].push(1),
            |a| a.next.clear(),
            |a| a.accepting[0].clear(),
            |a| a.accepting.push(vec![false]),
            |a| {
                a.labels[0].push(LiveLiteral {
                    pred: 32,
                    step: false,
                    positive: true,
                    stutter: None,
                })
            },
        ] {
            let mut bad = part.clone();
            change(&mut bad.automaton);
            assert!(build(&bad).is_err());
        }
    }
}

use crate::packed_cpu::{Kernel, Plan};
use crate::{Backend, Options, Seed, trace};
use std::collections::HashSet;

#[test]
fn every_reachable_parent_has_the_same_successors_as_the_vm() {
    std::thread::Builder::new()
        .stack_size(32 << 20)
        .spawn(|| {
            let source = include_str!("../../../../specs/two_phase.spock");
            let program = spock_types::load("two_phase.spock", source, None).unwrap();
            let Seed::Ready { consts, init_states, .. } =
                crate::seed(&program, &Options { workers: 1, ..Options::exact() })
            else {
                panic!("expected an initial state")
            };
            let p =
                crate::packed::lower::lower(&program, &consts, &init_states, 8, 3, false).unwrap();
            let kernel = Kernel::compile(&Plan::verify(&p).unwrap()).unwrap();
            let options = trace::Options::default();
            let mut vm = trace::Session::open_on(&program, &options, Backend::Vm).unwrap();
            let mut todo = vm.initial_states(2).unwrap();
            let mut seen = HashSet::new();
            let mut edges = 0;
            let mut scratch = vec![0; p.actions.len()];
            let n = crate::packed_cpu::native::BLOCK;
            let mut out = vec![0; n * p.actions.len()];
            let mut ends = vec![0; n];
            assert!(kernel.expand(&[], &mut out, &mut ends).is_none());
            assert!(kernel.expand(&vec![0; n + 1], &mut out, &mut ends).is_none());
            assert!(kernel.expand(&[0], &mut [], &mut ends).is_none());
            assert!(kernel.expand(&[0], &mut out, &mut []).is_none());
            while let Some(state) = todo.pop() {
                let words = p.layout.pack_state(&state.fields).unwrap();
                assert_eq!(words.len(), 1);
                let key = u64::from(words[0]);
                if !seen.insert(key) {
                    continue;
                }
                assert_eq!(p.layout.unpack_state(&words), state.fields);
                assert!(kernel.valid(key));
                let mut vm = trace::Session::open_from_frontier_on(
                    &program,
                    &options,
                    &[state],
                    1,
                    Backend::Vm,
                )
                .unwrap();
                let steps = vm.enabled_steps(129).unwrap();
                let mut expected = vec![];
                for step in steps {
                    expected
                        .push(u64::from(p.layout.pack_state(&step.next_state.fields).unwrap()[0]));
                    todo.push(step.next_state);
                }
                let mut actual = kernel.expand(&[key], &mut scratch, &mut [0]).unwrap().to_vec();
                actual.sort_unstable();
                expected.sort_unstable();
                assert_eq!(actual, expected, "parent key {key}");
                edges += actual.len();
            }
            assert_eq!((seen.len(), edges), (288, 1145));
        })
        .unwrap()
        .join()
        .unwrap();
}

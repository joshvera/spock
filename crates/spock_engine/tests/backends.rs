//! The two backends, machine code and the VM's loop (RFD0011), give the same report on the
//! models in `specs/`: the verdict, the counts, the depth, the counterexample, and what is left
//! unchecked. Each model stops after the level that passes [`MAX_DISTINCT`] distinct states,
//! where both backends must stop alike. The models in [`SLOW`] take more than two seconds in a
//! debug build and are left to `redteam/engine/backend_diff.py`, which compares every model in
//! full on a release build.
//!
//! `SPOCK_VM=1 cargo gc test -p spock_engine` runs every other test on the loop, against the
//! answers they expect.

use std::sync::Mutex;

use spock_engine::{Backend, Options, Report, check_on};

const MAX_DISTINCT: u64 = 1_000;

/// Files and models whose first level is big, or whose states are costly to compute: over two
/// seconds in a debug build, at any cap.
const SLOW: &[(&str, &str)] = &[
    ("bakery.spock", "two_procs"),
    ("braf.spock", "braf"),
    ("bcast_byz.spock", "no_bcast"),
    ("car_talk_puzzle.spock", "model_2"),
    ("coffee_can.spock", "thousand_beans"),
    ("coffee_can.spock", "three_thousand_beans"),
    ("elevator.spock", "safety_large"),
    ("fast_paxos.spock", "four_replicas"),
    ("game_of_life.spock", "four_by_four"),
    ("inner_serial.spock", "mc"),
    ("quicksort.spock", "three_values"),
    ("reachability_test.spock", "all_graphs"),
    ("simplified_paxos.spock", "four_replicas"),
];

/// The models a `.spock` file declares, as `model NAME` at the start of a line.
fn models(source: &str) -> Vec<String> {
    source
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("model "))
        .filter_map(|rest| {
            let name: String =
                rest.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
            (!name.is_empty()).then_some(name)
        })
        .collect()
}

/// What a report says, without the time it took.
fn answer(r: &Report) -> impl PartialEq + std::fmt::Debug {
    (r.distinct, r.generated, r.depth, r.outcome.clone(), r.unchecked.clone())
}

#[test]
fn machine_code_and_the_loop_agree_on_the_models_in_specs() {
    let dir = format!("{}/../../specs", env!("CARGO_MANIFEST_DIR"));
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .expect("specs/")
        .map(|e| e.expect("an entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "spock"))
        .collect();
    files.sort();
    let (mut jobs, mut skipped) = (Vec::new(), 0);
    for path in &files {
        let source = std::fs::read_to_string(path).expect("a spec");
        let file = path.file_name().and_then(|f| f.to_str()).expect("a file name");
        for model in models(&source) {
            if SLOW.contains(&(file, model.as_str())) {
                skipped += 1;
            } else {
                jobs.push((path.display().to_string(), source.clone(), model));
            }
        }
    }
    assert_eq!(skipped, SLOW.len(), "a model in SLOW isn't in specs/");
    let options = Options {
        workers: 1,
        progress: false,
        max_distinct: Some(MAX_DISTINCT),
        expected_distinct: None,
    };
    let next = Mutex::new(0);
    let (compared, differences) = (Mutex::new(0), Mutex::new(Vec::new()));
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| {
                loop {
                    let job = {
                        let mut next = next.lock().expect("the next job");
                        *next += 1;
                        jobs.get(*next - 1)
                    };
                    let Some((path, source, model)) = job else { return };
                    // A spec the front end rejects has nothing for the engine to agree on.
                    let Ok(program) = spock_types::load(path, source, Some(model)) else {
                        continue;
                    };
                    let machine = check_on(&program, &options, Backend::MachineCode);
                    let vm = check_on(&program, &options, Backend::Vm);
                    *compared.lock().expect("the count") += 1;
                    if answer(&machine) != answer(&vm) {
                        let (m, v) = (answer(&machine), answer(&vm));
                        let difference =
                            format!("{path} {model}:\n  machine code: {m:?}\n  VM: {v:?}");
                        differences.lock().expect("the differences").push(difference);
                    }
                }
            });
        }
    });
    let (compared, differences) =
        (compared.into_inner().unwrap(), differences.into_inner().unwrap());
    assert!(compared > 150, "only {compared} models compared");
    assert!(
        differences.is_empty(),
        "{} of {compared} differ:\n{}",
        differences.len(),
        differences.join("\n")
    );
}

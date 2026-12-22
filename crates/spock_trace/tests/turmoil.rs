//! Deterministic distributed simulation tests powered by `turmoil` + `spock_trace`.
//!
//! Spins up a real simulated TCP warehouse server and two concurrent clients inside Turmoil's
//! single-threaded deterministic runtime (with latency, random host scheduling, and network
//! partitions + repair), recording every post-state transition against `examples/stock_ledger.spock`.

#![cfg(feature = "turmoil")]

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::json;
use spock_trace::{Coverage, Spec, Trace, turmoil::SimulationFailure};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LEDGER: Spec<'static> = Spec::new(
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/stock_ledger.spock"),
    Some("conserved"),
);

struct Ledger {
    free: i64,
    held: i64,
    drop_credit: bool,
}

impl Ledger {
    fn new(stock: i64, drop_credit: bool) -> Self {
        Self { free: stock, held: 0, drop_credit }
    }

    fn apply(&mut self, op: u8, trace: &Trace) -> bool {
        match op {
            b'R' if self.free > 0 => {
                self.free -= 1;
                self.held += 1;
                trace.step("reserve", (), json!({ "free": self.free, "held": self.held }));
                true
            }
            b'C' if self.held > 0 => {
                self.held -= 1;
                if !self.drop_credit {
                    self.free += 1;
                }
                trace.step("cancel", (), json!({ "free": self.free, "held": self.held }));
                true
            }
            _ => false,
        }
    }
}

fn wire_cluster(
    sim: &mut turmoil::Sim<'_>,
    trace: Trace,
    drop_credit: bool,
    with_partition: bool,
) -> turmoil::Result {
    let state = Arc::new(Mutex::new(Ledger::new(2, drop_credit)));
    trace.init(json!({ "free": 2, "held": 0 }));

    let server_state = Arc::clone(&state);
    let server_trace = trace.clone();
    sim.host("warehouse", move || {
        let state = Arc::clone(&server_state);
        let trace = server_trace.clone();
        async move {
            let listener = turmoil::net::TcpListener::bind("0.0.0.0:7000").await?;
            loop {
                let (mut stream, _) = listener.accept().await?;
                let state = Arc::clone(&state);
                let trace = trace.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1];
                    while let Ok(1) = stream.read(&mut buf).await {
                        let applied = {
                            let mut guard = state.lock().unwrap();
                            guard.apply(buf[0], &trace)
                        };
                        let reply = if applied { b'K' } else { b'N' };
                        if stream.write_all(&[reply]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        }
    });

    for (name, ops) in [("client-a", b"RCR".as_slice()), ("client-b", b"RC".as_slice())] {
        sim.client(name, async move {
            for &op in ops {
                loop {
                    let rpc = async {
                        let mut stream = turmoil::net::TcpStream::connect("warehouse:7000").await?;
                        stream.write_all(&[op]).await?;
                        let mut ack = [0u8; 1];
                        stream.read_exact(&mut ack).await?;
                        Ok::<_, std::io::Error>(())
                    };
                    if matches!(
                        tokio::time::timeout(Duration::from_millis(50), rpc).await,
                        Ok(Ok(()))
                    ) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
            Ok(())
        });
    }

    if with_partition {
        sim.client("chaos", async {
            tokio::time::sleep(Duration::from_millis(10)).await;
            turmoil::partition("client-a", "warehouse");
            tokio::time::sleep(Duration::from_millis(40)).await;
            turmoil::repair("client-a", "warehouse");
            Ok(())
        });
    }

    Ok(())
}

#[test]
fn turmoil_healthy_distributed_ledger_conforms_across_seeds_and_partitions() {
    let report = LEDGER
        .turmoil()
        .seeds(0..12)
        .configure(|b| {
            b.simulation_duration(Duration::from_secs(10));
            b.min_message_latency(Duration::from_millis(1));
            b.max_message_latency(Duration::from_millis(15));
        })
        .coverage(Coverage::new().require_all_actions().require_all_fields())
        .assert_conforms(|sim, trace| wire_cluster(sim, trace, false, true));

    assert_eq!(report.seeds_run.len(), 12);
    assert!(report.coverage.actions.contains("State::reserve"));
    assert!(report.coverage.actions.contains("State::cancel"));
    assert!(report.coverage.observed_fields.contains("free"));
    assert!(report.coverage.observed_fields.contains("held"));
}

#[test]
fn turmoil_planted_bug_reports_exact_failing_seed_and_replays_deterministically() {
    let err = LEDGER
        .turmoil()
        .seeds(100..110)
        .configure(|b| {
            b.simulation_duration(Duration::from_secs(10));
            b.min_message_latency(Duration::from_millis(1));
            b.max_message_latency(Duration::from_millis(15));
        })
        .run(|sim, trace| wire_cluster(sim, trace, true, false))
        .expect_err("dropped credit bug must diverge from stock_ledger.spock");

    let failing_seed = err.seed.expect("must identify the exact failing seed");
    assert!(matches!(err.kind, SimulationFailure::Conformance(_)));
    let msg = err.to_string();
    assert!(msg.contains(&format!("SPOCK_TURMOIL_SEED={failing_seed}")), "{msg}");
    let first_line = err.rejected().expect("conformance rejection").line;
    assert!(first_line.is_some());

    // Replaying the exact failing seed reproduces the exact same divergence line.
    let replay = LEDGER
        .turmoil()
        .seed(failing_seed)
        .configure(|b| {
            b.simulation_duration(Duration::from_secs(10));
            b.min_message_latency(Duration::from_millis(1));
            b.max_message_latency(Duration::from_millis(15));
        })
        .run(|sim, trace| wire_cluster(sim, trace, true, false))
        .expect_err("replay must reproduce the exact divergence");
    assert_eq!(replay.seed, Some(failing_seed));
    assert_eq!(replay.rejected().and_then(|r| r.line), first_line);
}

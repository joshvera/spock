//! Self-hosted Deterministic Simulation Test of Spock ITSELF:
//! compiles real `.spock` specs with `spock_types`, checks them with `spock_engine`, and caches
//! reports with `spock_check::Cache` (`spock_cache`) inside `spock-dst-wasm` under real VFS
//! power-loss, torn writes, `EIO`, `ENOSPC`, silent bit-rot, NTP wall-clock jumps, and `BuildId`
//! upgrades!

use std::{fs, path::Path};

use serde::Serialize;
use serde_json::json;
use spock_cache::{BuildId, Digest};
use spock_check::{Cache, Source, check};
use spock_engine::{Options, Outcome, Report};
use spock_ir::Program;
use spock_trace::dst::{Ctl, Emitter, Intensity, Rng};

const CACHE_PATH: &str = "/spock-cache";
const STORE_FILE: &str = "/spock-cache/v1/store";

const SPEC_OK: &str = "
struct Counter { x: Int }
impl Counter {
    action init() -> Counter { Counter { x: 0 } }
    action next(self) -> Counter {
        require self.x < 4;
        Counter { x: self.x + 1 }
    }
    fn bound(self) -> Bool { self.x <= 4 }
}
model ok_counter {
    init = Counter::init;
    next = Counter::next;
    invariants = [Counter::bound];
    deadlock = false;
}
";

const SPEC_VIOLATION: &str = "
struct Counter { x: Int }
impl Counter {
    action init() -> Counter { Counter { x: 0 } }
    action next(self) -> Counter {
        require self.x < 5;
        Counter { x: self.x + 1 }
    }
    fn small(self) -> Bool { self.x < 3 }
}
model bad_counter {
    init = Counter::init;
    next = Counter::next;
    invariants = [Counter::small];
    deadlock = false;
}
";

const SPEC_TOGGLE: &str = "
struct Toggle { on: Bool, flips: Int }
impl Toggle {
    action init() -> Toggle { Toggle { on: false, flips: 0 } }
    action next(self) -> Toggle {
        require self.flips < 3;
        Toggle { on: !self.on, flips: self.flips + 1 }
    }
    fn valid(self) -> Bool { self.flips >= 0 && self.flips <= 3 }
}
model toggle {
    init = Toggle::init;
    next = Toggle::next;
    invariants = [Toggle::valid];
    deadlock = false;
}
";

fn load_prog(name: &str, src: &str, model: &str) -> Program {
    spock_types::load(name, src, Some(model)).unwrap_or_else(|d| panic!("{}", d.render(name, src)))
}

fn single_thread_opts() -> Options {
    Options { workers: 1, progress: false, max_distinct: None, ..Options::default() }
}

fn verdict_sig(r: &Report) -> (u64, bool) {
    (r.distinct, matches!(r.outcome, Outcome::Ok))
}

#[derive(Serialize)]
struct Obs {
    verdict_sound: bool,
    no_cross_build_hit: bool,
    build_epoch: u64,
    cache_hits: u64,
    faults_active: bool,
    healed: bool,
}

fn main() {
    let bug_stale_build = std::env::args().any(|a| a == "--bug-stale-build");
    let steps = spock_trace::dst::env_steps(20);
    let mut rng = Rng::from_env();
    let mut ctl = Ctl::connect().expect("run inside spock-dst-wasm (`spock test`)");
    let mut out = Emitter::stdout();

    ctl.trace_enable(&["vfs", "faults", "clock"]).unwrap();

    let opts = single_thread_opts();
    let progs = [
        load_prog("ok.spock", SPEC_OK, "ok_counter"),
        load_prog("bad.spock", SPEC_VIOLATION, "bad_counter"),
        load_prog("toggle.spock", SPEC_TOGGLE, "toggle"),
    ];
    let oracles: Vec<(u64, bool)> =
        progs.iter().map(|p| verdict_sig(&spock_engine::check(p, &opts))).collect();

    let mut build_epoch: u64 = 1;
    let mut seen_in_current_build = [false; 3];
    let mut cache = Cache::open_with_build(
        Path::new(CACHE_PATH),
        BuildId::from_digest(Digest::of(&build_epoch)),
    )
    .expect("open spock_check cache in virtual VFS");

    let mut verdict_sound = true;
    let mut no_cross_build_hit = true;
    let mut cache_hits: u64 = 0;
    let mut faults_active = false;
    let mut healed = true;

    let obs = |verdict_sound: bool,
               no_cross_build_hit: bool,
               build_epoch: u64,
               cache_hits: u64,
               faults_active: bool,
               healed: bool| Obs {
        verdict_sound,
        no_cross_build_hit,
        build_epoch,
        cache_hits,
        faults_active,
        healed,
    };

    out.init(obs(
        verdict_sound,
        no_cross_build_hit,
        build_epoch,
        cache_hits,
        faults_active,
        healed,
    ));

    for step in 0..steps {
        let op = if step + 1 == steps {
            3 // Always end with heal_and_recheck
        } else {
            rng.usize(4)
        };

        match op {
            // 0: Check a model through `spock_check::check` (real `spock_engine` + `spock_cache`!)
            0 => {
                let m = rng.usize(progs.len());
                let checked = check(&progs[m], &opts, Some(&cache));
                if verdict_sig(&checked.report) != oracles[m] {
                    verdict_sound = false;
                }
                let hit = matches!(checked.source, Source::Cache { .. });
                if hit {
                    cache_hits += 1;
                    if !seen_in_current_build[m] {
                        no_cross_build_hit = false;
                    }
                }
                seen_in_current_build[m] = true;
                out.step(
                    "SpockCheckDst::check_model",
                    json!([m]),
                    obs(
                        verdict_sound,
                        no_cross_build_hit,
                        build_epoch,
                        cache_hits,
                        faults_active,
                        healed,
                    ),
                );
            }

            // 1: Upgrade Spock `BuildId` — new build MUST never serve previous build's cache!
            1 => {
                build_epoch += 1;
                seen_in_current_build = [false; 3];
                let effective_id = if bug_stale_build { 1u64 } else { build_epoch };
                cache = Cache::open_with_build(
                    Path::new(CACHE_PATH),
                    BuildId::from_digest(Digest::of(&effective_id)),
                )
                .expect("reopen cache with new BuildId");
                out.step0(
                    "SpockCheckDst::rotate_build",
                    obs(
                        verdict_sound,
                        no_cross_build_hit,
                        build_epoch,
                        cache_hits,
                        faults_active,
                        healed,
                    ),
                );
            }

            // 2: Inject disk/clock chaos underneath `spock_check`'s on-disk store!
            2 => {
                faults_active = true;
                let kind = rng.usize(6);
                match kind {
                    0 => {
                        let _ = ctl.vfs_power_loss();
                    }
                    1 => {
                        let _ = ctl.vfs_inject_torn_write(24);
                    }
                    2 => {
                        let _ = ctl.vfs_set_max_bytes(Some(256));
                    }
                    3 => {
                        if let Ok(bytes) = fs::read(STORE_FILE)
                            && bytes.len() > 40
                        {
                            let _ = ctl.vfs_corrupt_file(STORE_FILE, bytes.len() - 1, 0xFF);
                        }
                    }
                    4 => {
                        let _ = ctl.time_jump_wall_ms(-60_000);
                    }
                    _ => {
                        let _ = ctl.faults_chaos(Intensity::High, &["vfs"]);
                    }
                }
                out.step(
                    "SpockCheckDst::inject_disk_chaos",
                    json!([kind]),
                    obs(
                        verdict_sound,
                        no_cross_build_hit,
                        build_epoch,
                        cache_hits,
                        faults_active,
                        healed,
                    ),
                );
            }

            // 3: Clear faults, warp clock, verify cache recovers cleanly & serves valid hits!
            _ => {
                ctl.faults_clear().unwrap();
                ctl.time_advance_ms(10_000).unwrap();
                faults_active = false;

                let m = rng.usize(progs.len());
                let first = check(&progs[m], &opts, Some(&cache));
                if verdict_sig(&first.report) != oracles[m] {
                    verdict_sound = false;
                }
                if matches!(first.source, Source::Cache { .. }) {
                    cache_hits += 1;
                    if !seen_in_current_build[m] {
                        no_cross_build_hit = false;
                    }
                }
                seen_in_current_build[m] = true;

                // Second immediate check on clean disk MUST hit cache with exact same verdict!
                let second = check(&progs[m], &opts, Some(&cache));
                if verdict_sig(&second.report) != oracles[m] {
                    verdict_sound = false;
                }
                let hit2 = matches!(second.source, Source::Cache { .. });
                if hit2 {
                    cache_hits += 1;
                }
                healed = hit2 && verdict_sig(&second.report) == oracles[m];

                out.step0(
                    "SpockCheckDst::heal_and_recheck",
                    obs(
                        verdict_sound,
                        no_cross_build_hit,
                        build_epoch,
                        cache_hits,
                        faults_active,
                        healed,
                    ),
                );
            }
        }
    }

    out.flush();
}

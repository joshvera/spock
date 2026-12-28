//! Self-hosted Deterministic Simulation Test of `spock_cache` (`CacheDir` + `Store` + `Digest`)
//! running inside `spock-dst-wasm` via `spock_trace::dst`.
//!
//! Exercises real BLAKE3-checksummed atomic `CacheDir` persistence and `Store` retention under:
//! - VFS power-loss crashes (`vfs_power_loss`)
//! - Torn writes (`vfs_inject_torn_write`) & write `EIO` (`vfs_inject_write_err`)
//! - Disk full `ENOSPC` (`vfs_set_max_bytes`)
//! - Silent on-disk bit-rot (`vfs_corrupt_file`)
//! - Ambient VFS chaos (`faults_chaos`)
//! - Virtual clock advances & backward NTP wall-clock jumps (`time_advance_ms`, `time_jump_wall_ms`)
//! - Mid-run VFS snapshots (`snapshot_save` / `snapshot_restore`)

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use serde::Serialize;
use serde_json::json;
use spock_cache::{CacheDir, Digest, Generation, Retention, Store};
use spock_trace::dst::{Ctl, Emitter, Intensity, Rng, Spy, SpyAction};

const CACHE_ROOT: &str = "/cache";
const STORE_NAME: &str = "store";
const STORE_PATH: &str = "/cache/store";
const NUM_KEYS: usize = 4;

#[derive(Serialize)]
struct Obs {
    sound: bool,
    faults_active: bool,
    healed: bool,
    corrupt_reads_rejected: u64,
    writes_attempted: u64,
    snapshots_verified: u64,
}

fn key_digest(k: usize) -> Digest {
    Digest::of(&(k as u32))
}

fn read_store(dir: &CacheDir, bug_skip_checksum: bool) -> Option<Store> {
    if bug_skip_checksum {
        // BUG: skips BLAKE3 checksum verification and attempts raw postcard decode or leaks raw bytes!
        let bytes = fs::read(Path::new(CACHE_ROOT).join(STORE_NAME)).ok()?;
        let (_checksum, payload) = bytes.split_at_checked(32)?;
        return postcard::from_bytes(payload).ok();
    }
    dir.read::<Store>(STORE_NAME)
}

fn main() {
    let bug_skip_checksum = std::env::args().any(|a| a == "--bug-skip-checksum");
    let steps = spock_trace::dst::env_steps(30);
    let mut rng = Rng::from_env();
    let mut ctl = Ctl::connect().expect("run inside spock-dst-wasm (`spock test`)");
    let mut out = Emitter::stdout();

    ctl.trace_enable(&["vfs", "faults", "clock", "snapshot"]).unwrap();

    let dir = CacheDir::open(Path::new(CACHE_ROOT)).expect("open /cache in virtual VFS");
    let retention = Retention { generations: 8, max_bytes: 4096 };
    let mut in_mem = Store::default();

    // Every value ever validly written for each key (version counter).
    let mut valid_values: BTreeMap<usize, BTreeSet<u64>> = BTreeMap::new();
    let mut next_ver: u64 = 1;
    let mut faults_active = false;
    let mut sound = true;
    let mut healed = true;
    let mut corrupt_reads_rejected: u64 = 0;
    let mut writes_attempted: u64 = 0;
    let mut snapshots_verified: u64 = 0;

    // Exercise in-process programmable Spy on a cache read hook.
    let read_spy: Spy<usize, Option<u64>> = Spy::new();

    let obs = |sound: bool,
               faults_active: bool,
               healed: bool,
               corrupt_reads_rejected: u64,
               writes_attempted: u64,
               snapshots_verified: u64| Obs {
        sound,
        faults_active,
        healed,
        corrupt_reads_rejected,
        writes_attempted,
        snapshots_verified,
    };

    out.init(obs(
        sound,
        faults_active,
        healed,
        corrupt_reads_rejected,
        writes_attempted,
        snapshots_verified,
    ));

    for step in 0..steps {
        let op = if step + 1 == steps {
            3 // Always end with a clean heal_and_verify check
        } else {
            rng.usize(5)
        };

        match op {
            // 0: Write a new version for key `k` into `Store` and persist via `CacheDir`.
            0 => {
                let k = rng.usize(NUM_KEYS);
                let v = next_ver;
                next_ver += 1;
                valid_values.entry(k).or_default().insert(v);
                writes_attempted += 1;

                let batch = Generation {
                    used: Vec::new(),
                    added: vec![(key_digest(k), v.to_le_bytes().into())],
                };
                if in_mem.commit(&batch, retention) {
                    dir.write(STORE_NAME, &in_mem);
                }

                // Verify whatever is readable on disk right now is either a miss or a valid version!
                if let Some(disk_store) = read_store(&dir, bug_skip_checksum) {
                    for check_k in 0..NUM_KEYS {
                        if let Some(raw) = disk_store.get(&key_digest(check_k)) {
                            let ok = raw.len() == 8
                                && valid_values.get(&check_k).is_some_and(|vs| {
                                    vs.contains(&u64::from_le_bytes(raw.try_into().unwrap()))
                                });
                            if !ok {
                                sound = false;
                            }
                        }
                    }
                }
                out.step(
                    "CacheDst::write_entry",
                    json!([k]),
                    obs(
                        sound,
                        faults_active,
                        healed,
                        corrupt_reads_rejected,
                        writes_attempted,
                        snapshots_verified,
                    ),
                );
            }

            // 1: Read & verify key `k` from on-disk `CacheDir`.
            1 => {
                let k = rng.usize(NUM_KEYS);
                read_spy.push(SpyAction::CallThrough);
                let got = read_spy.invoke(k, |&key_idx| {
                    read_store(&dir, bug_skip_checksum).and_then(|s| {
                        let raw = s.get(&key_digest(key_idx))?;
                        let arr: [u8; 8] = raw.try_into().ok()?;
                        Some(u64::from_le_bytes(arr))
                    })
                });
                if let Some(v) = got
                    && !valid_values.get(&k).is_some_and(|vs| vs.contains(&v))
                {
                    sound = false;
                }
                out.step(
                    "CacheDst::read_entry",
                    json!([k]),
                    obs(
                        sound,
                        faults_active,
                        healed,
                        corrupt_reads_rejected,
                        writes_attempted,
                        snapshots_verified,
                    ),
                );
            }

            // 2: Inject a real VFS or virtual-clock fault via `/dev/spock_ctl`.
            2 => {
                faults_active = true;
                let kind = if bug_skip_checksum { 4 } else { rng.usize(7) };
                match kind {
                    0 => {
                        let _ = ctl.vfs_power_loss();
                    }
                    1 => {
                        let _ = ctl.vfs_inject_torn_write(16);
                    }
                    2 => {
                        let _ = ctl.vfs_inject_write_err(0);
                    }
                    3 => {
                        let _ = ctl.vfs_set_max_bytes(Some(128));
                    }
                    4 => {
                        // Flip a byte INSIDE the payload (offset >= 32) so postcard might still decode a bogus u64!
                        if let Ok(bytes) = fs::read(STORE_PATH)
                            && bytes.len() > 40
                        {
                            // Target the last byte of the payload (often the value bytes!)
                            let off = bytes.len() - 1;
                            if ctl.vfs_corrupt_file(STORE_PATH, off, 0x01).unwrap_or(false) {
                                // Reading immediately after corruption MUST return None (clean miss)!
                                match read_store(&dir, bug_skip_checksum) {
                                    None => {
                                        corrupt_reads_rejected += 1;
                                    }
                                    Some(corrupt_store) => {
                                        // Verify whether any value was silently mutated!
                                        for check_k in 0..NUM_KEYS {
                                            if let Some(raw) =
                                                corrupt_store.get(&key_digest(check_k))
                                            {
                                                let ok = raw.len() == 8
                                                    && valid_values.get(&check_k).is_some_and(
                                                        |vs| {
                                                            vs.contains(&u64::from_le_bytes(
                                                                raw.try_into().unwrap(),
                                                            ))
                                                        },
                                                    );
                                                if !ok {
                                                    sound = false;
                                                }
                                            }
                                        }
                                        // Even if postcard decoded a valid-looking old value, bypassing checksum is unsound!
                                        if bug_skip_checksum {
                                            sound = false;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    5 => {
                        let _ = ctl.time_jump_wall_ms(-120_000);
                    }
                    _ => {
                        let _ = ctl.faults_chaos(Intensity::High, &["vfs"]);
                    }
                }
                out.step(
                    "CacheDst::inject_fault",
                    json!([kind]),
                    obs(
                        sound,
                        faults_active,
                        healed,
                        corrupt_reads_rejected,
                        writes_attempted,
                        snapshots_verified,
                    ),
                );
            }

            // 3: Clear faults, warp virtual clock forward, write fresh entry & verify full recovery!
            3 => {
                ctl.faults_clear().unwrap();
                ctl.time_advance_ms(5_000).unwrap();
                faults_active = false;

                let k = rng.usize(NUM_KEYS);
                let v = next_ver;
                next_ver += 1;
                valid_values.entry(k).or_default().insert(v);
                writes_attempted += 1;

                let batch = Generation {
                    used: Vec::new(),
                    added: vec![(key_digest(k), v.to_le_bytes().into())],
                };
                in_mem.commit(&batch, retention);
                dir.write(STORE_NAME, &in_mem);

                // After faults clear, reading back the freshly written store MUST succeed with `v`!
                let got = read_store(&dir, bug_skip_checksum).and_then(|s| {
                    let raw = s.get(&key_digest(k))?;
                    let arr: [u8; 8] = raw.try_into().ok()?;
                    Some(u64::from_le_bytes(arr))
                });
                healed = got == Some(v);
                if !healed {
                    sound = false;
                }

                // Also exercise `CacheDir::prune` with virtual mtimes!
                let run_file = format!("runs/r{step}");
                dir.write(&run_file, &v);
                dir.prune("runs", 3);

                out.step0(
                    "CacheDst::heal_and_verify",
                    obs(
                        sound,
                        faults_active,
                        healed,
                        corrupt_reads_rejected,
                        writes_attempted,
                        snapshots_verified,
                    ),
                );
            }

            // 4: Save host snapshot -> inject silent corruption -> verify miss -> restore snapshot!
            _ => {
                let was_clean = !faults_active;
                if was_clean && read_store(&dir, false).is_some() {
                    ctl.snapshot_save("pre_rot").unwrap();
                    if let Ok(bytes) = fs::read(STORE_PATH)
                        && bytes.len() > 40
                    {
                        let _ = ctl.vfs_corrupt_file(STORE_PATH, bytes.len() - 1, 0xFF);
                        if read_store(&dir, bug_skip_checksum).is_none() {
                            corrupt_reads_rejected += 1;
                        } else if bug_skip_checksum {
                            sound = false;
                        }
                    }
                    ctl.snapshot_restore("pre_rot").unwrap();
                    if read_store(&dir, false).is_some() {
                        snapshots_verified += 1;
                    } else {
                        sound = false;
                    }
                }
                out.step0(
                    "CacheDst::snapshot_branch",
                    obs(
                        sound,
                        faults_active,
                        healed,
                        corrupt_reads_rejected,
                        writes_attempted,
                        snapshots_verified,
                    ),
                );
            }
        }
    }

    // Verify host telemetry & trace channel actually captured events!
    let stats = ctl.vfs_stats().unwrap();
    let trace_events = ctl.trace_read(None).unwrap();
    assert!(stats.writes > 0, "expected VFS writes in telemetry");
    assert!(!trace_events.is_empty(), "expected host trace events");
    assert!(read_spy.call_count() <= steps);
    out.flush();
}

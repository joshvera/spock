//! Extension 3: Post-Boot WASM Memory & VFS Snapshots (`spock_dst::checkpoint`).
//!
//! When a `.wasm` guest exports `spock_run(seed: u64, steps: u64)` (optionally invoking
//! `spock_dst::checkpoint()` during `_start()`), the host boots the module ONCE, captures
//! a snapshot of:
//!   - Full WASM linear memory (`Vec<u8>`)
//!   - All exported mutable WASM globals
//!   - Post-boot `VirtualFs` state
//!   - Post-boot virtual clock (`virtual_ns`)
//!
//! Each seed `0..N` then restores the snapshot via a single `memcpy` (~0.05–0.5 ms),
//! resets the seeded PRNG + `VirtualNet` + `stdout`, and invokes `spock_run(seed, steps)`
//! directly — skipping heavy one-time init (crypto keygen, DB schema, interpreter boot)!

use std::collections::BTreeMap;

use anyhow::{Context as _, Result};
use serde_json::Value;
use wasmtime::{Engine, Instance, InstancePre, Linker, Module, Store, TypedFunc, Val};

use crate::{
    DEFAULT_FUEL_LIMIT, RunOutput, SandboxState, WasiExit, net::VirtualNet, vfs::VirtualFs,
};

#[derive(Clone)]
pub struct BootSnapshot {
    pub memory: Vec<u8>,
    pub exported_globals: Vec<(String, Val)>,
    pub vfs: VirtualFs,
    pub virtual_ns: u64,
    pub boot_fuel: u64,
}

/// Warm snapshot-backed runner holding a post-boot `Store` + `Instance` + `BootSnapshot`.
///
/// If a seed grows linear memory past the post-boot snapshot size, the next seed
/// re-instantiates a clean `Store` + `Instance` from `instance_pre` so `memory.size`
/// never leaks across seeds.
pub struct SnapshotRunner {
    engine: Engine,
    instance_pre: InstancePre<SandboxState>,
    extra_args: Vec<String>,
    base_vfs: VirtualFs,
    store: Store<SandboxState>,
    instance: Instance,
    run_fn: TypedFunc<(u64, u64), ()>,
    snapshot: BootSnapshot,
}

struct BootedInstance {
    store: Store<SandboxState>,
    instance: Instance,
    run_fn: TypedFunc<(u64, u64), ()>,
}

fn instantiate_and_boot(
    engine: &Engine,
    instance_pre: &InstancePre<SandboxState>,
    extra_args: &[String],
    base_vfs: &VirtualFs,
) -> Result<BootedInstance> {
    let init_faults = BTreeMap::new();
    let state = SandboxState::new(0, 0, &init_faults, extra_args, base_vfs.clone());
    let mut store = Store::new(engine, state);
    store.set_fuel(DEFAULT_FUEL_LIMIT)?;

    let instance = instance_pre.instantiate(&mut store)?;
    let run_fn = instance
        .get_typed_func::<(u64, u64), ()>(&mut store, "spock_run")
        .context("`spock_run` export must have signature `(seed: u64, steps: u64) -> ()`")?;

    // Run optional `_start` or `_initialize` to perform deterministic one-time boot.
    if let Ok(init_fn) = instance.get_typed_func::<(), ()>(&mut store, "_initialize") {
        match init_fn.call(&mut store, ()) {
            Ok(()) => {}
            Err(err) if err.downcast_ref::<WasiExit>().is_some_and(|e| e.0 == 0) => {}
            Err(err) => return Err(err),
        }
    } else if let Ok(start_fn) = instance.get_typed_func::<(), ()>(&mut store, "_start") {
        match start_fn.call(&mut store, ()) {
            Ok(()) => {}
            Err(err) if err.downcast_ref::<WasiExit>().is_some_and(|e| e.0 == 0) => {}
            Err(err) => return Err(err),
        }
    }

    Ok(BootedInstance { store, instance, run_fn })
}

impl SnapshotRunner {
    /// Attempt to create a `SnapshotRunner` if `module` exports `spock_run(i64, i64)`.
    /// Returns `Ok(None)` if the module is a standard `_start`-only WASI binary.
    pub fn try_new(
        engine: &Engine,
        linker: &Linker<SandboxState>,
        module: &Module,
        extra_args: &[String],
        base_vfs: &VirtualFs,
    ) -> Result<Option<Self>> {
        // Quick check: does module export `spock_run`?
        let has_spock_run = module.exports().any(|e| e.name() == "spock_run");
        if !has_spock_run {
            return Ok(None);
        }

        let instance_pre = linker.instantiate_pre(module)?;
        let BootedInstance { mut store, instance, run_fn } =
            instantiate_and_boot(engine, &instance_pre, extra_args, base_vfs)?;

        let boot_fuel = DEFAULT_FUEL_LIMIT.saturating_sub(store.get_fuel().unwrap_or(0));

        // Capture linear memory + exported mutable globals + durable VFS state.
        let mem = instance
            .get_memory(&mut store, "memory")
            .context("snapshot module missing exported `memory`")?;
        let memory = mem.data(&store).to_vec();

        let mut exported_globals = Vec::new();
        for exp in module.exports() {
            if let Some(g) = instance.get_global(&mut store, exp.name())
                && g.ty(&store).mutability().is_var()
            {
                let val = g.get(&mut store);
                exported_globals.push((exp.name().to_owned(), val));
            }
        }

        store.data_mut().vfs.sync_all();
        let vfs = store.data().vfs.clone();
        let virtual_ns = store.data().virtual_ns;

        let snapshot = BootSnapshot { memory, exported_globals, vfs, virtual_ns, boot_fuel };
        Ok(Some(Self {
            engine: engine.clone(),
            instance_pre,
            extra_args: extra_args.to_vec(),
            base_vfs: base_vfs.clone(),
            store,
            instance,
            run_fn,
            snapshot,
        }))
    }

    pub fn boot_fuel(&self) -> u64 {
        self.snapshot.boot_fuel
    }

    pub fn snapshot_bytes(&self) -> usize {
        self.snapshot.memory.len()
    }

    /// Restore the post-boot snapshot in ~0.05–0.5ms and run `spock_run(seed, steps)`.
    pub fn run_seed(
        &mut self,
        seed: u64,
        steps: u64,
        faults: &BTreeMap<String, Value>,
        extra_args: &[String],
    ) -> Result<RunOutput> {
        // 1. If a previous seed grew linear memory past the snapshot size, re-instantiate
        //    so `memory.size` returns to the exact post-boot page count (no cross-seed leak).
        let snap_len = self.snapshot.memory.len();
        let current_len = self
            .instance
            .get_memory(&mut self.store, "memory")
            .context("snapshot module missing exported `memory`")?
            .data(&self.store)
            .len();
        if current_len != snap_len {
            let BootedInstance { store, instance, run_fn } = instantiate_and_boot(
                &self.engine,
                &self.instance_pre,
                &self.extra_args,
                &self.base_vfs,
            )?;
            self.store = store;
            self.instance = instance;
            self.run_fn = run_fn;
        }

        // 2. Restore linear memory via a single memcpy.
        let mem = self
            .instance
            .get_memory(&mut self.store, "memory")
            .context("snapshot module missing exported `memory`")?;
        {
            let cur_len = mem.data(&self.store).len();
            if cur_len < snap_len {
                let delta_pages = (snap_len - cur_len).div_ceil(65_536) as u64;
                mem.grow(&mut self.store, delta_pages)
                    .context("failed growing fresh instance memory to snapshot size")?;
            }
            let data = mem.data_mut(&mut self.store);
            data[..snap_len].copy_from_slice(&self.snapshot.memory);
        }

        // 3. Restore exported mutable globals.
        for (name, val) in &self.snapshot.exported_globals {
            if let Some(g) = self.instance.get_global(&mut self.store, name) {
                let _ = g.set(&mut self.store, *val);
            }
        }

        // 4. Reset host sandbox state for this seed (keeping post-boot VFS + clock!).
        let st = self.store.data_mut();
        st.reset_for_seed(
            seed,
            steps,
            faults,
            extra_args,
            self.snapshot.vfs.clone(),
            self.snapshot.virtual_ns,
            VirtualNet::from_faults(faults),
        );
        self.store.set_fuel(DEFAULT_FUEL_LIMIT)?;

        // 4. Execute `spock_run(seed, steps)`.
        let exit_code = match self.run_fn.call(&mut self.store, (seed, steps)) {
            Ok(()) => 0,
            Err(err) => {
                if let Some(exit) = err.downcast_ref::<WasiExit>() {
                    exit.0
                } else {
                    return Err(err);
                }
            }
        };

        let fuel_used = DEFAULT_FUEL_LIMIT.saturating_sub(self.store.get_fuel().unwrap_or(0));
        let st = self.store.data();
        Ok(RunOutput {
            stdout: String::from_utf8_lossy(&st.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&st.stderr).into_owned(),
            exit_code,
            warped_ns: st.warped_ns,
            random_bytes: st.random_bytes,
            fuel_used,
            used_snapshot: true,
        })
    }
}

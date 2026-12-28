//! Deterministic distributed simulation testing with [`turmoil`] and Spock trace conformance.
//!
//! Runs a Turmoil simulation across one or many deterministic seeds (with random host scheduling
//! enabled by default), records each trial's [`Trace`], checks it against a `.spock` spec, and
//! aggregates [`CoverageSuite`] across seeds. When any seed diverges from the spec or violates an
//! invariant, the error prints the exact failing seed and how to replay it with
//! `SPOCK_TURMOIL_SEED=<seed>`.
//!
//! ```no_run
//! use spock_trace::{Coverage, Spec};
//!
//! const LEDGER: Spec<'static> = Spec::new("examples/stock_ledger.spock", Some("conserved"));
//!
//! let report = LEDGER
//!     .turmoil()
//!     .seeds(0..20)
//!     .configure(|b| {
//!         b.fail_rate(0.05);
//!     })
//!     .coverage(Coverage::new().require_all_actions().require_all_fields())
//!     .assert_conforms(|sim, trace| {
//!         // register turmoil hosts & clients that record into `trace`
//!         let _ = (sim, trace);
//!         Ok(())
//!     });
//! assert_eq!(report.seeds_run.len(), 20);
//! ```

use std::fmt;

use crate::{Coverage, CoverageError, CoverageSuite, Rejected, Spec, Trace};

/// Environment variable that pins [`Simulation::run`] to a single seed for deterministic replay.
pub const SEED_ENV: &str = "SPOCK_TURMOIL_SEED";

type BuilderHook<'a> = Box<dyn Fn(&mut ::turmoil::Builder) + 'a>;

/// Deterministic multi-seed Turmoil runner wired to a Spock [`Spec`].
pub struct Simulation<'a> {
    spec: Spec<'a>,
    seeds: Vec<u64>,
    random_order: bool,
    configure: Option<BuilderHook<'a>>,
    coverage: Option<Coverage>,
}

/// Summary returned when every simulated seed passes both Turmoil execution and Spock trace
/// conformance (plus any configured [`Coverage`] gate).
#[derive(Debug, Clone)]
pub struct SimulationReport {
    /// Deterministic seeds that were executed and verified, in order.
    pub seeds_run: Vec<u64>,
    /// Aggregated action, field, and stutter coverage across every seed.
    pub coverage: CoverageSuite,
}

impl SimulationReport {
    /// Checks an additional [`Coverage`] requirement against the aggregated cross-seed coverage.
    pub fn check_coverage(&self, req: &Coverage) -> Result<(), CoverageError> {
        self.coverage.check_coverage(req)
    }

    /// Asserts that aggregated cross-seed coverage satisfies `req`.
    #[track_caller]
    pub fn assert_coverage(&self, req: &Coverage) {
        self.coverage.assert_coverage(req);
    }
}

/// Why a deterministic Turmoil simulation failed.
pub enum SimulationFailure {
    /// The Turmoil host/client simulation returned an error or timed out.
    Runtime(Box<dyn std::error::Error>),
    /// The recorded trace diverged from the `.spock` specification or violated an invariant.
    Conformance(Rejected),
    /// Every individual seed conformed, but aggregate coverage missed a configured gate.
    Coverage(CoverageError),
}

/// Error returned by [`Simulation::run`], carrying the exact failing seed (when applicable) so
/// the failure can be replayed deterministically via `SPOCK_TURMOIL_SEED=<seed>`.
pub struct SimulationError {
    /// Seed that failed, or `None` when an aggregate cross-seed [`Coverage`] gate failed.
    pub seed: Option<u64>,
    pub kind: SimulationFailure,
}

impl SimulationError {
    /// Convenience accessor for the Spock trace rejection when `kind` is `Conformance`.
    pub fn rejected(&self) -> Option<&Rejected> {
        match &self.kind {
            SimulationFailure::Conformance(r) => Some(r),
            _ => None,
        }
    }
}

impl fmt::Display for SimulationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.seed, &self.kind) {
            (Some(seed), SimulationFailure::Runtime(err)) => {
                writeln!(
                    f,
                    "turmoil simulation failed on seed {seed} (replay with {SEED_ENV}={seed}):"
                )?;
                write!(f, "{err}")
            }
            (Some(seed), SimulationFailure::Conformance(rej)) => {
                writeln!(
                    f,
                    "spock trace conformance failed on turmoil seed {seed} (replay with {SEED_ENV}={seed}):"
                )?;
                write!(f, "{rej}")
            }
            (None, SimulationFailure::Coverage(err))
            | (Some(_), SimulationFailure::Coverage(err)) => {
                writeln!(f, "spock trace coverage failed across turmoil seeds:")?;
                write!(f, "{err}")
            }
            (None, SimulationFailure::Runtime(err)) => {
                write!(f, "turmoil simulation failed: {err}")
            }
            (None, SimulationFailure::Conformance(rej)) => write!(f, "{rej}"),
        }
    }
}

impl fmt::Debug for SimulationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\n{self}")
    }
}

impl std::error::Error for SimulationError {}

impl<'a> Simulation<'a> {
    /// Create a new simulation bound to `spec`, defaulting to seed `0` with random host order.
    pub fn new(spec: Spec<'a>) -> Self {
        Self { spec, seeds: vec![0], random_order: true, configure: None, coverage: None }
    }

    /// Run a single deterministic seed (overridden if `SPOCK_TURMOIL_SEED` is set in env).
    pub fn seed(mut self, seed: u64) -> Self {
        self.seeds = vec![seed];
        self
    }

    /// Run a deterministic sequence of seeds (overridden if `SPOCK_TURMOIL_SEED` is set in env).
    pub fn seeds(mut self, seeds: impl IntoIterator<Item = u64>) -> Self {
        self.seeds = seeds.into_iter().collect();
        self
    }

    /// Control whether `turmoil::Builder::enable_random_order()` is enabled (default: `true`).
    pub fn random_order(mut self, enabled: bool) -> Self {
        self.random_order = enabled;
        self
    }

    /// Customize the underlying [`turmoil::Builder`] for every seed (latency, `fail_rate`,
    /// `repair_rate`, `simulation_duration`, `enable_tokio_io`, etc.).
    pub fn configure(mut self, f: impl Fn(&mut ::turmoil::Builder) + 'a) -> Self {
        self.configure = Some(Box::new(f));
        self
    }

    /// Require aggregated cross-seed trace coverage to satisfy `req`.
    pub fn coverage(mut self, req: Coverage) -> Self {
        self.coverage = Some(req);
        self
    }

    /// Execute the simulation for each seed, checking every recorded [`Trace`] against `spec`.
    pub fn run<F>(self, mut setup: F) -> Result<SimulationReport, SimulationError>
    where
        F: FnMut(&mut ::turmoil::Sim<'_>, Trace) -> ::turmoil::Result,
    {
        let seeds = resolve_seeds(self.seeds)?;
        let mut suite = CoverageSuite::new();
        let mut seeds_run = Vec::with_capacity(seeds.len());

        for seed in seeds {
            let mut builder = ::turmoil::Builder::new();
            builder.rng_seed(seed);
            if self.random_order {
                builder.enable_random_order();
            }
            if let Some(ref configure) = self.configure {
                configure(&mut builder);
            }
            let mut sim = builder.build();
            let trace = Trace::for_test(&format!("turmoil-seed-{seed}")).map_err(|err| {
                SimulationError {
                    seed: Some(seed),
                    kind: SimulationFailure::Runtime(Box::new(err)),
                }
            })?;

            setup(&mut sim, trace.clone()).map_err(|err| SimulationError {
                seed: Some(seed),
                kind: SimulationFailure::Runtime(err),
            })?;

            sim.run().map_err(|err| SimulationError {
                seed: Some(seed),
                kind: SimulationFailure::Runtime(err),
            })?;

            let matched = self.spec.check(&trace).map_err(|rej| SimulationError {
                seed: Some(seed),
                kind: SimulationFailure::Conformance(rej),
            })?;
            suite.record(&matched);
            seeds_run.push(seed);
        }

        if let Some(ref req) = self.coverage {
            suite.check_coverage(req).map_err(|err| SimulationError {
                seed: None,
                kind: SimulationFailure::Coverage(err),
            })?;
        }

        Ok(SimulationReport { seeds_run, coverage: suite })
    }

    /// Like [`Simulation::run`], panicking at the caller with the failing seed and Spock report.
    #[track_caller]
    pub fn assert_conforms<F>(self, setup: F) -> SimulationReport
    where
        F: FnMut(&mut ::turmoil::Sim<'_>, Trace) -> ::turmoil::Result,
    {
        match self.run(setup) {
            Ok(report) => report,
            Err(err) => panic!("{err}"),
        }
    }
}

fn resolve_seeds(configured: Vec<u64>) -> Result<Vec<u64>, SimulationError> {
    if let Some(raw) = std::env::var_os(SEED_ENV)
        && !raw.is_empty()
    {
        let text = raw.to_string_lossy();
        let parsed = text.trim().parse::<u64>().map_err(|err| SimulationError {
            seed: None,
            kind: SimulationFailure::Runtime(format!("invalid {SEED_ENV}={text:?}: {err}").into()),
        })?;
        return Ok(vec![parsed]);
    }
    if configured.is_empty() {
        return Err(SimulationError {
            seed: None,
            kind: SimulationFailure::Runtime(
                "turmoil simulation requires at least one seed".into(),
            ),
        });
    }
    Ok(configured)
}

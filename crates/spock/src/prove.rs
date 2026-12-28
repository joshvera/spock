//! `spock prove`: the shared suite, answered by induction proofs (RFD0009, RFD0021).

use std::{process::ExitCode, time::Duration};

use spock_smt::Solver;

use crate::suite::{
    self, CommandKind, SuiteArgs,
    run::{Engine, ProofSettings},
};

/// Which SMT solver to run.
#[derive(Clone, Copy, Default, clap::ValueEnum)]
pub enum SolverArg {
    #[default]
    Native,
    Z3,
    Cvc5,
}

impl SolverArg {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            SolverArg::Z3 => "z3",
            SolverArg::Cvc5 => "cvc5",
            SolverArg::Native => "native",
        }
    }
}

impl From<SolverArg> for Solver {
    fn from(arg: SolverArg) -> Self {
        match arg {
            SolverArg::Z3 => Solver::Z3,
            SolverArg::Cvc5 => Solver::Cvc5,
            SolverArg::Native => Solver::Native,
        }
    }
}

#[derive(clap::Args)]
pub struct ProveArgs {
    #[command(flatten)]
    suite: SuiteArgs,
    #[command(flatten)]
    cloud: crate::cloud_cmd::CloudTargetArgs,
    /// SMT solver to use (`native`, `z3`, or `cvc5`).
    #[arg(long, value_enum, default_value_t = SolverArg::Native)]
    solver: SolverArg,
    /// Per-obligation solver timeout in seconds.
    #[arg(long, value_name = "SECS", default_value_t = 10)]
    timeout: u64,
    /// Skip checking satisfiability of the assumptions and existence of an initial state.
    #[arg(long)]
    no_vacuity: bool,
    /// Print the SMT-LIB2 transcript for failed or unknown obligations.
    #[arg(long, hide = true)]
    dump_smt: bool,
    /// Bounded reachability depth for triaging CTIs (0 disables triage).
    #[arg(long, value_name = "N", default_value_t = 6)]
    triage_depth: usize,
}

pub fn run(args: ProveArgs) -> ExitCode {
    match crate::cloud_cmd::resolve_target(args.cloud) {
        Ok(crate::cloud_cmd::Target::Cloud(cfg)) => {
            return crate::cloud_cmd::execute_prove(
                &cfg,
                &args.suite,
                args.solver.as_str(),
                args.timeout,
                args.no_vacuity,
                args.dump_smt,
                args.triage_depth,
            );
        }
        Ok(crate::cloud_cmd::Target::Local) => {}
        Err(error) => {
            if args.suite.json {
                eprintln!("{}", crate::json_stderr_error(&error));
            } else {
                eprintln!("error: {error}");
            }
            return ExitCode::from(crate::SPEC_ERROR);
        }
    }
    let settings = ProofSettings {
        solver: args.solver.into(),
        timeout: Duration::from_secs(args.timeout),
        check_vacuity: !args.no_vacuity,
        dump_smt: args.dump_smt,
        triage_depth: args.triage_depth,
    };
    suite::execute(args.suite, Engine::Proof(settings), CommandKind::Prove)
}

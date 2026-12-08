//! `spock test` and bare `spock`: the shared suite, with its version-1 aggregate JSON contract.

use std::process::ExitCode;

use crate::suite::{
    self, CommandKind, SuiteArgs,
    run::{Engine, ProofSettings},
};

#[derive(clap::Args)]
pub(crate) struct TestArgs {
    #[command(flatten)]
    suite: SuiteArgs,
    /// Stop any model with an error once N distinct states are found.
    #[arg(long, value_name = "N")]
    max_distinct: Option<u64>,
}

pub(crate) fn run(args: TestArgs) -> ExitCode {
    let engine = Engine::Explicit {
        gpu: false,
        max_distinct: args.max_distinct,
        proof: ProofSettings::default(),
    };
    suite::execute(args.suite, engine, CommandKind::Test)
}

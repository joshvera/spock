use std::{env, fs, time::Duration};

use spock_smt::{Solver, run_smt2_check_sat};

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: smt2_eval <native|z3|cvc5> <file.smt2> [timeout_ms]");
        std::process::exit(2);
    }
    let solver = match args[1].as_str() {
        "native" => Solver::Native,
        "z3" => Solver::Z3,
        "cvc5" => Solver::Cvc5,
        other => {
            eprintln!("unknown solver: {other}");
            std::process::exit(2);
        }
    };
    let timeout = Duration::from_millis(args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2000));
    let script = fs::read_to_string(&args[2]).unwrap_or_else(|e| {
        eprintln!("read error: {e}");
        std::process::exit(2);
    });
    match run_smt2_check_sat(solver, &script, timeout) {
        Ok(verdicts) => {
            for v in verdicts {
                println!("{v}");
            }
        }
        Err(e) => {
            eprintln!("ERR: {e}");
            std::process::exit(1);
        }
    }
}

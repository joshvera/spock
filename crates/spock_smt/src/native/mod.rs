//! Pure-Rust proof-producing CDCL(T) SMT solver (`spock_smt::native`).
//!
//! Designed to replace external `z3` / `cvc5` subprocesses with an in-process, self-certifying
//! SMT engine tailored to Spock's verification conditions (EUF, LIA/LRA, Arrays, ADTs, BV,
//! and quantifiers).

#![allow(dead_code)]

pub mod ast;
pub mod parser;
pub mod rational;

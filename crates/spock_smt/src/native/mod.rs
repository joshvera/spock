//! Pure-Rust proof-producing CDCL(T) SMT solver (`spock_smt::native`).
//!
//! Designed to replace external `z3` / `cvc5` subprocesses with an in-process, self-certifying,
//! wasm32-compatible SMT engine tailored to Spock's verification conditions (EUF, LIA/LRA,
//! Arrays, ADTs, quantifiers, and specialized theories).

#![allow(dead_code)]

pub mod ast;
pub mod euf;
pub mod lia;
pub mod parser;
pub mod proof;
pub mod rational;
pub mod sat;

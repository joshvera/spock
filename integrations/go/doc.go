// Package warehouse checks one observed run of a Go stock ledger by shelling
// out to the spock trace CLI. It is not a checker, a trace parser, or a proof.
// A match is one finite run: it does not show that every run conforms, and it
// does not prove liveness.
package warehouse

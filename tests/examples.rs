//! Model-checks every example that is expected to verify cleanly, so a runtime change
//! cannot silently break them. `raft` is left out: it reports a counterexample today.

use std::path::Path;

fn verify(example: &str) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(example);
    let program = party::compiler::compile(&dir).unwrap_or_else(|errors| {
        let errors: Vec<String> = errors.iter().map(ToString::to_string).collect();
        panic!("{example} does not compile:\n{}", errors.join("\n"))
    });
    if let Err(violation) = party::checker::check(&program) {
        panic!("{example} reported a violation: {violation}");
    }
}

#[test]
fn alternating_bit() {
    verify("alternating-bit");
}

#[test]
fn byzantine_generals() {
    verify("byzantine-generals");
}

#[test]
fn chandy_lamport() {
    verify("chandy-lamport");
}

#[test]
fn elevator() {
    verify("elevator");
}

#[test]
fn paxos() {
    verify("paxos");
}

#[test]
fn ricart_agrawala() {
    verify("ricart-agrawala");
}

#[test]
fn ring_leader_election() {
    verify("ring-leader-election");
}

#[test]
fn two_phase_commit() {
    verify("two-phase-commit");
}

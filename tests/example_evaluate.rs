//! What `examples/evaluate.rs` prints, and therefore what the README's recording
//! claims, pinned against the real engine.
//!
//! `cargo clippy --all-targets` keeps the example compiling, but nothing ran it:
//! a change in a rule's verdict would leave the example building happily while
//! the GIF in the README showed something the engine no longer does. These are
//! the three statements the recording drives (assets/engine-demo.tape), asserted
//! through the same public API the example calls.

use vericto_engine::{Decision, Dialect, EnforcementPolicy, evaluate, standard_rules};

fn verdict(sql: &str) -> vericto_engine::EvaluationOutcome {
    evaluate(
        sql,
        Dialect::Postgres,
        &standard_rules(),
        &EnforcementPolicy::default(),
    )
}

#[test]
fn the_recording_first_statement_is_blocked_with_a_fix() {
    let out = verdict("DELETE FROM users");
    assert_eq!(out.decision, Decision::Block);
    assert_eq!(out.rule_code.as_deref(), Some("VERICTO-001"));
    assert_eq!(
        out.ast_node_path.as_deref(),
        Some("DeleteStmt > WhereClause = NULL")
    );
    // The recording shows a suggested rewrite; an empty one would make the frame
    // misleading even though the decision stayed the same.
    assert!(
        out.suggested_safe_query
            .as_deref()
            .is_some_and(|s| s.contains("WHERE")),
        "expected a WHERE in the suggestion, got {:?}",
        out.suggested_safe_query
    );
}

#[test]
fn the_recording_second_statement_is_allowed() {
    let out = verdict("UPDATE users SET email = $1 WHERE id = 42");
    assert_eq!(out.decision, Decision::Allow);
    // Allow with a rule attached would print a rule line the recording does not show.
    assert_eq!(out.rule_code, None);
}

#[test]
fn the_recording_third_statement_reports_every_violation() {
    let out = verdict("DROP TABLE a; UPDATE accounts SET balance = 0");
    assert_eq!(out.decision, Decision::Block);
    assert_eq!(out.rule_code.as_deref(), Some("VERICTO-010"));
    // The frame reads "2 more violations"; the example derives that from the list
    // length, so the count is what has to hold.
    assert_eq!(
        out.violations.len(),
        3,
        "codes: {:?}",
        out.violations
            .iter()
            .map(|v| v.rule_code.as_str())
            .collect::<Vec<_>>()
    );
    let codes: Vec<&str> = out
        .violations
        .iter()
        .map(|v| v.rule_code.as_str())
        .collect();
    for expected in ["VERICTO-010", "VERICTO-030", "VERICTO-042"] {
        assert!(
            codes.contains(&expected),
            "{expected} missing from {codes:?}"
        );
    }
}

#[test]
fn the_ruleset_version_the_recording_shows_is_the_crate_version() {
    // The recording prints "standard@5.1.0" next to every decision, so a release
    // that forgets to re-record is visible here rather than only to a reader.
    assert_eq!(
        vericto_engine::STANDARD_RULESET_VERSION,
        format!("standard@{}", env!("CARGO_PKG_VERSION"))
    );
    let tape = include_str!("../assets/engine-demo.tape");
    assert!(
        tape.contains("target/release/examples"),
        "the tape must drive the built example, not cargo run"
    );
}

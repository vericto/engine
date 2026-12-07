//! Evaluate SQL from the command line, against the standard ruleset.
//!
//! The crate is a library, so trying it used to mean writing a program first.
//! This is that program:
//!
//! ```text
//! echo "DELETE FROM users" | cargo run --quiet --example evaluate
//! cargo run --quiet --example evaluate -- --dialect mysql "UPDATE accounts SET balance = 0"
//! ```
//!
//! SQL comes from the arguments, or from stdin when there are none. Exit code is
//! 0 for Allow, 1 for Flag or Monitor and 2 for Block, so a shell can gate on it.
//! It evaluates with `standard_rules()` and `EnforcementPolicy::default()` —
//! the same defaults a host gets before its first rule sync — and prints the
//! ruleset version with the verdict, because a built-in rule's predicate lives
//! in the engine and what it detects changes with the engine version.

use std::io::Read;
use std::process::ExitCode;

use vericto_engine::{
    Decision, Dialect, EnforcementPolicy, STANDARD_RULESET_VERSION, evaluate, standard_rules,
};

const DIALECTS: &str = "postgres, mysql, oracle, mssql, snowflake or sqlite";

fn main() -> ExitCode {
    let mut dialect = Dialect::Postgres;
    let mut sql_parts: Vec<String> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dialect" | "-d" => {
                let Some(name) = args.next() else {
                    eprintln!("--dialect needs a value: {DIALECTS}");
                    return ExitCode::from(2);
                };
                // The crate already owns the name-to-dialect mapping, aliases
                // included, so this does not keep a second copy of it.
                match Dialect::parse_dialect(&name) {
                    Ok(d) => dialect = d,
                    Err(_) => {
                        eprintln!("unknown dialect {name}: {DIALECTS}");
                        return ExitCode::from(2);
                    }
                }
            }
            "--help" | "-h" => {
                println!("usage: evaluate [--dialect DIALECT] [SQL...]        DIALECT: {DIALECTS}");
                println!("       SQL is read from stdin when no SQL argument is given.");
                return ExitCode::SUCCESS;
            }
            other => sql_parts.push(other.to_string()),
        }
    }

    let sql = if sql_parts.is_empty() {
        let mut buf = String::new();
        if let Err(e) = std::io::stdin().read_to_string(&mut buf) {
            eprintln!("could not read stdin: {e}");
            return ExitCode::from(2);
        }
        buf
    } else {
        sql_parts.join(" ")
    };
    let sql = sql.trim();
    if sql.is_empty() {
        eprintln!("no SQL given (pass it as an argument or on stdin)");
        return ExitCode::from(2);
    }

    let outcome = evaluate(
        sql,
        dialect,
        &standard_rules(),
        &EnforcementPolicy::default(),
    );

    println!("{sql}");
    println!();
    println!(
        "  decision   {:?}  ({STANDARD_RULESET_VERSION})",
        outcome.decision
    );
    if let Some(code) = &outcome.rule_code {
        let severity = outcome
            .severity
            .map(|s| format!("{s:?}"))
            .unwrap_or_else(|| "-".into());
        println!("  rule       {code}  ({severity})");
    }
    if let Some(path) = &outcome.ast_node_path {
        println!("  ast        {path}");
    }
    if let Some(rows) = outcome.estimated_rows_affected {
        println!("  rows       {rows}");
    }
    if let Some(fix) = &outcome.suggested_safe_query {
        println!("  suggested  {fix}");
    }
    // One query can break several rules at once; the flat fields above report the
    // violation that holds the decision, so list the rest when there are any.
    if outcome.violations.len() > 1 {
        println!(
            "  also       {} more violations:",
            outcome.violations.len() - 1
        );
        for v in outcome.violations.iter().skip(1) {
            println!("             {}  ({:?})", v.rule_code, v.severity);
        }
    }

    match outcome.decision {
        Decision::Allow => ExitCode::SUCCESS,
        Decision::Block => ExitCode::from(2),
        _ => ExitCode::from(1),
    }
}

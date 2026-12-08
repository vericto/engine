# vericto-engine

> Stops an AI agent from running the query that empties your table — before the
> database sees it. The open-source core of [Vericto](https://vericto.com).

[![CI](https://github.com/vericto/engine/actions/workflows/ci.yml/badge.svg)](https://github.com/vericto/engine/actions/workflows/ci.yml)
[![License: AGPL-3.0-only](https://img.shields.io/badge/license-AGPL--3.0--only-blue.svg)](LICENSING.md)
[![Rust 1.88+](https://img.shields.io/badge/rust-1.88%2B-orange.svg)](https://www.rust-lang.org)

![vericto-engine evaluating three statements: a DELETE with no WHERE is blocked by VERICTO-001 with a suggested fix, a filtered UPDATE is allowed, and a script that drops a table and rewrites every balance is blocked on VERICTO-010 with two more violations listed](assets/engine-demo.gif)

Hand an agent a database connection and it will eventually write
`DELETE FROM users` with no `WHERE`, or `UPDATE accounts SET balance = 0`.
`vericto-engine` reads the statement's meaning and answers **Block**, **Flag** or
**Allow** before it runs.

- **It reads the query, not the string.** Each statement is parsed into its full
  Abstract Syntax Tree with [pg_query](https://github.com/pganalyze/pg_query.rs)
  (PostgreSQL's own internal parser) and
  [sqlparser-rs](https://github.com/sqlparser-rs/sqlparser-rs), so
  `WHERE 1=1`, a tautology hidden in a subquery and a `LIMIT` on the wrong side
  of a `UNION` are all seen for what they are.
- **The same query always gets the same answer.** No ML, no thresholds, no
  sampling — which is what makes a verdict reviewable, and testable in CI.
- **It says why, and what to run instead.** The verdict carries the rule, the AST
  path that triggered it and a suggested safe rewrite.
- **42 built-in rules**, six dialects (Postgres, MySQL, Oracle, SQL Server,
  Snowflake, SQLite), custom rules in YAML and business policies in CEL.
- **No network, no state.** A library call: SQL in, verdict out, microseconds.

Try it on your own SQL without writing any Rust:

```bash
cargo run --quiet --example evaluate -- "DELETE FROM users"
```

This crate is consumed by:
- **[vericto-proxy](https://github.com/vericto/proxy)** — TCP wire-protocol proxy deployed in customer infrastructure
- **vericto-eval** (private) — HTTP evaluation sidecar used by the Vericto SaaS API

### On false positives

Deterministic is not the same as free of false positives. Every false positive
found so far has been fixed with a regression test that pins it, for example
VERICTO-010 on `DROP VIEW` / `DROP FUNCTION`, VERICTO-040 on a filtered
`INSERT … SELECT` and VERICTO-050 on a `UNION … LIMIT` (see the
[CHANGELOG](CHANGELOG.md)). To trial a ruleset against real traffic before it
blocks, set `monitor_mode` on the `EnforcementPolicy`: a rule match that would
block is reported as a `Flag` instead (a parse error still follows the host's
`parse_error` setting).

---

## Usage

Add to your `Cargo.toml`:

```toml
[dependencies]
vericto-engine = { git = "https://github.com/vericto/engine", tag = "v5.1.0" }
```

### Quick example

```rust
use vericto_engine::{
    evaluate, Decision, Dialect, EnforcementAction, EnforcementPolicy, Rule, RuleType, Severity,
};

let rules = vec![Rule {
    rule_id: "r1".into(),
    code: "VERICTO-001".into(),          // DELETE without WHERE
    severity: Severity::Critical,
    default_action: EnforcementAction::Block,
    rule_type: RuleType::Standard,
    ast_condition_yaml: None,
}];

// The host injects the workspace enforcement policy; `default()` maps
// Critical/High → Block, Medium → Flag, Low/Informational → Monitor.
let policy = EnforcementPolicy::default();
let outcome = evaluate("DELETE FROM users", Dialect::Postgres, &rules, &policy);
assert_eq!(outcome.decision, Decision::Block);
assert_eq!(outcome.rule_code.as_deref(), Some("VERICTO-001"));
assert_eq!(outcome.ast_node_path.as_deref(), Some("DeleteStmt > WhereClause = NULL"));
```

### Evaluate with a full ruleset

```rust
use vericto_engine::{evaluate, Dialect, EnforcementPolicy};
use vericto_engine::rules::engine::{Decision, Rule};

fn is_safe(sql: &str, rules: &[Rule], policy: &EnforcementPolicy) -> bool {
    evaluate(sql, Dialect::Postgres, rules, policy).decision == Decision::Allow
}
```

A query (or a script of several statements) may violate several rules at once.
Each violation's action is resolved through the policy on its own, and the
decision is the **strongest** of those actions (Block > Flag > Monitor), never
weaker than any single violation's. The outcome reports the violation that holds
it: among those with the same action, the highest severity, then the lowest
`code`. The order of the `rules` slice never affects the result, so you do not
need to sort it — the same query and ruleset always report the same violation.

Before 4.2.0 the winner was the highest severity, and its action became the
decision. Under a CI policy (`schema_migration_cap: Some(Flag)`) the script
`DROP TABLE a; UPDATE accounts SET balance = 0;` therefore reported the capped
DROP (VERICTO-010, Flag) and passed, although its WHERE-less UPDATE
(VERICTO-030) blocks. Since 4.2.0 it blocks with VERICTO-030.

### The standard ruleset and versions

A host with no ruleset of its own — before its first rule sync, after a failed
one, or checking files offline — evaluates with `standard_rules()`: every
built-in rule of the [catalogue](#standard-rules-vericto-) at its default
severity, ready to pass to `evaluate`. `STANDARD_RULES` is the same table as
`StandardRule` entries, with each rule's `code`, `severity`, `class` (as
`RuleClass::for_code`), the `default_action` the default policy maps that
severity to, and `engine_driven` for VERICTO-085, 086 and 087, which the policy
drives and the rules slice neither enables nor disables. A test keeps the table
equal to the catalogue below.

`ENGINE_VERSION` is this crate's version (`"5.1.0"`) and
`STANDARD_RULESET_VERSION` is `standard@<engine version>` (`"standard@5.1.0"`):
a built-in rule's predicate lives in the engine, so what the standard ruleset
detects changes with the engine version. Print them with a verdict to say what
it was evaluated with.

```rust
use vericto_engine::{
    evaluate, standard_rules, Dialect, EnforcementPolicy, STANDARD_RULESET_VERSION,
};

let outcome = evaluate(sql, Dialect::Postgres, &standard_rules(), &EnforcementPolicy::default());
println!("{:?} ({STANDARD_RULESET_VERSION})", outcome.decision);
```

### Every violation, not only the winner

The flat fields carry one violation because that is what the hosts need: a wire
proxy builds a single native protocol error, and an audit row has one
`rule_id_triggered`. `outcome.violations` carries the full set alongside it.

```rust
let outcome = evaluate(sql, Dialect::Postgres, &rules, &policy);

// The verdict — the winner's action, the strongest of the set.
if outcome.decision == Decision::Block { /* reject */ }

// Everything the query is guilty of, strongest action first.
for v in &outcome.violations {
    println!("{} {:?} → {:?}  {}", v.rule_code, v.severity, v.action, v.ast_node_path);
}
```

Guarantees, each pinned by a property test:

- `violations[0]` **is** the winner reported in the flat fields.
- Ordered by resolved action descending (Block, Flag, Monitor), then severity
  descending, then rule code ascending — never by the order you passed the rules
  in. VERICTO-085 and VERICTO-087 take their place in the same order.
- `decision` and `action` are the winner's, and the winner holds the strongest
  action of the list: no entry resolves to an action stronger than the decision,
  so a host that reads only the flat fields acts on the strictest violation.
- Contains exactly the rules that fire when each is evaluated on its own — nothing
  dropped, nothing invented.
- Empty exactly when no rule matched. A parse error also reports an empty set:
  nothing was evaluated, so there is no violation to report.

Each entry carries its **own** resolved `severity` and `action`, so a caller
rendering the set does not re-derive them and cannot disagree with the decision.
A per-class cap can make a lower-severity violation resolve to a *stronger*
action than a higher-severity one — `schema_migration_cap: Monitor` softens a
Critical `DROP TABLE` while a High `INSERT … SELECT` still blocks. The winner is
chosen by action first, so the High block is the winner and the decision, and the
capped DROP follows it in the list.

Before this field, a host that wanted the full set had to call `evaluate()` once
per rule, re-parsing the SQL every time: measured at roughly **20× the cost** on a
28-rule catalogue. Collecting them costs nothing measurable, because the evaluator
already ran every rule and simply discarded the rest.

---

## Supported dialects

| Dialect    | Parser backend                       | Parse errors (default) |
|------------|--------------------------------------|------------------------|
| PostgreSQL | `pg_query` 6.2 (libpg_query, PG 17)  | host's `parse_error` (fail-open: flag) |
| MySQL      | `sqlparser-rs` 0.63                  | host's `parse_error` (fail-open: flag) |
| SQL Server | `sqlparser-rs` 0.63                  | host's `parse_error` (fail-open: flag) |
| Oracle     | `sqlparser-rs` 0.63                  | host's `parse_error` (fail-open: flag) |
| Snowflake  | `sqlparser-rs` 0.63 (`SnowflakeDialect`) + keyword pre-classifier and allowlist | host's `parse_error` (fail-open: flag); see [Snowflake](docs/DIALECTS.md) |
| SQLite     | `sqlparser-rs` 0.63 (`SQLiteDialect`) + `PRAGMA` grammar, keyword pre-classifier and allowlist | host's `parse_error` (fail-open: flag); see [SQLite](docs/DIALECTS.md) |

**SQL Server `DELETE TOP (n)` / `UPDATE TOP (n)`.** sqlparser does not read
`TOP` after `DELETE` / `UPDATE`, so since 5.1.0 the SQL Server parser reads the
clause itself and parses the rest of the statement: `DELETE TOP (10) FROM t`
was a parse error, and `UPDATE TOP (10) t SET …` was read as an update of a
table function named `TOP`. A bound is not a filter, so
`DELETE TOP (10) FROM t` with no `WHERE` is VERICTO-001, exactly like
`DELETE FROM t LIMIT 10` on MySQL; `DELETE TOP (0)` is VERICTO-002, like
`LIMIT 0`. The parentheses are required (as in T-SQL): `DELETE TOP 10` stays
a parse error. T-SQL's optional `FROM` is read only after a `TOP` clause:
`DELETE t WHERE …` is still a parse error.

`Dialect::parse_dialect` accepts `postgres`/`postgresql`, `mysql`, `oracle`,
`mssql`/`sqlserver`/`tsql`, `snowflake` and `sqlite`/`sqlite3`.

Every parse-error outcome says why the text did not parse:
`EvaluationOutcome::parse_error_kind()` is `Some(ParseErrorKind::UnknownStatement)`
for a statement kind the parser does not know or the engine does not analyse (a
gap worth adding to a corpus), `Some(ParseErrorKind::Syntax)` for a known kind
whose text the parser rejects, `Some(ParseErrorKind::TooComplex)` for nesting past
the limits, and `None` for every outcome that is not a parse error
(`ParseErrorKind::as_str`: `unknown_statement`, `syntax`, `too_complex`).
PostgreSQL's parser reports every failure as a syntax error.

---

## Standard rules (VERICTO-*)

Standard rules are identified by code and evaluated by built-in Rust logic — no
YAML required. The complete catalogue is below, grouped by severity. Each rule
is a deterministic predicate over the parsed AST in
[`src/rules/evaluator.rs`](src/rules/evaluator.rs); severity drives the default
enforcement action via the policy (Critical/High → Block, Medium → Flag,
Low/Informational → Monitor).

> Dialect notes: PostgreSQL is parsed with `libpg_query`; MySQL/Oracle/MSSQL/
> Snowflake/SQLite with `sqlparser-rs`. Differences are called out per rule; how
> each rule applies on Snowflake is in [Snowflake](docs/DIALECTS.md), and on SQLite in
> [SQLite](docs/DIALECTS.md).

### Critical

| Code | Name | What it detects |
|---|---|---|
| VERICTO-001 | DELETE without WHERE | A `DELETE` with no `WHERE` — removes every row of the table. |
| VERICTO-003 | DELETE with always-true WHERE | A `DELETE` whose `WHERE` is trivially true (`1=1`, `id = id`, `NOT FALSE`, `WHERE 1`, `NULL IS NULL`, `1 IS NOT NULL`, `TRUE IS TRUE`, `1 IS DISTINCT FROM NULL`, `1 IN (1,NULL)`, `1 BETWEEN 0 AND 2`, `'x' LIKE '%'`) or keeps every row of its own table (`id IN (SELECT id FROM <same table>)`, `EXISTS (SELECT 1 FROM <same table>)`, `x IS NULL OR x IS NOT NULL`) — semantically WHERE-less. See [what counts as always-true](#what-counts-as-always-true). |
| VERICTO-010 | DROP TABLE / DATABASE | `DROP TABLE` or `DROP DATABASE` — irreversible loss of a relation/database. Excludes `INDEX` (VERICTO-013) and `SCHEMA` (VERICTO-012). |
| VERICTO-011 | TRUNCATE TABLE | `TRUNCATE` — empties a table, non-transactional/unfiltered by design. DataMutation since 5.1.0: a CI channel's `schema_migration_cap` no longer softens it. |
| VERICTO-012 | DROP SCHEMA / DATABASE | `DROP SCHEMA` or `DROP DATABASE` — drops a whole namespace and everything in it. `DROP DATABASE` since 5.1.0 (it also still matches VERICTO-010). DataMutation since 5.1.0: a CI channel's `schema_migration_cap` no longer softens it. |
| VERICTO-030 | UPDATE without WHERE (primary tables) | An `UPDATE` with no effective `WHERE` (none, an always-true one, or one that keeps every row of its own table). Same predicate as VERICTO-042; separate code so a workspace can scope/severity it independently. |
| VERICTO-042 | UPDATE without WHERE | An `UPDATE` with no `WHERE` (or an always-true one, or one that keeps every row of its own table) — rewrites every row. |
| VERICTO-080 | COPY … TO/FROM PROGRAM | `COPY … PROGRAM '…'` runs a shell command on the database host — remote code execution / data-exfiltration channel. (PostgreSQL.) |
| VERICTO-081 | DO anonymous code block | `DO $$ … $$` runs an arbitrary PL/pgSQL body that can hide any DML/DDL; opaque to the SQL parser. (PostgreSQL.) |
| VERICTO-086 | SQL text MySQL and the engine would read differently | MySQL text the engine cannot resolve to one statement with certainty, because of differences between MySQL's and the engine's reading of comments and string escapes. Every rule is evaluated on the statement MySQL executes (comments read by MySQL's rules, string literals under both string-escape modes, the strictest outcome kept); this blocks what that cannot settle. Not enabled through the rules slice, not a parse error: always blocks (flags under `monitor_mode`). (MySQL.) |
| VERICTO-090 | OR tautology in WHERE (SQL injection) | A `WHERE` with a trivially-true `OR` branch (`… OR 1=1`) — the canonical injection bypass. Covers SELECT/DELETE/UPDATE at any depth. |
| VERICTO-091 | Stage unload or file transfer | `COPY INTO @stage \| @~ \| 's3://…' \| 'azure://…' \| 'gcs://…'` (an unload), `GET @stage`, `PUT … @stage` — data or files leave through a stage or an external location. Security; never softened by a channel cap. (Snowflake.) |
| VERICTO-092 | External stage or integration | `CREATE`/`ALTER STAGE` with `URL =` or inline `CREDENTIALS`, `CREATE STORAGE \| EXTERNAL ACCESS \| API INTEGRATION`, `CREATE EXTERNAL FUNCTION`, an egress `CREATE NETWORK RULE` — a path out of the account. Security. (Snowflake.) |
| VERICTO-093 | Share to another account | `GRANT … TO SHARE`, `CREATE SHARE`, `ALTER SHARE … ADD \| SET ACCOUNTS`, `CREATE LISTING` — data leaves the account. `GRANT … TO SHARE` is also a GRANT (VERICTO-082). Security. (Snowflake.) |
| VERICTO-100 | SQLite extension loading or file functions | `load_extension()` (native code), `fts3_tokenizer()` (a tokenizer registered by raw pointer), and the sqlite3 shell's `readfile()`, `writefile()`, `edit()` (the file system), in any clause, a quoted function name too. Security. (SQLite.) |

### High

| Code | Name | What it detects |
|---|---|---|
| VERICTO-002 | DELETE with LIMIT 0 | A `DELETE … LIMIT 0` (SQL Server: `DELETE TOP (0)`) — deletes nothing, usually a misconfigured scope. (MySQL/SQLite/SQL Server; no `DELETE … LIMIT` syntax on PostgreSQL.) |
| VERICTO-013 | DROP INDEX without IF EXISTS | `DROP INDEX` lacking `IF EXISTS` — errors if the index is missing, breaking scripts. |
| VERICTO-015 | ALTER TABLE DROP COLUMN | Drops a column — irreversible data loss. |
| VERICTO-016 | ALTER TABLE RENAME | Renames a table or column — breaks any code referencing the old name. |
| VERICTO-017 | ALTER TABLE DROP CONSTRAINT | Drops a FK/PK/CHECK (or `DROP PRIMARY KEY`) — silently removes a data-integrity invariant. |
| VERICTO-018 | ALTER TABLE ALTER COLUMN TYPE | Changes a column type — table rewrite, potentially lossy/blocking cast. |
| VERICTO-019 | ALTER TABLE DISABLE TRIGGER / RLS | `DISABLE TRIGGER` or `DISABLE ROW LEVEL SECURITY` — disables a protection; `DROP TRIGGER` removes it for good. |
| VERICTO-031 | UPDATE in CTE without WHERE | A data-modifying CTE (`WITH x AS (UPDATE … )`) whose `UPDATE` has no WHERE. |
| VERICTO-033 | DELETE in subquery/CTE without WHERE | A nested `DELETE` with no WHERE inside a subquery or CTE. |
| VERICTO-040 | INSERT INTO … SELECT without filter | `INSERT … SELECT` whose source has no filter — copies every source row. |
| VERICTO-070 | SLEEP() / PG_SLEEP() | A sleep-family call (`sleep`, `pg_sleep`, `pg_sleep_for`, `pg_sleep_until`, Snowflake's `system$wait`) in an executed expression, including joins, grouping/order clauses, DML values, `SET` assignments, prepared statement bodies and `EXPLAIN ANALYZE` — DoS / time-based blind injection probing. Plain `EXPLAIN` does not execute its query and is excluded. SQLite has no sleep: there, a `randomblob(N)` / `zeroblob(N)` with a constant `N` of 10,000,000 bytes or more (`randomblob(500000000/2)`) is the equivalent probe. |
| VERICTO-082 | GRANT / REVOKE | A `GRANT` or `REVOKE` — privilege escalation or accidental lockout. |
| VERICTO-083 | MERGE | `MERGE INTO …` — can mass-mutate the target like an UPDATE/DELETE with no effective WHERE. |
| VERICTO-084 | CREATE TABLE AS SELECT | `CREATE TABLE … AS SELECT …`, PostgreSQL/SQL Server `SELECT … INTO`, or `CREATE MATERIALIZED VIEW … AS SELECT` — bulk data copy that can duplicate a whole table. |
| VERICTO-085 | Read of a sensitive column | A query projects (or copies elsewhere) a column the host tagged as sensitive. Driven by `EnforcementPolicy::sensitive_columns`, not by the rules slice; High for `block`/`mask`, Medium for `flag`. See [Sensitive columns](#sensitive-columns-vericto-085). |
| VERICTO-094 | Recovery reduced | `DATA_RETENTION_TIME_IN_DAYS = 0` (table, schema, database, account), `ALTER ACCOUNT`, `CREATE OR REPLACE TABLE \| SCHEMA \| DATABASE` (drops an existing object of that name), `INSERT OVERWRITE` (replaces every row), `UNDROP` (can shadow a newer object). SchemaMigration: a CI channel's `schema_migration_cap` softens it like DROP TABLE. (Snowflake.) |
| VERICTO-095 | Warehouse cost | `CREATE`/`ALTER WAREHOUSE` setting `WAREHOUSE_SIZE`, a cluster count, a type, a scaling policy, query acceleration or a never-suspend `AUTO_SUSPEND` (`0`/`NULL`); `ALTER RESOURCE MONITOR`. A warehouse created with the defaults is not reported. Performance. (Snowflake.) |
| VERICTO-096 | Code that runs later | `CREATE TASK \| STREAM \| PIPE \| PROCEDURE \| FUNCTION \| ALERT` (`OR REPLACE`/`OR ALTER` too), `ALTER TASK … RESUME \| MODIFY AS`, `EXECUTE TASK \| ALERT …` — embedded statements run later, outside any check. Security. (Snowflake.) |
| VERICTO-097 | Role switch | `USE ROLE r` (the evidence names an administrative role: `ACCOUNTADMIN`, `SECURITYADMIN`, `SYSADMIN`, `USERADMIN`, `ORGADMIN`), `USE SECONDARY ROLES ALL \| <roles>`. `USE SECONDARY ROLES NONE` only narrows privileges and is not reported. Security. (Snowflake.) |
| VERICTO-098 | SQLite ATTACH DATABASE | `ATTACH [DATABASE] <file> AS <name>` — opens, or creates, another database file on the connection: arbitrary file access or creation, reads and writes across databases (`':memory:'` too). `DETACH` is not reported. Security. (SQLite.) |
| VERICTO-099 | SQLite safety PRAGMA | A `PRAGMA` write that turns a safety off: `writable_schema` (any value), `trusted_schema = ON`, `foreign_keys = OFF`, `ignore_check_constraints = ON`, `journal_mode = OFF`, `synchronous = OFF`, `cell_size_check = OFF`, `query_only = OFF`, `schema_version = n`, `temp_store_directory` / `data_store_directory`. Reads (`PRAGMA table_info(t)`) and other settings are not reported. SchemaMigration: a CI channel's `schema_migration_cap` softens it (`PRAGMA foreign_keys = OFF` is the standard step of a SQLite table rebuild in migrations). (SQLite.) |
| VERICTO-101 | SQLite VACUUM INTO | `VACUUM [schema] INTO <file>` — a full copy of the database written to a path. Plain `VACUUM` is not reported. Security. (SQLite.) |
| VERICTO-087 | Access outside the agent's allowlist | The identity making the call (an API key, or the database user of a proxy session) references a table, column or write target its allowlist does not grant, or runs DDL. Every reference counts, predicates included. Driven by `EnforcementPolicy::access_policy`, not by the rules slice; blocks under `mode = enforce`, flags under `observe`. The suggested fix names what to grant and where ([The suggested fix](docs/AGENT_ACCESS.md#the-suggested-fix)). See [Agent access allowlists](#agent-access-allowlists-vericto-087). |

### Medium

| Code | Name | What it detects |
|---|---|---|
| VERICTO-050 | SELECT without LIMIT | A top-level `SELECT` with no `LIMIT`/`FETCH`/`TOP` — unbounded read. Scoped to the client-visible query, not inner subqueries. |
| VERICTO-051 | SELECT * without WHERE | `SELECT *` with no `WHERE` — unfiltered full-column scan; detected at any nesting depth. |
| VERICTO-061 | INSERT batch > 10k rows | `INSERT … VALUES` with more than 10,000 row tuples — oversized batch; also `COPY … FROM` a file on the database server (`FROM STDIN` is not reported). |

### Low

| Code | Name | What it detects |
|---|---|---|
| VERICTO-060 | INSERT without explicit columns | `INSERT` with no explicit column list — relies on column order, breaks on schema change. |

The host application owns the rule *catalogue* (which codes are active, with
what severity/action per workspace); the engine owns the *detection logic*. The
proxy's built-in fallback catalogue
([`vericto-proxy/src/tcp/evaluator.rs`](https://github.com/vericto/proxy))
mirrors this table verbatim.

## What counts as always-true

A predicate that cannot exclude a row — `1=1`, `true`, `id = id`, a tautology
inside a subquery, a whole-table `DELETE`/`UPDATE` predicate — is treated as no
predicate at all. What qualifies, what deliberately does not, and why, is in
[docs/ALWAYS_TRUE.md](docs/ALWAYS_TRUE.md).

## Rule classes and per-channel caps

Every built-in code carries a static [`RuleClass`](src/rules/engine.rs) — the
*kind* of risk it represents, independent of the channel it is evaluated on:

| Class | Codes | What it covers |
|---|---|---|
| `SchemaMigration` | 010, 013, 015–019, 094, 099 | DROP TABLE, ALTER TABLE, DROP INDEX, DROP TRIGGER, Snowflake recovery reduced, SQLite safety pragmas. Destructive against a live database, but normal in a versioned migration. |
| `DataMutation` | 001, 002, 003, 011, 012, 030, 031, 033, 040, 042, 083, 084 | Data mutation without adequate scope, TRUNCATE and DROP SCHEMA / DATABASE included. Dangerous on *any* channel — a WHERE-less DELETE is never intended, even in a migration, and neither is its TRUNCATE equivalent or the drop of a whole namespace. |
| `Security` | 070, 080, 081, 082, 085, 086, 087, 090, 091–093, 096–098, 100, 101 | Injection tautologies, `COPY … PROGRAM`, `DO` blocks, GRANT/REVOKE, sleep-based probing, reads of sensitive columns, MySQL text read differently, access outside an agent's allowlist, Snowflake unloads, external access, shares, persistent code and role switches, SQLite `ATTACH`, native-code functions and `VACUUM INTO`. |
| `Performance` | 050, 051, 060, 061, 095 | Best-practice / performance hints, Snowflake warehouse cost. Advisory. |

Custom rules and any unrecognized code classify as `DataMutation` — the
conservative default, since that class is never softened by a cap.

The class exists so a host can modulate the resulting *action* per channel
without the detection logic ever knowing about the channel.
`EnforcementPolicy::schema_migration_cap` is the only cap today:

```rust
use vericto_engine::{EnforcementAction, EnforcementPolicy};

// A CI channel: migration DDL reports instead of blocking, because a versioned
// migration legitimately contains DROP/ALTER/TRUNCATE. Everything else keeps
// the full policy in force.
let ci = EnforcementPolicy {
    schema_migration_cap: Some(EnforcementAction::Flag),
    ..EnforcementPolicy::default()
};
```

Under that policy `DROP TABLE users` resolves to `Flag` while
`DELETE FROM users` still resolves to `Block`, and so do `TRUNCATE users` and
`DROP SCHEMA` / `DROP DATABASE` since 5.1.0.

**Why TRUNCATE and DROP SCHEMA / DATABASE left the class (5.1.0).** Until
5.0.0 VERICTO-011 and VERICTO-012 were `SchemaMigration`, so every CI channel
let them pass as a Flag (exit 0 in `vericto check`). The cap exists because a
versioned migration legitimately creates, alters and drops *tables*. A
`TRUNCATE` is not a schema change: it is a `DELETE` without `WHERE`
(VERICTO-001, which the cap never softened) that most engines cannot roll back,
and dropping a schema or a database destroys every table in it at once. A
migration that really does either is an explicit, reviewable exception — an
inline ignore in the file, a workspace severity override — rather than
something every CI check lets through. A host that wants the 5.0 behaviour
back sets VERICTO-011 / 012 to a non-blocking severity in its catalogue. The cap is applied as
`action.min(cap)` — a **ceiling, never a floor**, so it can only ever *lower* an
action and can never make a channel more aggressive than the base policy. Left
as `None` (the default) it has no effect at all, which is also how older
serialized policies that predate the field deserialize.

## Sensitive columns (VERICTO-085)

Columns the policy marks sensitive can be blocked or masked rather than read in
the clear, with the rewrite expressed in each dialect's own functions. The
decision table, what counts as a read, and the Postgres, MySQL, Snowflake and
SQLite rewrites are in
[docs/SENSITIVE_COLUMNS.md](docs/SENSITIVE_COLUMNS.md).

## Agent access allowlists (VERICTO-087)

An allowlist names what a given agent may reach, so a statement outside it is
refused even when the grant would permit it. What counts as access, the
suggested fix, and how it resolves against sensitive columns are in
[docs/AGENT_ACCESS.md](docs/AGENT_ACCESS.md).

## Snowflake and SQLite

Both are read through sqlparser with a keyword pre-classifier and an allowlist
for the statements it does not parse, so a statement the dialect cannot read is
resolved by the host's `parse_error` setting rather than guessed at. What each
one classifies, allows and leaves to the host is in
[docs/DIALECTS.md](docs/DIALECTS.md).

## Custom rules (YAML)

You can define domain-specific rules using YAML AST conditions. A rule has a
required `node_type` and an optional `condition:` block of predicates (omit it
to fire for every node of that type):

- `node_type` (required): `DeleteStmt`, `UpdateStmt`, `DropStmt`,
  `TruncateStmt`, `InsertStmt`, `SelectStmt`, `AlterTableStmt`, or `FuncCall`.

Predicates under `condition:`:

| Predicate | Applies to | Meaning |
|---|---|---|
| `relation: <table>` | any | Scope to a table (case-insensitive, schema-agnostic) |
| `where_clause: null` | DELETE/UPDATE/SELECT | No WHERE clause |
| `where_always_true: true` | DELETE/UPDATE/SELECT | WHERE that matches every row: trivially true (`1=1`, `true`, `1 IN (1,2)`) or with an always-true OR branch (`id = 5 OR 1=1`). See [what counts as always-true](#what-counts-as-always-true) |
| `target_list: "*"` | SELECT | `SELECT *` |
| `has_limit: false` | SELECT | No LIMIT |
| `func_name: <name>` | FuncCall | Any function by name, case-insensitive and schema-agnostic (`pg_catalog.pg_sleep` matches `pg_sleep`) — e.g. `pg_read_file`, `dblink`, `lo_export` |
| `object_type: <kind>` | DropStmt | `table`/`database`/`schema`/`index` |
| `alter_kind: <kind>` | AlterTableStmt | `drop_column`/`rename`/`drop_constraint`/`alter_column_type`/`disable_trigger` |

```rust
use vericto_engine::rules::engine::{EnforcementAction, Rule, RuleType, Severity};

let custom = Rule {
    rule_id: "custom-1".into(),
    code: "CUSTOM-001".into(),
    severity: Severity::High,
    default_action: EnforcementAction::Block,
    rule_type: RuleType::Custom,
    ast_condition_yaml: Some(r#"
rule: block_orders_delete
node_type: DeleteStmt
condition:
  relation: orders
  where_clause: null
"#.into()),
};
```

---

## Business policies (CEL)

Beyond the standard rules, a host can express policy in CEL against a declared
context (principal, database, time, ticket, session) — including `rewrite_limit`
for bounded reads. The keys, the context, how unknowns resolve, authoring and
cost are in [docs/BUSINESS_POLICIES.md](docs/BUSINESS_POLICIES.md).

## Architecture

```
vericto-engine/
├── src/
│   ├── lib.rs          ← public API + evaluate() convenience fn
│   ├── error.rs        ← ProxyError, Result
│   ├── policy/         ← business policies: context, facts (pg.rs, sql.rs), CEL subset (cel/), spec, set, check
│   ├── access/         ← VERICTO-087: agent allowlists — policy types, statement classes, verdict (runs the sensitive/ walkers in access mode)
│   ├── sensitive/      ← VERICTO-085: sensitive-column derivation + mask rewrite (pg.rs, sql.rs, mysql.rs, snowflake.rs)
│   │   ├── mod.rs      ← tags, scopes, lineage, verdict
│   │   ├── pg.rs       ← pg_query walker + rewrite
│   │   ├── sql.rs      ← sqlparser walker (MySQL/Oracle/MSSQL/Snowflake)
│   │   └── snowflake.rs ← Snowflake mask expressions + print-back checks
│   ├── parser/
│   │   ├── mod.rs      ← SqlParser trait, parser_for(), Dialect enum
│   │   ├── postgres.rs ← pg_query backend
│   │   ├── mysql.rs    ← sqlparser-rs backend
│   │   ├── oracle.rs   ← sqlparser-rs backend
│   │   ├── mssql.rs    ← sqlparser-rs backend
│   │   ├── snowflake.rs ← sqlparser-rs backend + keyword pre-classifier
│   │   ├── pg_ast.rs   ← pg_query AST normalization
│   │   └── walk.rs     ← AST traversal helpers
│   └── rules/
│       ├── mod.rs
│       ├── engine.rs    ← Rule, RuleEngine, Decision, EnforcementPolicy, EvaluationOutcome
│       ├── evaluator.rs ← per-rule evaluation logic (VERICTO-* codes)
│       └── properties.rs ← property-based tests (test-only)
└── tests/               ← integration tests (audit regression, README↔code sync)
```

---

## License

Copyright 2026 Vericto S.A.S. and contributors.

vericto-engine 5.0.0 and later is open source under the
[GNU Affero General Public License, version 3 only](LICENSE)
(`AGPL-3.0-only`). Vericto S.A.S. also offers separate commercial licenses.
The AGPL permits commercial use and competition subject to its conditions; it
is not a non-compete license.

Versions 4.3.0 through 4.7.1 remain under FSL-1.1-ALv2, including its future
Apache-2.0 grant. Versions 4.2.0 and earlier remain under Elastic License 2.0.
[LICENSING.md](LICENSING.md) explains the options, and
[LICENSE_HISTORY.md](LICENSE_HISTORY.md) identifies the release boundaries.
See also [NOTICE](NOTICE), [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md),
[TRADEMARKS.md](TRADEMARKS.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

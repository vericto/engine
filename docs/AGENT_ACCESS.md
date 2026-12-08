# Agent access allowlists (VERICTO-087)

> Moved out of the README, which had grown to 1,365 lines. Linked from
> [README.md](../README.md).

Sensitive-column tags are a denylist that applies to every caller. An agent
needs the opposite: an **allowlist** for its own identity, deny by default, so a
prompt-injected agent cannot reach a table, a column or a write it was not given.
The host selects the policy of the identity making the call — the API key on the
Runtime API, MCP and CLI; the database user of the session on the TCP proxy — and
passes it in `EnforcementPolicy::access_policy`.

```rust
use vericto_engine::{evaluate, AccessPolicy, Decision, Dialect, EnforcementPolicy};

let agent: AccessPolicy = serde_json::from_str(r#"{
    "mode": "enforce",
    "entries": [
        { "table": "orders",    "columns": "*",            "access": "read" },
        { "table": "customers", "columns": ["id", "name"], "access": "read" }
    ]
}"#).unwrap();
let policy = EnforcementPolicy { access_policy: Some(agent), ..EnforcementPolicy::default() };

let ok = evaluate("SELECT c.name, o.total FROM customers c JOIN orders o ON o.customer_id = c.id",
                  Dialect::Postgres, &[], &policy);
assert_eq!(ok.decision, Decision::Allow);

// A predicate on a column that is not granted lets the agent probe it: denied.
let probe = evaluate("SELECT id FROM customers WHERE email LIKE 'a%'", Dialect::Postgres, &[], &policy);
assert_eq!(probe.decision, Decision::Block);
assert_eq!(probe.rule_code.as_deref(), Some("VERICTO-087"));
assert_eq!(probe.ast_node_path.as_deref(), Some("AccessPolicy > customers.email (read)"));
assert_eq!(probe.access_denied[0].column.as_deref(), Some("email")); // for the audit trail
assert!(probe.suggested_safe_query.unwrap().contains("Dashboard > Agent access")); // what to ask for
```

An entry is `{"schema": null, "table": "orders", "columns": "*" | ["id", …], "access": "read" | "read_write"}`
(`schema` optional = the default schema, see *Names* below). The policy is `{"mode": "observe" | "enforce", "ddl": "deny", "entries": [ … ]}`.
Absent or unknown values fail safe: `mode` → `enforce`, `access` → `read`,
`columns` other than `"*"` never widen to every column. The TCP proxy receives one
policy per database user ([`AccessPolicyMap`](../src/access/mod.rs), with an optional
`"*"` default) and picks the session's with `for_user`. With `access_policy: None`
the analysis does not run at all and every outcome is exactly what it was before.

### What counts as access

Stricter than VERICTO-085, which counts projections: **every reference counts** —
the select list, `WHERE`, `JOIN … ON`/`USING`, `GROUP BY`, `HAVING`, `ORDER BY`,
windows, aggregate `FILTER`/`ORDER BY`, `LIMIT`, subqueries anywhere (including
`EXISTS`), CTEs, every arm of a set operation, `RETURNING`, upserts and `MERGE` —
because a predicate lets an agent probe a value it may not read. Every table in
`FROM` counts even when no column of it is named (`SELECT count(*) FROM t`).

- `*`, `t.*`, whole-row references, `COPY t TO`, `TABLE t` and MySQL `DESCRIBE t`
  need the table's entry to have `"columns": "*"`.
- **Writes need `read_write`**: `INSERT` (each listed column; no column list means
  every column), `UPDATE … SET` (each assigned column), `DELETE` (the table, any
  column list; its `WHERE` still needs read), `REPLACE` (every column), `MERGE`,
  `COPY … FROM`, `LOCK`, and row locks: `SELECT … FOR UPDATE / NO KEY UPDATE /
  SHARE / KEY SHARE` needs `read_write` on each locked table (the `OF` tables, or
  every table of the `FROM`).
- **DDL is always denied**, and so are the statements that change who the session
  is or where unqualified names resolve (`SET ROLE`, `SET SESSION AUTHORIZATION`,
  `SET search_path`, `USE`). A statement kind not known to be harmless is denied;
  transaction control, settings, cursors and `CALL` are allowed (functions are out
  of scope).
- **SQL-level `PREPARE` / `EXECUTE` / `DEALLOCATE` are denied** (`needed: ddl`), on
  every dialect (SQL Server's `EXEC` included): `EXECUTE p` runs whatever `p` was
  bound to earlier in the session, or to text the engine never sees (MySQL
  `PREPARE s FROM @sql`), so no `EXECUTE` can be judged. MySQL's
  `PREPARE s FROM '…'` does not parse and blocks as a parse error under an
  enforced policy. Protocol-level prepared statements (Postgres Parse/Bind,
  MySQL `COM_STMT_PREPARE`) are unaffected: the host evaluates the statement text
  when it is prepared.
- **The catalogue** (`information_schema`, `pg_catalog`, `mysql`,
  `performance_schema`, `sys`) is denied unless an entry names that schema
  explicitly; an unqualified `pg_*` relation is `pg_catalog`'s, and MySQL `SHOW
  TABLES`/`COLUMNS`/`DATABASES`/`CREATE …` read `information_schema`.
- **Names resolve conservatively.** An unqualified column resolves against every
  relation in scope (subqueries see the outer ones) and must be allowed in all of
  them — otherwise it is denied and the message says to qualify it. A qualifier
  that names nothing in scope is taken as a table.
- **An entry without a schema is the table in the default schema only**:
  `public` on Postgres and `dbo` on SQL Server (qualified or not in the query);
  on MySQL (the session's database) and Oracle (the user's schema), which the
  engine cannot see, the unqualified name only. The host can name the default
  schema in `AccessPolicy::default_schema` (never the customer): on MySQL the
  connection's database, so a name qualified with it (Prisma's
  `` `db`.`User` ``, compared exactly) matches entries without a schema; on
  Postgres and SQL Server it replaces `public` / `dbo`. A table of the same name
  in any other schema — on MySQL, a name qualified with any other database —
  needs an entry naming that schema.
  An entry naming a schema matches that schema, and the unqualified name where
  the default schema is known to be it (`public`, `dbo`). An empty `schema` is no
  schema.
- **Snowflake names are three-part** (`database.schema.table`). An entry may
  name its `database` (alias `database_name`); the host names the connection's
  current database and schema in `AccessPolicy::default_database` and
  `default_schema`, as stored (`CURRENT_DATABASE()`, `CURRENT_SCHEMA()`). An
  entry without a database is the table in the default database; with neither
  known, only names written without a database match it. `db..t` is
  `db.PUBLIC.t`. `INFORMATION_SCHEMA` (in every database) and the shared
  `SNOWFLAKE` database (`ACCOUNT_USAGE`, …) are the catalogue: denied unless an
  entry names them. A stage (`@stage`, `@~`, `@%t`) is data: reading staged
  files needs an entry whose `table` is the stage (`"@raw_stage"`). Dynamic
  names (`IDENTIFIER(…)`, `TABLE($var)`) and table functions that may read
  anything (`RESULT_SCAN`, `INFORMATION_SCHEMA.QUERY_HISTORY()`, user table
  functions) are denied; `FLATTEN`, `SPLIT_TO_TABLE`, `STRTOK_SPLIT_TO_TABLE`
  and `GENERATOR` read only their arguments. `COPY INTO`, `PUT`, `LIST`,
  `CREATE STAGE`, `CREATE WAREHOUSE`, scripting blocks and every statement only
  the pre-classifier recognised are denied outright; `ALTER SESSION SET` is
  allowed for formatting, tagging and timeout parameters only
  (`QUOTED_IDENTIFIERS_IGNORE_CASE`, which changes how names resolve, is denied).
- **SQLite.** Names compare ASCII case-insensitively, quoted or not (`"x"`,
  `` `x` `` and `[x]` are accepted in queries and entries). The default schema is
  `main` (the host may set another in `default_schema`); `temp` and attached
  databases are other schemas. `sqlite_master`/`sqlite_schema` and the
  table-valued functions (`pragma_table_info('t')`, `dbstat`) are relations like
  any other: only an entry naming them allows them (`json_each` and `json_tree`
  read only their arguments). `PRAGMA table_info | table_xinfo | index_list |
  foreign_key_list(<t>)` reads every column of `<t>`; the connection settings
  drivers send (`foreign_keys = ON`, `busy_timeout`, `journal_mode = WAL |
  DELETE | TRUNCATE | PERSIST`, `synchronous = NORMAL | FULL | EXTRA`,
  `cache_size`, `temp_store`, `defer_foreign_keys`, `recursive_triggers`,
  `case_sensitive_like`) are allowed; every other `PRAGMA`, `ATTACH`, `DETACH`,
  `VACUUM`, `REINDEX` and `ANALYZE` are denied as DDL.
- **Identifier case follows the dialect.** Snowflake is Postgres's mirror image:
  unquoted names fold to **upper** case and quoted names compare exactly, in the
  query and in the entry alike (an entry `orders` is `ORDERS`; `"orders"` is a
  different table). Under `QUOTED_IDENTIFIERS_IGNORE_CASE = TRUE` quoted names
  fold too: the host says which in `AccessPolicy::quoted_identifiers_ignore_case`
  (`true`/`false`); when it does not, both readings are checked and a reference
  either one denies is denied.
  Postgres: unquoted names fold to lower
  case and quoted names compare exactly, in the query and in the entry alike —
  an entry `Customers` is `customers`; a case-sensitive name is sent quoted,
  `"Customers"` (an embedded `"` doubled), in `schema`, `table` or a column.
  MySQL: table and database names compare exactly (the conservative reading of
  `lower_case_table_names=0`; `information_schema`'s names case-insensitively, as
  MySQL compares them), column names case-insensitively; backticks around an
  entry's name are accepted. SQL Server and Oracle: ASCII case-insensitive, as
  before (SQL Server's default collations are; on Oracle a quoted mixed-case name
  compares more loosely than Oracle does).
- **`SET` is deny by default** under a policy: an unlisted setting can be
  dangerous even with a literal value (`session_replication_role`,
  `foreign_key_checks`, `unique_checks`, `sql_log_bin`,
  `default_transaction_read_only`, `check_function_bodies`). Allowed, with
  literal values only (no subquery, no function call): transaction control and
  characteristics (`BEGIN`, `START TRANSACTION`, `COMMIT`, `ROLLBACK`, savepoints,
  `SET [SESSION|LOCAL] TRANSACTION …`, `transaction_isolation`/`tx_isolation`),
  `SET NAMES`, `SET CHARACTER SET`, `character_set_results/client/connection`,
  `collation_connection`, `client_encoding`, `autocommit`, the time zone,
  `statement_timeout`, `lock_timeout`, `idle_in_transaction_session_timeout`,
  `idle_session_timeout`, `wait_timeout`, `interactive_timeout`,
  `net_read_timeout`, `net_write_timeout`, `max_execution_time`,
  `sql_select_limit`, `sql_auto_is_null`, `session_track_*`, `application_name`,
  `DateStyle`, `IntervalStyle`, `extra_float_digits`, `work_mem`,
  `maintenance_work_mem`, `temp_buffers`, `bytea_output`,
  `standard_conforming_strings = on` (not `off`: it changes how escapes are read),
  `RESET ALL`, and user variables (`@v`) set to a literal. A multi-assignment `SET`
  is allowed only if every assignment is. **`sql_mode`** is allowed only as a
  value built from string literals, `@@sql_mode` and `CONCAT(…)` (Rails'
  `CONCAT(CONCAT(@@sql_mode, ',STRICT_ALL_TABLES'), ',NO_AUTO_VALUE_ON_ZERO')`),
  where no comma-separated mode is `ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES`,
  `ANSI`, `PIPES_AS_CONCAT` or a combination mode implying them (`ORACLE`,
  `MSSQL`, `DB2`, `POSTGRESQL`, `MAXDB`); those change how MySQL lexes the next
  statements. `SET GLOBAL`/`PERSIST`, `SET ROLE`, `SET SESSION AUTHORIZATION`,
  `SET search_path`, `set_config` and `USE` are denied.
- With an enforced policy (or a `block`/`mask` tag), a parse error blocks
  ([`effective_parse_error_for`](../src/rules/engine.rs)), except for the session
  statements above, which sqlparser 0.52 sometimes rejects (Django's `SET SESSION
  TRANSACTION ISOLATION LEVEL …`, `SET CHARACTER SET …`): they are matched on the
  normalized text, one statement only, with the same value rules, and keep the
  host's parse-error choice. Hosts that parse themselves call
  `policy.effective_parse_error_for(sql, dialect)` instead of
  `effective_parse_error()`. On MySQL the analysis runs on the statement MySQL
  executes (the 3.7.0 lexical normalization), every reading.

**Expected behaviour: an unqualified column inside a subquery counts against the
outer tables too.** SQL resolves `customer_id` in
`SELECT count(*) FROM customers WHERE id IN (SELECT customer_id FROM orders)` to
`orders` only if `orders` has that column, and the engine has no schema to know
it: if it does not, the name is the outer `customers.customer_id`, which the
agent could use to probe a column it was not granted. So the column must be
allowed in `customers` as well, and the query is denied with
`… (read): \`customer_id\` is unqualified and may belong to several tables;
qualify the column`. **Fix: qualify the column** —
`SELECT count(*) FROM customers c WHERE c.id IN (SELECT o.customer_id FROM orders o)`
is allowed.

### The suggested fix

Every VERICTO-087 finding carries a deterministic `suggested_safe_query` (the
`suggested_fix` hosts return to the agent): what this identity's allowlist does
not grant and who can grant it, never a way around it. It is built from the
sorted `access_denied` list only, so the same statement and policy always get
the same text, and it has no quotes or apostrophes (hosts store it through their
SQL literal sanitizer). The `ast_node_path` and `access_denied` fields are as
before.

- References: up to three, with the level they need (`read`, or `read_write`
  for a write), then how many more:
  `` Not in the agent-access allowlist of this identity: `customers.email` (needs read). An admin must grant it to this identity in Dashboard > Agent access; until then do not run it, and do not reach the same data through another table, identity or connection ``.
  A `*` adds the "list the columns explicitly" hint; an unqualified column that
  may belong to several tables adds "qualify it with its table, which must also
  be granted".
- DDL and the identity / name-resolution statements cannot be granted:
  `` `CREATE TABLE` is always denied under an agent-access allowlist (DDL and statements that change the session identity or name resolution). Do not retry it in another form: ask a person to run it ``.
- A statement the analysis could not finish: it is refused, and the fix says to
  split it into simpler statements (each checked against the allowlist) or ask
  a person.

The fix names what `access_denied` names, so it is as sensitive as that list. A
host that redacts names before reporting them (on MySQL a double-quoted `"x"` is
a string unless `ANSI_QUOTES` is on, and the engine also reads it as a column,
so a denied "column" can be a literal the client sent) rebuilds the fix from its
redacted list with [`access_suggested_fix`](../src/access/mod.rs): the same text,
without the hint to qualify an ambiguous column, which needs the query.

### Precedence with sensitive columns

1. A `block` tag always wins (VERICTO-085 keeps the flat fields).
2. Not allowed → VERICTO-087: `Block` under `enforce`, `Flag` under `observe`.
3. Allowed and tagged `mask` → the VERICTO-085 rewrite.
4. Otherwise allowed (a `flag` tag still flags).

The flat fields follow the shared order (action, then severity, then code): a
`block` tag and an `enforce` denial both block at High, and VERICTO-085 is the
lower code; under `observe` a denial (High, Flag) ranks ahead of a `flag` tag
(Medium, Flag).

A denial clears any rewrite (a refused query is never forwarded, masked or not);
under `observe` an allowed mask keeps its rewrite. `monitor_mode` turns a denial
into a flag. `EvaluationOutcome::access_denied` lists every denied reference
(`{"schema", "table", "column", "needed": "read" | "write" | "ddl"}`), also in
`observe` mode.

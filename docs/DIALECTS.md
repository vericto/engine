# Dialect notes: Snowflake and SQLite

> Moved out of the README, which had grown to 1,365 lines. Linked from
> [README.md](../README.md).

## Snowflake

Snowflake is parsed with sqlparser's `SnowflakeDialect` and walked by the same
sqlparser walker as MySQL, Oracle and SQL Server, which records the Snowflake
statement kinds for the rules: `COPY INTO` (table ← stage is a load, stage ←
query an unload), `CREATE`/`DROP STAGE`, `PUT`, `LIST`, `USE`, `EXECUTE
IMMEDIATE`, scripting blocks (`BEGIN … END`), time travel (`AT`/`BEFORE`),
semi-structured paths (`:`, `[]`, `FLATTEN`), `QUALIFY`, `MERGE`, `GRANT … TO
SHARE`, warehouses, three-part names and `IDENTIFIER()`.

**Parse errors.** A Snowflake statement the engine cannot read resolves like
on every dialect: flagged by default (`parse_error: allow_report`), blocked
under `parse_error: block`, and **always blocked under a `block`/`mask` tag or
an enforced agent allowlist** (VERICTO-087). `monitor_mode` and
`schema_migration_cap` do not change a parse error, as everywhere.

**The pre-classifier.** When (and only when) sqlparser rejects a single
statement, its leading keywords are matched against the known-dangerous kinds:
`UNDROP`, `GET`/`PUT`, `GRANT`/`REVOKE` forms sqlparser does not read, `CREATE
[OR REPLACE | OR ALTER] TASK | STREAM | PIPE | PROCEDURE | FUNCTION | ALERT |
SHARE | LISTING | … INTEGRATION | NETWORK RULE | STAGE | WAREHOUSE`, `ALTER
WAREHOUSE | RESOURCE MONITOR | ACCOUNT | SHARE | STAGE | TASK`, `ALTER TABLE …
DROP ROW ACCESS POLICY | UNSET MASKING POLICY`, `DATA_RETENTION_TIME_IN_DAYS =
0`, `DROP DYNAMIC | ICEBERG | EXTERNAL TABLE`, `CLONE`, `DECLARE … BEGIN … END`.
A match becomes a finding of the rule that names it, so the report says what
the statement is. A pre-classified statement, a scripting block and `EXECUTE
IMMEDIATE` are **unread code**: the outcome is the stricter of the findings and
the parse-error outcome, so recognising one never makes it more lenient than a
parse error (under a protective tag or an enforced allowlist: a block).

**The allowlist.** A short list of legitimate Snowflake statements sqlparser
0.63 rejects is analysed with **no finding**, as the same statements are on the
dialects whose parser reads them (`COMMENT ON`, `ALTER VIEW`, `DESCRIBE` match
no rule on PostgreSQL), so no SchemaMigration-class flag either: that class
belongs to the rules that report specific DDL (DROP, TRUNCATE, ALTER … DROP
COLUMN, …), none of which these are. Each entry is an anchored pattern over the
whole statement: its head keywords, names and literal values, nothing more; a
statement with anything else, a second statement, or a `$$` body anywhere but
a comment value is not on it. Under an agent allowlist they are still denied as
DDL. The entries, with an example each, are documented on
`parser::snowflake::allowlisted`:

| Entry | Example |
|---|---|
| `COMMENT [IF EXISTS] ON <object> <name> IS '…' \| $$…$$` | `COMMENT ON TABLE orders IS $$One row per order$$` |
| `ALTER [MATERIALIZED] VIEW <name> SET\|UNSET SECURE`, `SET COMMENT = '…'`, `UNSET COMMENT` | `ALTER VIEW v SET SECURE` |
| `ALTER DYNAMIC TABLE <name> SET TARGET_LAG\|WAREHOUSE\|COMMENT = …`, `REFRESH`, `SUSPEND`, `RESUME` | `ALTER DYNAMIC TABLE dt SET TARGET_LAG = '2 hours'` |
| `ALTER TABLE <name> ALTER\|MODIFY [COLUMN] <col> COMMENT …` / `UNSET COMMENT` | `ALTER TABLE orders ALTER "STATUS" COMMENT $$Order status$$` |
| `ALTER TABLE <name> SET COMMENT\|CHANGE_TRACKING\|DEFAULT_DDL_COLLATION = …`, `UNSET COMMENT` | `ALTER TABLE t SET CHANGE_TRACKING = TRUE` |
| `ALTER TABLE <name> ADD [COLUMN] [IF NOT EXISTS] <col> <type> [, …]` (types only) | `ALTER TABLE t ADD COLUMN IF NOT EXISTS a2 NUMBER(38, 2)` |
| `ALTER TABLE <name> ADD ROW ACCESS POLICY <p> ON (<cols>)` | `ALTER TABLE t ADD ROW ACCESS POLICY rap ON (region)` |
| `ALTER TABLE <name> ALTER\|MODIFY [COLUMN] <col> SET MASKING POLICY <p> [USING (…)]` (no `FORCE`) | `ALTER TABLE t MODIFY COLUMN email SET MASKING POLICY m` |
| `ALTER WAREHOUSE <name> SUSPEND \| RESUME [IF SUSPENDED] \| ABORT ALL QUERIES` | `ALTER WAREHOUSE wh RESUME IF SUSPENDED` |
| `ALTER TASK <name> SUSPEND`; `ALTER STAGE <name> REFRESH [SUBPATH = '…']` | `ALTER TASK t SUSPEND` |
| `CREATE [TRANSIENT\|TEMPORARY] TABLE <name> (<columns>)` (names, types, `AUTOINCREMENT`, `NOT NULL`) | `CREATE TABLE x (y INT AUTOINCREMENT START 10)` |
| `CREATE SEQUENCE …`, `CREATE TAG …`, `CREATE STAGE <name>` with format/copy options only (no `OR REPLACE`) | `CREATE STAGE s FILE_FORMAT = f` |
| `DESC[RIBE] <object> <name>` (not users, shares, integrations, secrets), `DESCRIBE TABLE <name> TYPE = …` | `DESC EXTERNAL TABLE ext` |
| `SHOW …` (words, names and `'…'` only), `UNSET <var>` | `SHOW TERSE TABLES IN ACCOUNT LIKE 'ORD%'` |
| `COPY INTO <table> [<option> = <value>]…` (the table's own stage) | `COPY INTO orders FILE_FORMAT = (TYPE = CSV)` |

**The standard rules on Snowflake** (design §4.2; `tests/snowflake.rs` holds the
matrix):

- **Direct** (same predicate): 001, 003, 010, 011, 012, 013, 015, 016 (`ALTER
  TABLE … SWAP WITH` counts as a rename), 017, 018, 030, 040, 042, 051, 060, 061,
  083, 090.
- **Variants**: 019 (`DROP ROW ACCESS POLICY`, `UNSET MASKING POLICY`), 050
  (`TOP n`, a fixed-size `SAMPLE (n ROWS)` and `RESULT_SCAN` bound a read; a
  percentage sample does not), 070 (`system$wait`), 080 (no `PROGRAM` form; the
  exfiltration path is the unload, VERICTO-091), 081 (`EXECUTE IMMEDIATE`,
  scripting blocks), 082 (`GRANT ROLE`, `GRANT OWNERSHIP`, `GRANT … TO SHARE`),
  084 (CTAS, and `CLONE` of a table, schema or database; `CREATE TABLE … LIKE`
  copies no rows and is not reported), 085 (the Snowflake mask rewrite above),
  087 (Snowflake identifier semantics above).
- **Not applicable** (the construct does not exist; the rule stays in the
  catalogue and never fires on Snowflake): 002 (no `DELETE … LIMIT`), 031 and
  033 (no data-modifying CTEs), 086 (MySQL's lexical ambiguity).

The Snowflake rules VERICTO-091 to VERICTO-097 are in the tables above; they read
only what the Snowflake walker and pre-classifier record, so they never fire on
another dialect. `tests/snowflake_corpus.rs` pins how the engine reads a corpus
of public Snowflake SQL (rendered dbt models and the DDL around them, the
statements dbt-snowflake sends, sqlglot's Snowflake tests) and prints its parse
and recognition rates (parsed, pre-classified or allowlisted).

## SQLite

SQLite is a library inside the application, not a server: there is no wire
protocol and so no proxy. The host evaluates each statement before the
application runs it — the Runtime API and the driver wrappers that call it, the
CLI on migrations, MCP for agents. It is parsed with sqlparser's `SQLiteDialect`
and walked by the shared sqlparser walker, which records the SQLite statement
kinds for the rules: `ATTACH`, `PRAGMA` (reads and writes), `VACUUM`,
`CREATE TABLE … AS SELECT` (VERICTO-084), and a trigger's body, whose statements
run on every matching write and are walked like any other (a `CREATE TRIGGER …
BEGIN DELETE FROM log; END` is a WHERE-less DELETE). UPSERT (`ON CONFLICT`),
`INSERT OR REPLACE`, `REPLACE INTO`, `RETURNING`, `WITH RECURSIVE`, window and
JSON functions read as on the other dialects.

**Before a text is a parse error** (only when sqlparser 0.63 rejects it):

- `INDEXED BY <index>` and `NOT INDEXED` after a table name, query-planner hints
  that change no result, are read through: the statement is analysed without
  them (a mask rewrite of such a statement blocks, since the printed text would
  not be the client's);
- a `PRAGMA` with a keyword or a name as its value (`PRAGMA foreign_keys = OFF`,
  `PRAGMA journal_mode = WAL`, `PRAGMA table_info(users)`, `PRAGMA cache_size =
  -2000`) is read with SQLite's own grammar (`PRAGMA [schema.]name [= value |
  (value)]`);
- `DETACH [DATABASE] <name>` and `REINDEX [[<schema>.]<name>]` are analysed with
  no finding (the allowlist, `parser::sqlite::allowlisted`);
- the pre-classifier turns `VACUUM [schema] INTO …`, the `ATTACH` forms sqlparser
  does not read (`… KEY '…'`) and a safety pragma outside the grammar into
  findings of the rule that names them. Unless its pattern covers the whole
  statement, such a statement is **unread code**: the outcome is the stricter of
  the findings and the parse-error outcome.

Everything else resolves like on every dialect: flagged by default, blocked
under `parse_error: block`, a `block`/`mask` tag or an enforced allowlist
(`SELECT … WHERE a IS NOT b`, an expression sqlparser does not read, is one).

**Native code anywhere.** VERICTO-100 reads the tokens of the whole text, so a
`load_extension(…)` in `INSERT … VALUES`, `UPDATE … SET` or a quoted function
name (`"load_extension"(…)`) is found where the walker visits no expression; a
name in a string literal or a comment is not.

**The standard rules on SQLite** (design §4.2; `tests/sqlite.rs` holds the
matrix):

- **Direct** (same predicate): 001, 002 (`DELETE … LIMIT`, in builds with
  `SQLITE_ENABLE_UPDATE_DELETE_LIMIT`), 010, 013, 015, 016, 019 (`DROP TRIGGER`;
  SQLite has no `DISABLE TRIGGER` or row-level security), 030, 040, 042, 050,
  051, 060, 061 (`INSERT` batches; no `COPY`), 084 (`CREATE TABLE … AS SELECT`).
- **Variants**: 003 and 090 (SQLite truthiness, see [what counts as
  always-true](ALWAYS_TRUE.md)), 070 (`randomblob(N)` /
  `zeroblob(N)` with a huge constant `N`, wherever SQLite evaluates it; a bind
  parameter or a computed `N` is not read), 085 (the SQLite mask rewrite above),
  087 (SQLite names above).
- **Not applicable** (the construct does not exist, or SQLite rejects it; the rule
  stays in the catalogue and never fires on SQLite): 011 (`TRUNCATE`), 012 (`DROP
  SCHEMA`; `DETACH` destroys nothing), 017 and 018 (no `DROP CONSTRAINT`, no
  `ALTER COLUMN`), 031 and 033 (no data-modifying CTEs), 080, 081, 082 and 083
  (no `COPY`, `DO`, `GRANT`/`REVOKE` or `MERGE`), 086 (MySQL's lexical
  ambiguity).

The SQLite rules VERICTO-098 to VERICTO-101 are in the tables above; they read
only what the SQLite walker and pre-classifier record, so they never fire on
another dialect. `tests/sqlite_corpus.rs` pins how the engine reads a corpus of
SQLite statements written for it (the DDL, DML and pragmas ORMs and migration
tools send, UPSERT, `WITH RECURSIVE`, window and JSON functions, transactions,
and the dangerous statements) and prints its parse and recognition rates.

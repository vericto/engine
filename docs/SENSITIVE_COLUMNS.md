# Sensitive columns (VERICTO-085)

> Moved out of the README, which had grown to 1,365 lines. Linked from
> [README.md](../README.md).

The rules above protect the database from the query. Sensitive-column protection
protects the data from whoever sent it: an agent that runs
`SELECT email, card FROM customers` breaks nothing, and still puts personal data
into an LLM's context. The host tags columns and gives each a policy; the engine
decides, on the AST alone, whether the query **reads** one.

```rust
use vericto_engine::{
    evaluate, Decision, Dialect, EnforcementPolicy, MaskStyle, SensitiveColumn, SensitivePolicy,
};

let policy = EnforcementPolicy {
    sensitive_columns: vec![SensitiveColumn {
        schema: None, // any schema
        table: "customers".into(),
        column: "email".into(),
        policy: SensitivePolicy::Mask,
        mask_style: MaskStyle::Email,
    }],
    ..EnforcementPolicy::default()
};

let outcome = evaluate("SELECT id, email FROM customers WHERE id = $1", Dialect::Postgres, &[], &policy);
assert_eq!(outcome.decision, Decision::Flag);
assert_eq!(outcome.rule_code.as_deref(), Some("VERICTO-085"));
// Execute this instead of the original:
assert_eq!(
    outcome.rewritten_query.as_deref(),
    Some(r"SELECT id, regexp_replace(email::text, '^(.)[^@]*(@.*)?$', E'\\1***\\2') AS email FROM customers WHERE id = $1")
);
assert_eq!(outcome.sensitive_columns[0].column, "email"); // for the audit trail
```

A tag is JSON-serializable as
`{"schema": "public", "table": "customers", "column": "email", "policy": "mask", "mask_style": "email"}`
(`schema` and `mask_style` optional). An unknown `policy` deserializes as `block`
and an unknown `mask_style` as `full`, so a value this engine does not know never
weakens the protection. With no tags the rule does not run at all — the only cost
is an `is_empty()` — and every outcome is exactly what it was before.

### What counts as a read

A column is read when it is a source of a **projected** expression: the select
list the client receives (every arm of a `UNION`), `RETURNING`, `COPY … TO`,
`DECLARE … CURSOR`, `PREPARE`. Derivation follows aliases, expressions, functions,
aggregates, casts, `CASE`, scalar subqueries, derived tables and CTEs (nested,
recursive and data-modifying). Using a column only to filter, join, group or order
— `WHERE`, `JOIN … ON`, `GROUP BY`, `HAVING`, `ORDER BY`, aggregate `FILTER`,
`OVER`, `EXISTS` — is not a read: nothing of it is projected.

Two things are deliberately treated as reads:

- **`*`, `t.*`, whole-row references** (`to_jsonb(c)`, `row_to_json(c)`,
  `SELECT c FROM customers c`) and `COPY table TO` touch **every** tagged column
  of the table. The engine has no schema, so it cannot tell which columns `*`
  expands to.
- **Copies** — `INSERT … SELECT`, `CREATE TABLE … AS`, `SELECT … INTO`,
  `CREATE VIEW`, `UPDATE … SET x = <tagged>`, `MERGE` — because they move the value
  somewhere untagged that the next query reads freely. Writing a tagged column
  into itself (`SET email = lower(email)`) is not a copy.

Names resolve conservatively: an unqualified table matches a tag in any schema, a
tag without a schema matches every schema, an unqualified column resolves against
every relation in scope, and identifiers compare case-insensitively. A false
positive is a blocked query with a clear message; a false negative is a leak.

### Decision

| Strictest policy read | Decision | `rewritten_query` |
|---|---|---|
| `flag` | `Flag` | `None` |
| `mask`, rewritten (Postgres, MySQL) | `Flag` — forward the **rewritten** query, record it | `Some(sql)` |
| `mask` that cannot be applied | `Block` | `None` |
| `block` | `Block` | `None` |

Strictness is `block > mask > flag`. A mask cannot be applied to `*` / whole-row /
`COPY table TO` (nothing to name — the message says to list the columns), to a
copy (masking would change stored data), on MySQL to a statement the engine
cannot print back faithfully (see below), or on Oracle and SQL Server (no rewrite
yet; blocking is the fail-safe direction). The column
verdict is a **floor** over the rules: the final decision is the stricter of the
two, and VERICTO-085 takes the flat fields only when it ranks first in the
shared order (action, then severity, then code): a `mask` (High, Flag) next to a
Medium rule that flags is the winner, a Critical rule that blocks keeps them.
`monitor_mode` turns a column block into a flag and never applies a mask (the
would-be rewrite is in `suggested_safe_query`). With a `block` or `mask` tag
configured, a parse error blocks
([`EnforcementPolicy::effective_parse_error_for`](../src/rules/engine.rs)): a query the
engine cannot read cannot be shown not to read a tagged column. The exception
is the closed list of session statements drivers send on connect (see the
`SET` list under agent access allowlists): they read no column and keep the
host's parse-error choice.

### Mask rewrite (Postgres)

Each projected expression that derives from a masked column is replaced and
aliased to its original output name, and the statement is regenerated with
`pg_query`'s deparser (`$n` parameters are kept; comments and formatting are not,
so audit the original too). If anything about the rewrite fails, the query is
**blocked** — the unmasked query is never returned as approved.

| Style | Expression |
|---|---|
| `full` | `'[redacted]'::text` |
| `last4` | `CASE WHEN char_length(col::text) <= 8 THEN '[redacted]'::text ELSE '****' \|\| right(col::text, 4) END` |
| `email` | `regexp_replace(col::text, '^(.)[^@]*(@.*)?$', '\1***\2')` |
| `hash` | `encode(sha256(convert_to(col::text, 'UTF8')), 'hex')` |

The tag's style applies only when the projected value **is** the column (a bare
reference, possibly through CTEs and subqueries). Any computed value —
`substring(card, 1, 4)`, `lower(email)`, `string_agg(…)` — is masked `full`:
applying `last4` to a caller-chosen substring would hand out any four characters.
`last4` reveals the last four characters only of a value longer than 8 characters
(counted in characters, not bytes); a shorter one, where four characters are half
of it or more, renders `'[redacted]'`, as under `full`. NULL stays NULL. Its
length test names the value twice, so it applies to a bare column only: `last4`
reached through a scalar subquery, which would run twice, renders
`'[redacted]'::text || left((expr)::text, 0)`, redacted whatever its length, NULL
staying NULL and its `$n` kept once.
A computed value masked `full` keeps the expression and discards its value,
`concat('[redacted]'::text, left((expr)::text, 0))`, so its `$n` parameters stay
in place and an aggregate still returns one row. A masked column becomes `text`. `ORDER BY` / `GROUP BY` items that referred to a
masked output keep sorting and grouping by the original value.

`tests/mask_equivalence.rs` runs every rewrite against a real Postgres and checks
that unmasked columns are identical row for row and masked ones match their style
(set `VERICTO_EQUIV_PSQL` to a `psql` command line).

### Mask rewrite (MySQL)

The same rewrite on MySQL — and on MariaDB and Aurora MySQL, which use the same
dialect — printed back from the sqlparser tree. The masks use only functions that
MySQL 5.7, 8.0, Aurora MySQL 2/3 and MariaDB all have, and return exactly what the
Postgres masks return for the same text (NULL stays NULL except under `full`):

| Style | Expression (`x` = `(CONVERT((col) USING utf8mb4) COLLATE utf8mb4_bin)`) |
|---|---|
| `full` | `'[redacted]'` (a computed value: `CONCAT('[redacted]', COALESCE(LEFT(x, 0), ''))`) |
| `last4` | `CASE WHEN CHAR_LENGTH(x) <= 8 THEN '[redacted]' ELSE CONCAT('****', RIGHT(x, 4)) END` (through a scalar subquery: `CONCAT('[redacted]', LEFT(x, 0))`) |
| `email` | `CASE WHEN CHAR_LENGTH(x) = 0 THEN x WHEN LOCATE('@', x, 2) > 0 THEN CONCAT(LEFT(x, 1), '***', SUBSTRING(x, LOCATE('@', x, 2))) ELSE CONCAT(LEFT(x, 1), '***') END` |
| `hash` | `SHA2(x, 256)` |

`x` gives the same characters and UTF-8 bytes whatever the column's or the
connection's charset, and its explicit collation lets the masked value be
`UNION`ed, compared or concatenated with a column of any collation
(`CAST(col AS CHAR)` raises "Illegal mix of collations" there). A replaced
projection keeps MySQL's output name: the column name as written, or an
unaliased expression's own text.

MySQL binds `?` by position. The engine numbers the client's `?` before parsing
and only forwards a rewrite whose `?` are all there, once each, in the same order
(`LIMIT ?, ?` keeps its comma form). It also checks that the unmodified statement
prints back to the client's own tokens — string literals verbatim, so the result
does not depend on the server's string-escape mode — and that the rewrite parses back to
itself. When any check fails, the query is **blocked**. Statements that block
instead of rewriting: optimizer hints, the SELECT modifiers sqlparser does not
know, bit literals, a `GROUP BY` / `HAVING` / `ORDER BY` expression naming a masked
alias, and everything sqlparser 0.52 does not parse (index hints, `LOCK IN SHARE
MODE`, `WITH ROLLUP`, `INTO OUTFILE`, …).

MySQL text that sqlparser would read differently from MySQL, because of how
MySQL reads comments and string escapes, cannot be analysed for sensitive columns
and resolves like a parse error (blocked under a `block` or `mask` tag). A quote
inside a string literal should be doubled rather than backslash-escaped.

`tests/mysql_mask_equivalence.rs` runs every rewrite against real MySQL servers,
over the text and the binary protocol (prepared statements with bound `?`), on
utf8mb4 tables with a non-default collation and a latin1 table, and compares the
masked values with the Postgres ones (set `VERICTO_EQUIV_MYSQL` to a JSON
connection object or array, with the `mysql2` Node driver on `NODE_PATH`).

### Mask rewrite (Snowflake)

Printed back from the sqlparser tree, as on MySQL, with the same three checks:
the unmodified statement must print back to the client's own tokens (keyword and
unquoted-identifier case, and an inserted `AS`, are the only differences
allowed; string literals and quoted names compare verbatim), the rewrite must
parse back to itself, and its bind parameters (`?`, `:1`, `:name`) must be the
client's, in the client's order. Any failure **blocks**. The masks return what
the Postgres masks return for the same text (NULL stays NULL except under
`full`):

| Style | Expression (`x` = `TO_VARCHAR(col)`) |
|---|---|
| `full` | `'[redacted]'` (a computed value or one holding a bind parameter: `CONCAT('[redacted]', COALESCE(LEFT(x, 0), ''))`) |
| `last4` | `CASE WHEN LENGTH(x) <= 8 THEN '[redacted]' ELSE CONCAT('****', RIGHT(x, 4)) END` (through a scalar subquery: `CONCAT('[redacted]', LEFT(x, 0))`) |
| `email` | `CASE WHEN LENGTH(x) = 0 THEN x WHEN CHARINDEX('@', x, 2) > 0 THEN CONCAT(LEFT(x, 1), '***', SUBSTR(x, CHARINDEX('@', x, 2))) ELSE CONCAT(LEFT(x, 1), '***') END` |
| `hash` | `SHA2(x, 256)` |

`email` is written without `REGEXP_REPLACE`: a regular expression that fails to
match (a newline, an escape read differently) returns the value unmasked, and
this form cannot. A masked projection keeps the client's column name: an alias
is kept as written, and a bare column is aliased with its own identifier (`email`
is still `EMAIL`, `"Email"` still `Email`). An unaliased expression over a masked
column has a name Snowflake derives from its text, so it **blocks**: alias it.
A `VARIANT` path (`v:email`) masks the whole projected value, and `FLATTEN`
output derived from a masked column is masked `full`. Also blocked: `ORDER BY`,
`GROUP BY`, `HAVING` or `QUALIFY` naming a masked output (or its position), and
`ORDER BY ALL` when any output is masked.
When a Snowflake masking policy already protects the column, the rewrite runs on
top of it: harmless, but the client sees the engine's mask of the policy's
output.

The rewrites are pinned by golden outputs (`tests/snowflake.rs`); there is no
Snowflake emulator, so an equivalence run against a real account, like the
Postgres and MySQL ones, is not part of this repository's CI.

### Mask rewrite (SQLite)

Printed back from the sqlparser tree, with Snowflake's checks (the unmodified
statement prints back to the client's tokens, the rewrite parses back to itself,
the bind parameters `?`, `?NNN`, `:name`, `@name`, `$name` are the client's, in
order) and one more: **a statement holding a double-quoted name is not
rewritten** (it blocks). SQLite reads `"x"` as a string literal when no column
`x` is in scope (its double-quoted-string fallback), and without a schema the
engine cannot rule that out; `[x]` and `` `x` `` are always names. Block and flag
tags count `"x"` as a column reference, the conservative direction. Hosts that
open the database should also turn the fallback off
(`SQLITE_DBCONFIG_DQS_DML = 0`). The masks use core functions only:

| Style | Expression (`x` = `CAST(col AS TEXT)`) |
|---|---|
| `full` | `'[redacted]'` (a computed value or one holding a bind parameter: `'[redacted]' \|\| coalesce(substr(x, 1, 0), '')`) |
| `last4` | `CASE WHEN length(x) <= 8 THEN '[redacted]' ELSE '****' \|\| substr(x, -4) END` (through a scalar subquery: `'[redacted]' \|\| substr(x, 1, 0)`) |
| `email` | `CASE WHEN length(x) = 0 THEN x WHEN instr(substr(x, 2), '@') > 0 THEN substr(x, 1, 1) \|\| '***' \|\| substr(x, instr(substr(x, 2), '@') + 1) ELSE substr(x, 1, 1) \|\| '***' END` |
| `hash` | **blocks**: core SQLite has no SHA-256 (it is a loadable extension). Tag the column `block`, or mask it `full`, `last4` or `email`. |

They return what the Postgres masks return for the same text (NULL stays NULL
except under `full`). Output names are kept as on Snowflake (an alias as written,
a bare column aliased with its own identifier); an unaliased expression over a
masked column, and `ORDER BY`, `GROUP BY` or `HAVING` naming a masked output (or
its position), **block**. `tests/sqlite_mask_equivalence.rs` runs every mask
through the `sqlite3` command-line shell when one is on `PATH` and compares the
values with the Postgres forms' expected outputs.

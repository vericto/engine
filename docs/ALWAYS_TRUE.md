# What counts as always-true

> Moved out of the README, which had grown to 1,365 lines. Linked from
> [README.md](../README.md).

Several rules turn on whether a `WHERE` clause actually filters anything.
VERICTO-003/030/042 treat an always-true `WHERE` as WHERE-less, VERICTO-090 looks
for one as an `OR` branch, and VERICTO-040 asks whether an `INSERT … SELECT`
source is bounded. All five share one predicate, so what it recognises is worth
stating precisely.

**A predicate qualifies only when constants prove it true for every row.** Most
forms are constant-only. Positive `IN` is the narrow exception: one matching
constant makes the OR true even if another item is a column or `NULL`.

| Form | Example |
|---|---|
| boolean / truthy literal | `WHERE TRUE`, `WHERE 1` |
| constant comparison | `1=1`, `2 > 1`, `-1 < 0`, `'a'='a'` |
| constant null / boolean test | `NULL IS NULL`, `1 IS NOT NULL`, `(1=1) IS TRUE`, `NULL IS UNKNOWN` |
| null-safe comparison | `1 IS DISTINCT FROM NULL`, `NULL IS NOT DISTINCT FROM NULL` |
| `IN` with a known match | `1 IN (1, 2)`, `1 IN (1, NULL)`, `1 IN (1, id)` |
| constant `BETWEEN` | `1 BETWEEN 0 AND 2` |
| constant `LIKE '%'` | `'x' LIKE '%'` |
| `NOT <always-false>` | `NOT FALSE`, `NOT 1=2` |
| `AND` of always-true, `OR` with any always-true | `1=1 AND 2>1` |

Plus one deliberate exception: the column self-comparison `id = id`, the canonical
trick for neutralising a `WHERE`, which has no legitimate use.

### Whole-table predicates (DELETE / UPDATE, since 5.1.0)

A `DELETE` or `UPDATE` `WHERE` can also keep every row through the statement's
own table. VERICTO-003/030/042 read these as always-true too (the
`ast_node_path` says `WhereClause = ALWAYS_TRUE`); VERICTO-090 and VERICTO-040
do not, since they have no target to compare with.

| Form | Example | Why every row |
|---|---|---|
| membership in the same table's unfiltered column | `DELETE FROM users WHERE id IN (SELECT id FROM users)`, `= ANY (…)` | every row is in its own table; a NULL `id` is not matched, as with `id = id` |
| `EXISTS` over the same table, unfiltered | `DELETE FROM users WHERE EXISTS (SELECT 1 FROM users)` | the table has a row whenever there is one to delete |
| a column's complementary `IS` tests | `WHERE email IS NOT NULL OR email IS NULL`, `flag IS TRUE OR flag IS NOT TRUE` | `IS` tests are two-valued: one of the pair holds for every row |
| `AND` of such operands, `OR` with any | `WHERE 1 = 1 AND id IN (SELECT id FROM users)` | |

It is decided only for a statement with one plain target and no other source:
no `USING` (`DELETE`), no `FROM` (`UPDATE`), no multi-table form, no `WITH`
of its own and not nested in a CTE (a CTE can shadow the table name). The
subquery must read the same table (same schema, same `ONLY` on PostgreSQL)
with nothing that drops rows: no `WHERE`, `GROUP BY`, `HAVING`, window,
`LIMIT` / `OFFSET` / `TOP` / `FETCH`, join, set operation, CTE, `DISTINCT ON`,
lock clause (`SKIP LOCKED`), sample, partition selection or time travel; the
`IN` side projects exactly the same column, unqualified or qualified by the
table's visible name, and an `EXISTS` projects only `*`, literals or columns
(a set-returning function can produce no row). Identifiers compare as the
dialect folds them: unquoted ones up to ASCII case (exactly on MySQL, whose
table names can be case-sensitive), quoted ones exactly, and a quoted name
never equals an unquoted one. So these stay real filters:

```sql
DELETE FROM users WHERE id IN (SELECT id FROM users WHERE banned)   -- filtered subquery
DELETE FROM users WHERE id IN (SELECT user_id FROM orders)          -- another table
DELETE FROM users WHERE id IN (SELECT manager_id FROM users)        -- another column
DELETE FROM users u WHERE id IN (SELECT id FROM users x WHERE x.id = u.id)  -- correlated
DELETE FROM users WHERE id NOT IN (SELECT id FROM users)            -- deletes nothing
DELETE FROM users WHERE a IS NULL OR b IS NOT NULL                  -- two columns
```

**SQLite** reads a text value as a number in a boolean context (its numeric
prefix: `'1abc'` is 1), so on SQLite a string literal with a non-zero numeric
prefix is always-true too (`WHERE '1abc'`, `OR '1'`), and so is a double-quoted
name spelling one (`WHERE "1"`), which SQLite reads as a string when no column
has that name. MySQL also treats numeric operands as booleans for `IS TRUE` /
`IS FALSE` (`1 IS TRUE`, `0 IS FALSE`). Numeric `IS` tests stay undecided on
the other sqlparser dialects; PostgreSQL rejects them as a type error.

**Oracle** treats an empty character value as `NULL`, so `'' IS NULL` is
always-true while `'' IS NOT NULL` is not. MySQL double-quoted values remain
undecided because the engine cannot observe whether `ANSI_QUOTES` makes `"id"`
a column rather than a string.

### What does not count, and why

A predicate that references a column is a real filter, even when it reads like a
tautology. SQL's three-valued logic is the reason — these drop every row where the
column is `NULL`:

```sql
WHERE id IS NOT NULL   -- filters: NULL rows are excluded
WHERE name LIKE '%'    -- filters: NULL names are excluded
WHERE id IN (1, 2)     -- filters, obviously
WHERE 1 IN (2, id)      -- no known match: the column can change the result
```

Reporting those would be a false positive on rules that reject live traffic, so
they are correct behaviour rather than gaps.

Constant predicates are read with the same three-valued logic: a predicate is
always-true only when it is *provably* true, and what the engine cannot decide
stays undecided through `NOT`:

```sql
WHERE NULL = NULL          -- NULL, not true: matches no row
WHERE NOT (NULL = 1)       -- NOT of NULL is NULL
WHERE NOT ('a' < 'b')      -- string order depends on the collation
WHERE 'a' <> 'A'           -- equal under case-insensitive collations
WHERE NOT (1 = '1')        -- how a number and a string compare is the dialect's call
WHERE ? = ?                -- bind parameters are values the engine does not see
```

Two string literals are decided equal when they are identical, and different
only when both are plain ASCII letters and digits that differ beyond case
(`'a' <> 'b'`). Numeric literals are compared as exact base-10 values rather
than binary floating point, so adjacent integers above 2^53 remain distinct.

One further case is a **deliberate false negative**, since over-reporting is the
dangerous direction for a blocking rule:

- **`NOT IN` is never treated as the negation of `IN`.** With a `NULL` in the list
  the predicate evaluates to `NULL`, not true: `1 NOT IN (2, NULL)` matches *no*
  rows. Only the positive form is decided.

Semantic tautologies over columns (`WHERE id = 1 OR id > 0`) are out of scope:
deciding them needs the column's domain, which a deterministic parser cannot know.

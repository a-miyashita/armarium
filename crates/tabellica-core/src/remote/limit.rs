//! Finds a top-level `LIMIT` or `FETCH FIRST` (spec 10, section 6), and plans the row limit.

use crate::model::{ParamType, ParamValue};
use sqlparser::ast::{Expr, LimitClause, Query, SetExpr, Statement, Value};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

#[derive(Debug, PartialEq)]
pub enum TopLimit {
    /// No top-level limit (also `LIMIT ALL`).
    None,
    /// `LIMIT n` or `FETCH FIRST n ROWS`.
    Rows(u64),
    /// A limit that is not a number literal (`LIMIT $1`, `LIMIT 10 * 2`, `FETCH … PERCENT`).
    NotLiteral,
    /// Not one statement that sqlparser understands, or not a query.
    Unknown(String),
}

pub fn top_level_limit(sql: &str) -> TopLimit {
    limit_with(sql, &[])
}

/// `top_level_limit` for SQL with the parameters `$1`, `$2`, …: `LIMIT $1` has a known value.
fn limit_with(sql: &str, params: &[ParamValue]) -> TopLimit {
    let stmts = match Parser::parse_sql(&PostgreSqlDialect {}, sql) {
        Ok(s) => s,
        Err(e) => return TopLimit::Unknown(e.to_string()),
    };
    match stmts.as_slice() {
        [Statement::Query(q)] => query_limit(q, params),
        [_] => TopLimit::Unknown("not a query".into()),
        _ => TopLimit::Unknown(format!("{} statements", stmts.len())),
    }
}

fn query_limit(q: &Query, params: &[ParamValue]) -> TopLimit {
    let literal = |e: &Expr| literal(e, params);
    let own = match (&q.limit_clause, &q.fetch) {
        (Some(LimitClause::LimitOffset { limit: Some(e), .. }), _) => Some(literal(e)),
        (Some(LimitClause::OffsetCommaLimit { limit, .. }), _) => Some(literal(limit)),
        // `PERCENT` is not a row count. `WITH TIES` returns more rows than the count: never cut it.
        (_, Some(f)) if f.percent || f.with_ties => Some(TopLimit::NotLiteral),
        (_, Some(f)) => Some(
            f.quantity
                .as_ref()
                .map(literal)
                .unwrap_or(TopLimit::Rows(1)),
        ),
        _ => None,
    };
    let inner = match q.body.as_ref() {
        // `(SELECT … LIMIT 5)`: the parenthesized query is the whole result.
        SetExpr::Query(inner) => Some(query_limit(inner, params)),
        _ => None,
    };
    match (own, inner) {
        (Some(TopLimit::Rows(a)), Some(TopLimit::Rows(b))) => TopLimit::Rows(a.min(b)),
        (Some(x), _) => x,
        (None, Some(x)) => x,
        (None, None) => TopLimit::None,
    }
}

fn literal(e: &Expr, params: &[ParamValue]) -> TopLimit {
    match e {
        Expr::Value(v) => match &v.value {
            Value::Number(n, _) => n
                .parse()
                .map(TopLimit::Rows)
                .unwrap_or(TopLimit::NotLiteral),
            Value::Null => TopLimit::None, // `LIMIT NULL` is `LIMIT ALL`
            Value::Placeholder(p) => p
                .strip_prefix('$')
                .and_then(|n| n.parse::<usize>().ok()?.checked_sub(1))
                .and_then(|i| params.get(i))
                .filter(|p| p.param_type == ParamType::Integer)
                .and_then(|p| p.value.parse().ok())
                .map(TopLimit::Rows)
                .unwrap_or(TopLimit::NotLiteral),
            _ => TopLimit::NotLiteral,
        },
        Expr::Nested(inner) => literal(inner, params),
        _ => TopLimit::NotLiteral,
    }
}

/// True if the query has a top-level `ORDER BY` and no limit: the server sorts all rows first.
pub fn sorts_without_limit(sql: &str) -> bool {
    match Parser::parse_sql(&PostgreSqlDialect {}, sql).as_deref() {
        Ok([Statement::Query(q)]) => q.order_by.is_some() && query_limit(q, &[]) == TopLimit::None,
        _ => false,
    }
}

/// The query without its top-level limit, for "Extract all rows" and "Count rows". An `OFFSET` stays.
///
/// The result is a new text from the syntax tree. Tabellica parses it again, so that an error of the
/// printer cannot change the meaning. `None`: Tabellica does not understand the query.
pub fn without_limit(sql: &str) -> Option<String> {
    let dialect = PostgreSqlDialect {};
    let mut stmts = Parser::parse_sql(&dialect, sql).ok()?;
    let [Statement::Query(q)] = stmts.as_mut_slice() else {
        return None;
    };
    if query_limit(q, &[]) == TopLimit::None {
        return Some(sql.to_string());
    }
    remove_limit(q);
    let text = stmts[0].to_string();
    (Parser::parse_sql(&dialect, &text).ok()? == stmts).then_some(text)
}

fn remove_limit(q: &mut Query) {
    q.fetch = None;
    match &mut q.limit_clause {
        Some(LimitClause::LimitOffset { limit, offset, .. }) => {
            *limit = None;
            if offset.is_none() {
                q.limit_clause = None;
            }
        }
        // `LIMIT 10, 20` is not PostgreSQL. The server refuses it.
        Some(LimitClause::OffsetCommaLimit { .. }) | None => {}
    }
    if let SetExpr::Query(inner) = q.body.as_mut() {
        remove_limit(inner);
    }
}

/// How many rows to read, and how to decide "truncated".
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub struct Plan {
    /// Keep at most this many rows. `None`: all rows.
    keep: Option<u64>,
    /// The SQL has its own limit: the server stops, and `rows == keep` means "truncated".
    /// Otherwise Tabellica reads `keep + 1` rows, and a row after `keep` means "truncated".
    sql_limit: bool,
}

impl Plan {
    /// The number of rows for the next fetch after `rows` rows. 0: stop.
    pub fn next_fetch(&self, rows: u64, batch: u64) -> u64 {
        match self.keep {
            None => batch,
            Some(k) => k
                .saturating_add(!self.sql_limit as u64)
                .saturating_sub(rows)
                .min(batch),
        }
    }

    /// How many more rows Tabellica keeps after `rows` rows.
    pub fn room(&self, rows: u64) -> u64 {
        self.keep.unwrap_or(u64::MAX).saturating_sub(rows)
    }

    /// The result has as many rows as the limit in the SQL, so more rows can exist.
    pub fn reached_sql_limit(&self, rows: u64) -> bool {
        self.sql_limit && rows > 0 && self.keep == Some(rows)
    }
}

/// `default`: the limit of the console or the cell (`None`: no limit).
pub fn plan(sql: &str, default: Option<u64>) -> Plan {
    match top_level_limit(sql) {
        TopLimit::Rows(n) => Plan {
            keep: Some(n),
            sql_limit: true,
        },
        // Not known: the default limit protects the client. A larger `LIMIT $1` is cut at the default.
        _ => Plan {
            keep: default,
            sql_limit: false,
        },
    }
}

/// The plan for a workbook cell. `sql` has the parameters `$1`, `$2`, …. The user wrote `limit` for this
/// cell, so it applies also to SQL with a larger limit of its own.
pub fn cell_plan(sql: &str, params: &[ParamValue], limit: Option<u64>) -> Plan {
    match limit_with(sql, params) {
        TopLimit::Rows(n) if limit.is_none_or(|l| n <= l) => Plan {
            keep: Some(n),
            sql_limit: true,
        },
        _ => Plan {
            keep: limit,
            sql_limit: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TopLimit::*;

    #[test]
    fn detects_top_level_limits() {
        assert_eq!(top_level_limit("SELECT * FROM t"), None);
        assert_eq!(top_level_limit("SELECT * FROM t LIMIT 50"), Rows(50));
        assert_eq!(
            top_level_limit("SELECT * FROM t LIMIT 50 OFFSET 10"),
            Rows(50)
        );
        assert_eq!(
            top_level_limit("SELECT * FROM t OFFSET 10 LIMIT 50;"),
            Rows(50)
        );
        assert_eq!(top_level_limit("SELECT * FROM t LIMIT ALL"), None);
        assert_eq!(
            top_level_limit("SELECT * FROM t FETCH FIRST 7 ROWS ONLY"),
            Rows(7)
        );
        assert_eq!(
            top_level_limit("SELECT * FROM t FETCH NEXT ROW ONLY"),
            Rows(1)
        );
        assert_eq!(
            top_level_limit("SELECT * FROM t ORDER BY a FETCH FIRST 3 ROWS WITH TIES"),
            NotLiteral
        );
        assert_eq!(top_level_limit("SELECT * FROM t LIMIT $1"), NotLiteral);
        assert_eq!(top_level_limit("SELECT * FROM t LIMIT 10 * 2"), NotLiteral);
        assert_eq!(top_level_limit("(SELECT * FROM t LIMIT 5)"), Rows(5));
    }

    #[test]
    fn ignores_inner_limits() {
        assert_eq!(
            top_level_limit("SELECT * FROM (SELECT * FROM t LIMIT 5) s"),
            None
        );
        assert_eq!(
            top_level_limit("WITH x AS (SELECT * FROM t LIMIT 5) SELECT * FROM x"),
            None
        );
        assert_eq!(
            top_level_limit("SELECT a FROM t WHERE a IN (SELECT a FROM u LIMIT 1)"),
            None
        );
        assert_eq!(
            top_level_limit("SELECT * FROM t UNION ALL (SELECT * FROM u LIMIT 5)"),
            None
        );
        assert_eq!(
            top_level_limit("SELECT * FROM t UNION ALL SELECT * FROM u LIMIT 5"),
            Rows(5)
        );
        assert_eq!(
            top_level_limit("WITH x AS (SELECT 1) SELECT * FROM x LIMIT 9"),
            Rows(9)
        );
    }

    #[test]
    fn postgres_syntax() {
        assert_eq!(
            top_level_limit("SELECT ordered_at::date, $1::int FROM t LIMIT 10"),
            Rows(10)
        );
        assert_eq!(
            top_level_limit("SELECT DISTINCT ON (a) a, b FROM t ORDER BY a, b DESC LIMIT 3"),
            Rows(3)
        );
        assert_eq!(
            top_level_limit("SELECT x FROM t, LATERAL (SELECT 1) l LIMIT 4"),
            Rows(4)
        );
        assert_eq!(
            top_level_limit("SELECT j->>'a', j #> '{a,b}' FROM t LIMIT 2"),
            Rows(2)
        );
        assert_eq!(
            top_level_limit("SELECT * FROM t WHERE r @> '[1,2)'::int4range LIMIT 2"),
            Rows(2)
        );
        // sqlparser 0.64 does not parse `TABLE t`. The default limit then applies (safe).
        assert!(matches!(top_level_limit("TABLE t LIMIT 3"), Unknown(_)));
    }

    #[test]
    fn parses_common_postgres_forms() {
        let forms = [
            "SELECT * FROM t WHERE a = ANY($1) LIMIT 1",
            "SELECT x, n FROM generate_series(1,3) WITH ORDINALITY AS g(x, n) LIMIT 1",
            "SELECT * FROM t TABLESAMPLE SYSTEM (1) LIMIT 1",
            "SELECT a, count(*) FROM t GROUP BY ROLLUP (a) LIMIT 1",
            "SELECT a, count(*) FROM t GROUP BY GROUPING SETS ((a), ()) LIMIT 1",
            "SELECT 'x' COLLATE \"C\" LIMIT 1",
            "SELECT sum(a) OVER w FROM t WINDOW w AS (PARTITION BY b) LIMIT 1",
            "SELECT ARRAY(SELECT 1) LIMIT 1",
            "SELECT (j->'a')::int, j->>'b', j #>> '{a,b}', j @> '{}'::jsonb, j ? 'k' FROM t LIMIT 1",
            "SELECT * FROM ONLY t LIMIT 1",
            "SELECT ts AT TIME ZONE 'UTC' FROM t LIMIT 1",
            "SELECT INTERVAL '1 day', now() - interval '3 hours' LIMIT 1",
            "SELECT ROW(1, 2), (1, 2) LIMIT 1",
            "SELECT * FROM t FOR SHARE LIMIT 1",
            "SELECT count(*) FILTER (WHERE a > 1) FROM t LIMIT 1",
            "SELECT percentile_cont(0.5) WITHIN GROUP (ORDER BY a) FROM t LIMIT 1",
            "SELECT DISTINCT ON (a) * FROM t ORDER BY a, b LIMIT 1",
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 5) SELECT * FROM r LIMIT 1",
            "WITH m AS MATERIALIZED (SELECT 1) SELECT * FROM m LIMIT 1",
            "SELECT a ILIKE 'x%', a ~* '^x', a SIMILAR TO 'x' FROM t LIMIT 1",
            "SELECT * FROM t1 NATURAL FULL JOIN t2 LIMIT 1",
            "SELECT EXTRACT(epoch FROM ts), date_trunc('month', ts) FROM t LIMIT 1",
            "SELECT * FROM jsonb_to_recordset('[]') AS x(a int, b text) LIMIT 1",
            "SELECT a::numeric(10, 2), b::timestamptz(3), c::text[] FROM t LIMIT 1",
            "SELECT $q$it's$q$ LIMIT 1",
            "SELECT E'a\\nb', U&'d\\0061t' LIMIT 1",
            "SELECT a IS DISTINCT FROM b FROM t LIMIT 1",
            "SELECT * FROM t WHERE (a, b) IN (SELECT 1, 2) LIMIT 1",
            "SELECT * FROM t1 JOIN LATERAL (SELECT * FROM t2 WHERE t2.id = t1.id LIMIT 1) x ON true LIMIT 1",
            "VALUES (1), (2) LIMIT 1",
            "SELECT * FROM t OFFSET 5 ROWS FETCH FIRST 1 ROW ONLY",
            "SELECT 1 LIMIT 1 -- trailing comment",
            "/* leading */ SELECT 1 LIMIT 1;",
        ];
        for f in forms {
            assert_eq!(top_level_limit(f), Rows(1), "{f}");
        }
    }

    #[test]
    fn finds_a_sort_without_limit() {
        assert!(sorts_without_limit("SELECT * FROM t ORDER BY a"));
        assert!(!sorts_without_limit("SELECT * FROM t ORDER BY a LIMIT 5"));
        assert!(!sorts_without_limit(
            "SELECT * FROM (SELECT * FROM t ORDER BY a) s"
        ));
        assert!(!sorts_without_limit("not sql"));
    }

    #[test]
    fn removes_the_top_level_limit() {
        let check = |sql: &str, want: &str| {
            assert_eq!(without_limit(sql).as_deref(), Some(want), "{sql}");
        };
        check(
            "SELECT * FROM public.orders LIMIT 1000;",
            "SELECT * FROM public.orders",
        );
        check(
            "SELECT a FROM (SELECT a FROM t LIMIT 5) s ORDER BY a OFFSET 3 LIMIT 9",
            "SELECT a FROM (SELECT a FROM t LIMIT 5) s ORDER BY a OFFSET 3",
        );
        check("SELECT a FROM t FETCH FIRST 7 ROWS ONLY", "SELECT a FROM t");
        check("(SELECT a FROM t LIMIT 5)", "(SELECT a FROM t)");
        // Without a limit, the text stays.
        check("SELECT a -- x\nFROM t", "SELECT a -- x\nFROM t");
        assert_eq!(without_limit("not sql"), Option::None);
    }

    #[test]
    fn plans_for_workbook_cells() {
        let n = |value: &str| {
            vec![ParamValue {
                name: "n".into(),
                param_type: ParamType::Integer,
                value: value.into(),
            }]
        };
        let sql = "SELECT * FROM t LIMIT $1";
        let keep = |keep, sql_limit| Plan { keep, sql_limit };
        assert_eq!(cell_plan(sql, &n("50"), Option::None), keep(Some(50), true));
        assert_eq!(cell_plan(sql, &n("50"), Some(80)), keep(Some(50), true));
        assert_eq!(cell_plan(sql, &n("50"), Some(20)), keep(Some(20), false));
        assert_eq!(cell_plan("SELECT 1", &[], Some(20)), keep(Some(20), false));
        assert_eq!(
            cell_plan("SELECT 1", &[], Option::None),
            keep(Option::None, false)
        );
    }

    #[test]
    fn removes_a_limit_with_a_parameter() {
        assert_eq!(
            without_limit("SELECT a FROM t WHERE b >= :d AND c = :n::int LIMIT :n").as_deref(),
            Some("SELECT a FROM t WHERE b >= :d AND c = :n::INT")
        );
    }

    #[test]
    fn unknown_input() {
        assert!(matches!(top_level_limit("SELECT 1; SELECT 2"), Unknown(_)));
        assert!(matches!(top_level_limit("DELETE FROM t"), Unknown(_)));
        let p = plan("SELECT * FROM t LIMIT $1", Some(1000));
        assert_eq!(
            p,
            Plan {
                keep: Some(1000),
                sql_limit: false
            }
        );
        let p = plan("SELECT * FROM t LIMIT 5000", Some(1000));
        assert_eq!(
            p,
            Plan {
                keep: Some(5000),
                sql_limit: true
            }
        );
    }
}

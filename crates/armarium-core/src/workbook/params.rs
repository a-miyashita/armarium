//! Workbook parameters (11. Workbooks, section 4).
//!
//! A small lexer finds `:name` in SQL. It does not parse SQL. It skips string literals, quoted
//! identifiers, comments, and the operators `::` and `:=`.

use crate::error::{CoreError, Result};
use crate::model::{CellValue, ParamType, ParamValue};
use std::ops::Range;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    Sqlite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token {
    /// `:name`, with the colon.
    Param,
    /// A plain string literal `'…'`.
    Text,
    /// An integer literal.
    Integer,
    /// An identifier or a keyword.
    Word,
    Other,
}

fn is_word_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || c >= 0x80
}

fn is_word(c: u8) -> bool {
    is_word_start(c) || c.is_ascii_digit() || c == b'$'
}

fn is_name(c: u8) -> bool {
    is_word_start(c) || c.is_ascii_digit()
}

fn invalid(msg: impl Into<String>) -> CoreError {
    CoreError::InvalidArgument(msg.into())
}

/// True if `name` can be a parameter: a letter or `_`, then letters, digits, or `_`.
pub fn is_param_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.first().is_some_and(|c| is_word_start(*c))
        && b.iter().all(|c| is_name(*c))
        && name.chars().all(|c| c == '_' || c.is_alphanumeric())
}

/// Returns the index after the closing quote.
fn skip_quoted(b: &[u8], start: usize, close: u8, backslash: bool) -> Option<usize> {
    let mut i = start + 1;
    while i < b.len() {
        if backslash && b[i] == b'\\' {
            i += 2;
        } else if b[i] != close {
            i += 1;
        } else if close != b']' && b.get(i + 1) == Some(&close) {
            i += 2;
        } else {
            return Some(i + 1);
        }
    }
    None
}

fn skip_comment(b: &[u8], start: usize, nested: bool) -> Option<usize> {
    let (mut i, mut depth) = (start + 2, 1);
    while i + 1 < b.len() {
        match &b[i..i + 2] {
            b"*/" => {
                depth -= 1;
                i += 2;
                if depth == 0 {
                    return Some(i);
                }
            }
            b"/*" if nested => {
                depth += 1;
                i += 2;
            }
            _ => i += 1,
        }
    }
    None
}

/// Splits SQL into the tokens that matter for parameters. Skips spaces and comments.
fn tokens(sql: &str, dialect: Dialect) -> Result<Vec<(Token, Range<usize>)>> {
    let b = sql.as_bytes();
    let pg = dialect == Dialect::Postgres;
    let open = |what: &str| invalid(format!("the SQL has a {what} without an end"));
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let next = b.get(i + 1).copied();
        let token = match b[i] {
            c if c.is_ascii_whitespace() => {
                i += 1;
                continue;
            }
            b'-' if next == Some(b'-') => {
                i = sql[i..].find('\n').map_or(b.len(), |p| i + p + 1);
                continue;
            }
            b'/' if next == Some(b'*') => {
                i = match skip_comment(b, i, pg) {
                    Some(end) => end,
                    // SQLite accepts a comment without an end at the end of the text.
                    None if !pg => b.len(),
                    None => return Err(open("comment")),
                };
                continue;
            }
            b'\'' => {
                i = skip_quoted(b, i, b'\'', false).ok_or_else(|| open("string"))?;
                Token::Text
            }
            b'"' => {
                i = skip_quoted(b, i, b'"', false).ok_or_else(|| open("quoted name"))?;
                Token::Other
            }
            c @ (b'`' | b'[') if !pg => {
                let close = if c == b'[' { b']' } else { c };
                i = skip_quoted(b, i, close, false).ok_or_else(|| open("quoted name"))?;
                Token::Other
            }
            b'$' if next.is_some_and(|c| c.is_ascii_digit()) => {
                return Err(invalid("use :name for a parameter, not $1"));
            }
            b'$' if pg => {
                // A dollar quote `$tag$ … $tag$`.
                let end = (i + 1..b.len()).find(|&j| !is_name(b[j]));
                i = match end {
                    Some(j) if b[j] == b'$' => {
                        let tag = &sql[i..=j];
                        let body = j + 1;
                        let len = sql[body..].find(tag).ok_or_else(|| open("string"))?;
                        body + len + tag.len()
                    }
                    _ => i + 1,
                };
                Token::Other
            }
            b'?' | b'@' | b'$' if !pg => {
                return Err(invalid(format!(
                    "use :name for a parameter, not {}",
                    b[i] as char
                )));
            }
            b':' if matches!(next, Some(b':' | b'=')) => {
                i += 2;
                Token::Other
            }
            b':' if next.is_some_and(is_word_start) => {
                i += 1;
                while i < b.len() && is_name(b[i]) {
                    i += 1;
                }
                Token::Param
            }
            c if is_word_start(c) => {
                while i < b.len() && is_word(b[i]) {
                    i += 1;
                }
                let word = &sql[start..i];
                // E'…' has backslash escapes. U&'…', B'…', X'…', and N'…' are not plain text either.
                let prefix = word.len() == 1 && b.get(i) == Some(&b'\'');
                let unicode = word.eq_ignore_ascii_case("u") && b[i..].starts_with(b"&'");
                if prefix || (pg && unicode) {
                    let escape = pg && word.eq_ignore_ascii_case("e");
                    let quote = i + usize::from(!prefix);
                    i = skip_quoted(b, quote, b'\'', escape).ok_or_else(|| open("string"))?;
                    Token::Other
                } else {
                    Token::Word
                }
            }
            c if c.is_ascii_digit() => {
                while i < b.len() && (is_word(b[i]) || b[i] == b'.') {
                    i += 1;
                }
                match b[start..i].iter().all(u8::is_ascii_digit) {
                    true => Token::Integer,
                    false => Token::Other,
                }
            }
            _ => {
                i += 1;
                Token::Other
            }
        };
        out.push((token, start..i));
    }
    Ok(out)
}

/// The parameter names that the SQL uses, each one time, in the order of their first use.
pub fn used(sql: &str, dialect: Dialect) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for (_, r) in tokens(sql, dialect)?
        .into_iter()
        .filter(|(t, _)| *t == Token::Param)
    {
        let name = &sql[r.start + 1..r.end];
        if !out.iter().any(|n| n == name) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

/// SQL with `$1`, `$2`, … for PostgreSQL.
#[derive(Debug, Clone, PartialEq)]
pub struct Positional {
    pub sql: String,
    /// The values of `$1`, `$2`, …
    pub values: Vec<ParamValue>,
    /// For each replaced parameter, in characters: the end in `sql`, and how much longer the original is.
    shifts: Vec<(usize, isize)>,
}

impl Positional {
    /// SQL without parameters. The text does not change.
    pub fn plain(sql: &str) -> Positional {
        Positional {
            sql: sql.to_string(),
            values: Vec::new(),
            shifts: Vec::new(),
        }
    }

    /// Converts `:name` to `$n`. The same name gets the same number.
    pub fn new(sql: &str, params: &[ParamValue]) -> Result<Positional> {
        let mut out = Positional::plain("");
        let mut copied = 0;
        for (_, r) in tokens(sql, Dialect::Postgres)?
            .into_iter()
            .filter(|(t, _)| *t == Token::Param)
        {
            let name = &sql[r.start + 1..r.end];
            let n = match out.values.iter().position(|v| v.name == name) {
                Some(i) => i + 1,
                None => {
                    let v = params.iter().find(|p| p.name == name);
                    out.values
                        .push(v.ok_or_else(|| not_declared(name))?.clone());
                    out.values.len()
                }
            };
            let placeholder = format!("${n}");
            out.sql.push_str(&sql[copied..r.start]);
            out.sql.push_str(&placeholder);
            copied = r.end;
            let longer = sql[r].chars().count() as isize - placeholder.len() as isize;
            out.shifts.push((out.sql.chars().count(), longer));
        }
        out.sql.push_str(&sql[copied..]);
        Ok(out)
    }

    /// Changes a position in `sql` (a character, from 1) to the position in the original text.
    pub fn original_position(&self, position: u32) -> u32 {
        let shift: isize = self
            .shifts
            .iter()
            .take_while(|(end, _)| *end < position as usize)
            .map(|(_, longer)| longer)
            .sum();
        (position as isize + shift).max(1) as u32
    }
}

pub fn not_declared(name: &str) -> CoreError {
    invalid(format!("the parameter :{name} is not declared"))
}

/// Checks a value and converts it for SQLite.
pub fn sqlite_value(p: &ParamValue) -> Result<CellValue> {
    check(p)?;
    Ok(match p.param_type {
        ParamType::Integer => CellValue::Integer(p.value.parse().unwrap_or_default()),
        ParamType::Date | ParamType::Text => CellValue::Text(p.value.clone()),
    })
}

/// Parses a date in the form YYYY-MM-DD.
pub fn parse_date(value: &str) -> Option<chrono::NaiveDate> {
    // chrono also accepts `2026-1-5`. SQLite compares dates as text, so the form must be exact.
    let exact = value.len() == 10;
    chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .ok()
        .filter(|_| exact)
}

/// Checks that the value agrees with the type of the parameter.
pub fn check(p: &ParamValue) -> Result<()> {
    let (ok, want) = match p.param_type {
        ParamType::Text => (true, ""),
        ParamType::Integer => (p.value.parse::<i64>().is_ok(), "an integer"),
        ParamType::Date => (parse_date(&p.value).is_some(), "a date (YYYY-MM-DD)"),
    };
    match ok {
        true => Ok(()),
        false => Err(invalid(format!(
            "the value '{}' of the parameter :{} is not {want}",
            p.value, p.name
        ))),
    }
}

/// Replaces `{:name}` in an output path.
pub fn fill_path(path: &str, params: &[ParamValue]) -> Result<String> {
    let mut out = String::new();
    let mut rest = path;
    while let Some(start) = rest.find("{:") {
        let Some(len) = rest[start..].find('}') else {
            break;
        };
        let name = &rest[start + 2..start + len];
        let p = params.iter().find(|p| p.name == name);
        let p = p.ok_or_else(|| not_declared(name))?;
        // A value must stay a part of one file name. `..\` in a value could select another folder.
        let bad = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
        if p.value.contains(bad) {
            return Err(invalid(format!(
                "the value '{}' of the parameter :{name} cannot be in a file name",
                p.value
            )));
        }
        check(p)?;
        out.push_str(&rest[..start]);
        out.push_str(&p.value);
        rest = &rest[start + len + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

/// The parameter names in an output path.
pub fn used_in_path(path: &str) -> Vec<String> {
    path.split("{:")
        .skip(1)
        .filter_map(|s| s.split_once('}'))
        .map(|(name, _)| name.to_string())
        .collect()
}

/// A literal in SQL that is equal to the value of a parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiteralMatch {
    pub range: Range<usize>,
    pub param: String,
}

/// Finds the literals that are equal to a parameter value (11. Workbooks, section 6).
pub fn matching_literals(sql: &str, params: &[ParamValue]) -> Vec<LiteralMatch> {
    let Ok(tokens) = tokens(sql, Dialect::Postgres) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, (token, range)) in tokens.iter().enumerate() {
        let before = i.checked_sub(1).map(|j| &tokens[j]);
        let word = before
            .filter(|(t, _)| *t == Token::Word)
            .map(|(_, r)| sql[r.clone()].to_ascii_lowercase());
        let mut range = range.clone();
        let find = |types: &[ParamType], value: &str| {
            let p = params
                .iter()
                .find(|p| types.contains(&p.param_type) && p.value == value)?;
            Some(p.name.clone())
        };
        let param = match token {
            Token::Integer => find(&[ParamType::Integer], &sql[range.clone()]),
            Token::Text => {
                let value = sql[range.start + 1..range.end - 1].replace("''", "'");
                match word.as_deref() {
                    // `DATE '2026-11-01'`: the parameter replaces the type name too.
                    Some("date") => {
                        range.start = before.map_or(range.start, |(_, r)| r.start);
                        find(&[ParamType::Date], &value)
                    }
                    // `INTERVAL '1 day'` needs a literal.
                    Some("time" | "timestamp" | "timestamptz" | "timetz" | "interval" | "zone") => {
                        None
                    }
                    _ => find(&[ParamType::Date, ParamType::Text], &value),
                }
            }
            _ => None,
        };
        // An empty text value would match every ''.
        if let Some(param) = param.filter(|_| range.len() > 2 || *token == Token::Integer) {
            out.push(LiteralMatch { range, param });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(name: &str, param_type: ParamType, value: &str) -> ParamValue {
        ParamValue {
            name: name.into(),
            param_type,
            value: value.into(),
        }
    }

    fn params() -> Vec<ParamValue> {
        vec![
            p("month_start", ParamType::Date, "2026-11-01"),
            p("month_end", ParamType::Date, "2026-12-01"),
            p("n", ParamType::Integer, "42"),
            p("名前", ParamType::Text, "x"),
        ]
    }

    fn conv(sql: &str) -> String {
        Positional::new(sql, &params()).unwrap().sql
    }

    #[test]
    fn the_same_name_gets_the_same_number() {
        let r = Positional::new(
            "SELECT * FROM t WHERE a >= :month_start AND a < :month_end OR b = :month_start",
            &params(),
        )
        .unwrap();
        assert_eq!(r.sql, "SELECT * FROM t WHERE a >= $1 AND a < $2 OR b = $1");
        let names: Vec<&str> = r.values.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["month_start", "month_end"]);
    }

    #[test]
    fn skips_casts_literals_identifiers_and_comments() {
        for (sql, want) in [
            ("SELECT :n::int, x::date", "SELECT $1::int, x::date"),
            ("SELECT ':n', 'it''s :n', :n", "SELECT ':n', 'it''s :n', $1"),
            (r"SELECT E'a\':n', :n", r"SELECT E'a\':n', $1"),
            (r"SELECT U&'a:n', :n", r"SELECT U&'a:n', $1"),
            (r"SELECT 'a\', :n", r"SELECT 'a\', $1"),
            (
                r#"SELECT ":n" FROM "a""b:n" WHERE c = :n"#,
                r#"SELECT ":n" FROM "a""b:n" WHERE c = $1"#,
            ),
            ("SELECT 1 -- :n\n, :n", "SELECT 1 -- :n\n, $1"),
            (
                "SELECT /* :n /* :n */ :n */ :n",
                "SELECT /* :n /* :n */ :n */ $1",
            ),
            (
                "SELECT $$:n$$, $q$ it's :n $q$, :n",
                "SELECT $$:n$$, $q$ it's :n $q$, $1",
            ),
            ("SELECT f(a := 1), :n", "SELECT f(a := 1), $1"),
            ("SELECT a$b, a$1, :n", "SELECT a$b, a$1, $1"),
            ("SELECT :名前", "SELECT $1"),
            ("SELECT arr[1:2], arr[n : n]", "SELECT arr[1:2], arr[n : n]"),
        ] {
            assert_eq!(conv(sql), want);
        }
    }

    #[test]
    fn refuses_unknown_parameters_and_open_text() {
        let err = |sql: &str| Positional::new(sql, &params()).unwrap_err().to_string();
        assert!(err("SELECT :x").contains(":x is not declared"));
        assert!(err("SELECT arr[lo:hi]").contains(":hi"));
        assert!(err("SELECT $1").contains(":name"));
        assert!(err("SELECT 'abc").contains("string"));
        assert!(err("SELECT /* abc").contains("comment"));
    }

    #[test]
    fn positions_go_back_to_the_original_text() {
        let sql = "SELECT '日本', :month_start, :n, nope FROM t";
        let r = Positional::new(sql, &params()).unwrap();
        let at = |s: &str, what: &str| s[..s.find(what).unwrap()].chars().count() as u32 + 1;
        for what in ["SELECT", "nope", "FROM"] {
            assert_eq!(r.original_position(at(&r.sql, what)), at(sql, what));
        }
        assert_eq!(r.original_position(at(&r.sql, "$2")), at(sql, ":n,"));
    }

    #[test]
    fn sqlite_has_other_quotes() {
        let names = |sql| used(sql, Dialect::Sqlite).unwrap();
        assert_eq!(names("SELECT [:a], `:b`, \":c\", ':d', :e, :e"), ["e"]);
        assert_eq!(names(r"SELECT E'\' || :a"), ["a"]);
        assert_eq!(names("SELECT /* /* */ :a"), ["a"]);
        assert!(used("SELECT ?1", Dialect::Sqlite).is_err());
        assert!(used("SELECT @a", Dialect::Sqlite).is_err());
        assert!(used("SELECT $a", Dialect::Sqlite).is_err());
        // PostgreSQL has these operators.
        assert!(used("SELECT a @> b, j ? 'k'", Dialect::Postgres)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn checks_values() {
        for (t, v, ok) in [
            (ParamType::Date, "2026-11-01", true),
            (ParamType::Date, "2026-11-31", false),
            (ParamType::Date, "2026-1-5", false),
            (ParamType::Date, "", false),
            (ParamType::Integer, "-3", true),
            (ParamType::Integer, "3.5", false),
            (ParamType::Text, "", true),
        ] {
            assert_eq!(check(&p("a", t, v)).is_ok(), ok, "{v}");
        }
    }

    #[test]
    fn fills_paths() {
        let ps = [
            p("m", ParamType::Text, "2026-11"),
            p("bad", ParamType::Text, "../x"),
        ];
        assert_eq!(
            fill_path("out/r_{:m}_{:m}.csv", &ps).unwrap(),
            "out/r_2026-11_2026-11.csv"
        );
        assert!(fill_path("{:bad}.csv", &ps).is_err());
        assert!(fill_path("{:none}.csv", &ps).is_err());
        assert_eq!(used_in_path("a{:m}b{:x}.csv"), ["m", "x"]);
    }

    #[test]
    fn finds_literals() {
        let sql = "SELECT 'x', 42, 420, 4.2, DATE '2026-11-01', INTERVAL '2026-11-01', E'x' \
                   FROM t WHERE d < '2026-12-01' -- '2026-12-01'";
        let found: Vec<(String, String)> = matching_literals(sql, &params())
            .into_iter()
            .map(|m| (sql[m.range].to_string(), m.param))
            .collect();
        let want = [
            ("'x'", "名前"),
            ("42", "n"),
            ("DATE '2026-11-01'", "month_start"),
            ("'2026-12-01'", "month_end"),
        ];
        assert_eq!(
            found,
            want.map(|(a, b)| (a.to_string(), b.to_string())).to_vec()
        );
    }
}

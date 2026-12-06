//! Workbook parameters: `:name` → `$n` for PostgreSQL (spec 11, section 4).
//!
//! A small lexer. It does not parse SQL. It skips:
//! - string literals `'…'` (with `''`), escape strings `E'…'` (with `\'`), `U&'…'`
//! - dollar-quoted strings `$$…$$` and `$tag$…$tag$`
//! - quoted identifiers `"…"` (with `""`)
//! - line comments `--` and nested block comments `/* … */`
//! - the cast operator `::` (`x::date`) and `:=` (named arguments)

#[derive(Debug, PartialEq)]
pub enum ParamError {
    /// `:name` is not a declared parameter.
    Undeclared(String),
    /// The SQL already has `$1` placeholders.
    Positional,
    /// A literal, an identifier, or a comment has no end.
    Unterminated(&'static str),
}

/// Returns the SQL with `$n` and the parameter names in the order of `$1`, `$2`, ….
/// The same name gets the same number.
pub fn to_positional(sql: &str, declared: &[&str]) -> Result<(String, Vec<String>), ParamError> {
    let b = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut order: Vec<String> = Vec::new();
    let mut i = 0;
    let mut copied = 0;
    let is_ident_start = |c: u8| c.is_ascii_alphabetic() || c == b'_' || c >= 0x80;
    let is_ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'$' || c >= 0x80;
    while i < b.len() {
        let c = b[i];
        match c {
            b'\'' => {
                // E'…' and e'…' allow backslash escapes.
                let escape = i > 0
                    && matches!(b[i - 1], b'E' | b'e')
                    && (i < 2 || !is_ident(b[i - 2]));
                i = skip_quoted(b, i, b'\'', escape).ok_or(ParamError::Unterminated("string literal"))?;
            }
            b'"' => {
                i = skip_quoted(b, i, b'"', false).ok_or(ParamError::Unterminated("quoted identifier"))?;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                i = sql[i..].find('\n').map(|p| i + p + 1).unwrap_or(b.len());
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                let mut depth = 0;
                loop {
                    if i + 1 >= b.len() {
                        return Err(ParamError::Unterminated("block comment"));
                    }
                    if b[i] == b'/' && b[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if b[i] == b'*' && b[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
            }
            b'$' => {
                if b.get(i + 1).is_some_and(|d| d.is_ascii_digit()) && (i == 0 || !is_ident(b[i - 1])) {
                    return Err(ParamError::Positional);
                }
                // A dollar quote `$tag$`. The tag cannot start with a digit. `a$b` is an identifier.
                let tag_end = (i + 1..b.len()).find(|&j| !is_ident(b[j]) || b[j] == b'$');
                match tag_end {
                    Some(j) if b[j] == b'$' && (i == 0 || !is_ident(b[i - 1])) => {
                        let tag = &sql[i..=j];
                        let body = j + 1;
                        let end = sql[body..].find(tag).ok_or(ParamError::Unterminated("dollar-quoted string"))?;
                        i = body + end + tag.len();
                    }
                    _ => i += 1,
                }
            }
            b':' => {
                let next = b.get(i + 1).copied();
                if next == Some(b':') || next == Some(b'=') {
                    i += 2;
                } else if next.is_some_and(is_ident_start) && (i == 0 || b[i - 1] != b':') {
                    let start = i + 1;
                    let mut j = start;
                    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_' || b[j] >= 0x80) {
                        j += 1;
                    }
                    let name = &sql[start..j];
                    if !declared.contains(&name) {
                        return Err(ParamError::Undeclared(name.into()));
                    }
                    let n = match order.iter().position(|o| o == name) {
                        Some(p) => p + 1,
                        None => {
                            order.push(name.into());
                            order.len()
                        }
                    };
                    out.push_str(&sql[copied..i]);
                    out.push('$');
                    out.push_str(&n.to_string());
                    copied = j;
                    i = j;
                } else {
                    i += 1;
                }
            }
            _ if is_ident(c) => {
                // Skip a whole identifier or keyword, so that `a$1` and `E'` are seen correctly.
                while i < b.len() && is_ident(b[i]) {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    out.push_str(&sql[copied..]);
    Ok((out, order))
}

/// Returns the index after the closing quote.
fn skip_quoted(b: &[u8], start: usize, q: u8, backslash: bool) -> Option<usize> {
    let mut i = start + 1;
    while i < b.len() {
        if backslash && b[i] == b'\\' {
            i += 2;
            continue;
        }
        if b[i] == q {
            if b.get(i + 1) == Some(&q) {
                i += 2;
                continue;
            }
            return Some(i + 1);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(sql: &str) -> String {
        to_positional(sql, &["month_start", "month_end", "n", "名前"]).unwrap().0
    }

    #[test]
    fn simple_and_repeated() {
        let (s, order) = to_positional(
            "SELECT * FROM t WHERE a >= :month_start AND a < :month_end OR b = :month_start",
            &["month_start", "month_end"],
        )
        .unwrap();
        assert_eq!(s, "SELECT * FROM t WHERE a >= $1 AND a < $2 OR b = $1");
        assert_eq!(order, ["month_start", "month_end"]);
    }

    #[test]
    fn skips_casts_literals_identifiers_comments() {
        assert_eq!(conv("SELECT :n::int, x::date"), "SELECT $1::int, x::date");
        assert_eq!(conv("SELECT ':n', 'it''s :n', :n"), "SELECT ':n', 'it''s :n', $1");
        assert_eq!(conv(r"SELECT E'a\':n', :n"), r"SELECT E'a\':n', $1");
        assert_eq!(conv(r"SELECT 'a\', :n"), r"SELECT 'a\', $1");
        assert_eq!(conv(r#"SELECT ":n" FROM "a""b:n" WHERE c = :n"#), r#"SELECT ":n" FROM "a""b:n" WHERE c = $1"#);
        assert_eq!(conv("SELECT 1 -- :n\n, :n"), "SELECT 1 -- :n\n, $1");
        assert_eq!(conv("SELECT /* :n /* :n */ :n */ :n"), "SELECT /* :n /* :n */ :n */ $1");
        assert_eq!(conv("SELECT $$:n$$, $q$ it's :n $q$, :n"), "SELECT $$:n$$, $q$ it's :n $q$, $1");
        assert_eq!(conv("SELECT f(a := 1), :n"), "SELECT f(a := 1), $1");
        assert_eq!(conv("SELECT a$b, :n"), "SELECT a$b, $1");
        assert_eq!(conv("SELECT :名前"), "SELECT $1");
        assert_eq!(conv("SELECT arr[1:2]"), "SELECT arr[1:2]");
    }

    #[test]
    fn errors() {
        assert_eq!(to_positional("SELECT :x", &["n"]), Err(ParamError::Undeclared("x".into())));
        assert_eq!(to_positional("SELECT $1", &["n"]), Err(ParamError::Positional));
        assert_eq!(to_positional("SELECT 'abc", &[]), Err(ParamError::Unterminated("string literal")));
        // An array slice with a column name looks like a parameter. Write `arr[lo : hi]`.
        assert_eq!(to_positional("SELECT arr[lo:hi]", &[]), Err(ParamError::Undeclared("hi".into())));
        assert_eq!(conv("SELECT arr[n : n]"), "SELECT arr[n : n]");
    }
}

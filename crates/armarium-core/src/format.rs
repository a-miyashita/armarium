//! Conversion between text and typed values.

use crate::error::{CoreError, Result};
use crate::model::LogicalType;
use rusqlite::types::Value;

/// A text form of a REAL value for display outside SQLite.
///
/// Persist does not use this function. It uses `CAST(x AS TEXT)` in SQLite,
/// because type inference also uses it ([ADR-0007]).
pub fn real_to_text(f: f64) -> String {
    if f.is_finite() && f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{f:.1}")
    } else {
        format!("{f}")
    }
}

/// The grid text of a REAL value: the value rounded to 15 significant digits.
///
/// Returns `None` when the rounding does not change the value (then the grid shows the full
/// text). Example: `0.1 + 0.2` (`0.30000000000000004`) → `Some("0.3")`. A double keeps 15
/// decimal digits exactly, so a value that came from a decimal with at most 15 digits shows
/// that decimal. Only the display changes: edit, copy, export, and MCP use the full text.
pub fn real_display(f: f64) -> Option<String> {
    if !f.is_finite() {
        return None;
    }
    let rounded: f64 = format!("{f:.14e}").parse().ok()?;
    // Near f64::MAX the rounding can go up to infinity: keep the full text then.
    (rounded.is_finite() && rounded != f).then(|| sqlite_style(rounded))
}

/// Writes a finite REAL in the notation of SQLite's `CAST(x AS TEXT)`, so that rounded and
/// unrounded cells of one column look the same. SQLite writes the shortest digits that give
/// back the value. It uses an exponent when the decimal exponent is below -4 or at least 17
/// (`1.0e-05`, `1.0e+17`), and it always writes a decimal point (`3.0`).
fn sqlite_style(f: f64) -> String {
    // Rust `{:e}` writes the shortest digits too, as `<mantissa>e<exp>`.
    let sci = format!("{f:e}");
    let (mantissa, exp) = sci.split_once('e').expect("`{:e}` writes an exponent");
    let exp: i32 = exp.parse().expect("`{:e}` writes an integer exponent");
    if !(-4..17).contains(&exp) {
        let point = if mantissa.contains('.') { "" } else { ".0" };
        let sign = if exp < 0 { '-' } else { '+' };
        return format!("{mantissa}{point}e{sign}{:02}", exp.abs());
    }
    let plain = format!("{f}");
    if plain.contains('.') {
        plain
    } else {
        format!("{plain}.0")
    }
}

/// Converts the text that the user entered to a value of the logical type.
///
/// An empty input is NULL. The conversion accepts some common forms that are not
/// the standard form of the type (for example, `1,234` and `2026/01/02`).
pub fn parse_input(text: Option<&str>, ty: LogicalType) -> Result<Value> {
    let Some(raw) = text else {
        return Ok(Value::Null);
    };
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    let mismatch = || {
        CoreError::TypeMismatch(format!(
            "'{}' is not a valid {} value",
            truncate(raw, 40),
            ty.as_str()
        ))
    };
    match ty {
        LogicalType::Text => Ok(Value::Text(raw.to_string())),
        LogicalType::Integer => {
            let s = strip_number(raw);
            s.parse::<i64>().map(Value::Integer).map_err(|_| mismatch())
        }
        LogicalType::Real => {
            let s = strip_number(raw);
            let only_numeric = s
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'));
            match s.parse::<f64>() {
                Ok(f) if f.is_finite() && only_numeric => Ok(Value::Real(f)),
                _ => Err(mismatch()),
            }
        }
        LogicalType::Date => parse_date(raw.trim())
            .map(|(y, m, d)| Value::Text(format!("{y:04}-{m:02}-{d:02}")))
            .ok_or_else(mismatch),
        LogicalType::DateTime => parse_datetime(raw.trim())
            .map(Value::Text)
            .ok_or_else(mismatch),
        LogicalType::Boolean => match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "y" | "on" => Ok(Value::Integer(1)),
            "0" | "false" | "no" | "n" | "off" => Ok(Value::Integer(0)),
            _ => Err(mismatch()),
        },
    }
}

/// Converts a value that is already in SQLite to the logical type.
pub fn convert_value(v: &Value, ty: LogicalType) -> Result<Value> {
    match v {
        Value::Null => Ok(Value::Null),
        Value::Integer(i) => match ty {
            LogicalType::Integer => Ok(Value::Integer(*i)),
            LogicalType::Real => Ok(Value::Real(*i as f64)),
            LogicalType::Boolean if *i == 0 || *i == 1 => Ok(Value::Integer(*i)),
            _ => parse_input(Some(&i.to_string()), ty),
        },
        Value::Real(f) => match ty {
            LogicalType::Real => Ok(Value::Real(*f)),
            LogicalType::Integer if f.fract() == 0.0 && f.abs() < 9.2e18 => {
                Ok(Value::Integer(*f as i64))
            }
            LogicalType::Text => Ok(Value::Text(real_to_text(*f))),
            _ => parse_input(Some(&real_to_text(*f)), ty),
        },
        Value::Text(s) => parse_input(Some(s), ty),
        Value::Blob(_) => Err(CoreError::TypeMismatch(
            "a BLOB value cannot be converted".into(),
        )),
    }
}

fn strip_number(raw: &str) -> String {
    let t = raw.trim();
    // Remove thousands separators only if they are in the correct places.
    if t.contains(',') {
        let (int_part, _) = t.split_once('.').unwrap_or((t, ""));
        let digits = int_part.trim_start_matches(['+', '-']);
        let groups: Vec<&str> = digits.split(',').collect();
        let valid = groups.len() > 1
            && !groups[0].is_empty()
            && groups[0].len() <= 3
            && groups[1..].iter().all(|g| g.len() == 3);
        if valid {
            return t.replace(',', "");
        }
    }
    t.to_string()
}

fn truncate(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(n).collect();
        t.push('…');
        t
    }
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// Parses `YYYY-MM-DD`, `YYYY/MM/DD`, `YYYY-M-D`, or `YYYY/M/D`.
pub fn parse_date(s: &str) -> Option<(i32, u32, u32)> {
    let sep = if s.contains('/') { '/' } else { '-' };
    let mut it = s.split(sep);
    let y = it.next()?;
    let m = it.next()?;
    let d = it.next()?;
    if it.next().is_some()
        || y.len() != 4
        || m.is_empty()
        || m.len() > 2
        || d.is_empty()
        || d.len() > 2
    {
        return None;
    }
    if !(y
        .bytes()
        .chain(m.bytes())
        .chain(d.bytes())
        .all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let (y, m, d): (i32, u32, u32) = (y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
    if !(1..=12).contains(&m) || d == 0 || d > days_in_month(y, m) {
        return None;
    }
    Some((y, m, d))
}

/// Parses a date and time. The result is `YYYY-MM-DD HH:MM:SS[.fff]`.
pub fn parse_datetime(s: &str) -> Option<String> {
    let (date, time) = s.split_once([' ', 'T'])?;
    let (y, mo, d) = parse_date(date)?;
    let time = time.trim();
    let (hms, frac) = match time.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (time, None),
    };
    let parts: Vec<&str> = hms.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let h: u32 = parts[0].parse().ok()?;
    let mi: u32 = parts[1].parse().ok()?;
    let se: u32 = if parts.len() == 3 {
        parts[2].parse().ok()?
    } else {
        0
    };
    if h > 23 || mi > 59 || se > 59 || parts.iter().any(|p| p.is_empty() || p.len() > 2) {
        return None;
    }
    let mut out = format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{se:02}");
    if let Some(f) = frac {
        if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        out.push('.');
        out.push_str(f);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn real_display_rounds_to_15_digits() {
        use super::real_display;
        assert_eq!(real_display(0.1 + 0.2).as_deref(), Some("0.3"));
        assert_eq!(
            real_display(1.0 / 3.0).as_deref(),
            Some("0.333333333333333")
        );
        assert_eq!(real_display(0.1 * 3.0).as_deref(), Some("0.3"));
        assert_eq!(real_display(1.1 * 1.1).as_deref(), Some("1.21"));
        // Cancellation is a real error of the value, not noise of the text. It stays visible.
        assert_eq!(
            real_display(100.0 - 99.9).as_deref(),
            Some("0.0999999999999943")
        );
        // Values with at most 15 significant digits do not change.
        assert_eq!(real_display(0.1), None);
        assert_eq!(real_display(1234.56), None);
        assert_eq!(real_display(49995018256.44), None);
        assert_eq!(real_display(3.0), None);
        assert_eq!(real_display(1e21), None);
        assert_eq!(real_display(-0.000001), None);
        assert_eq!(real_display(f64::INFINITY), None);
        assert_eq!(real_display(f64::MAX), None);
        assert_eq!(real_display(-0.0), None);
        assert_eq!(real_display(5e-324), None);
    }

    #[test]
    fn real_display_uses_the_sqlite_notation() {
        use super::real_display;
        // Large and small exponents keep the exponent notation of `CAST(x AS TEXT)`.
        assert_eq!(
            real_display(1.2345678901234567e300).as_deref(),
            Some("1.23456789012346e+300")
        );
        assert_eq!(
            real_display(2.2250738585072014e-308).as_deref(),
            Some("2.2250738585072e-308")
        );
        assert_eq!(
            real_display(1.2345678901234567e-7).as_deref(),
            Some("1.23456789012346e-07")
        );
        assert_eq!(
            real_display(1.0000000000000002e17).as_deref(),
            Some("1.0e+17")
        );
        // Below 1e17 SQLite writes the plain form with a decimal point.
        assert_eq!(
            real_display(1.0000000000000002e16).as_deref(),
            Some("10000000000000000.0")
        );
        assert_eq!(
            real_display(9.999999999999999e14).as_deref(),
            Some("1000000000000000.0")
        );
        assert_eq!(
            real_display(0.00012345678901234567).as_deref(),
            Some("0.000123456789012346")
        );
        assert_eq!(real_display(-(0.1 + 0.2)).as_deref(), Some("-0.3"));
    }

    use super::*;

    #[test]
    fn parses_inputs() {
        assert_eq!(
            parse_input(Some(""), LogicalType::Integer).unwrap(),
            Value::Null
        );
        assert_eq!(
            parse_input(Some("1,234"), LogicalType::Integer).unwrap(),
            Value::Integer(1234)
        );
        assert_eq!(
            parse_input(Some(" 12 "), LogicalType::Integer).unwrap(),
            Value::Integer(12)
        );
        assert!(parse_input(Some("12,34"), LogicalType::Integer).is_err());
        assert!(parse_input(Some("abc"), LogicalType::Integer).is_err());
        assert_eq!(
            parse_input(Some("1.5"), LogicalType::Real).unwrap(),
            Value::Real(1.5)
        );
        assert_eq!(
            parse_input(Some("1e3"), LogicalType::Real).unwrap(),
            Value::Real(1000.0)
        );
        assert!(parse_input(Some("inf"), LogicalType::Real).is_err());
        assert!(parse_input(Some("NaN"), LogicalType::Real).is_err());
        assert_eq!(
            parse_input(Some("2026/1/2"), LogicalType::Date).unwrap(),
            Value::Text("2026-01-02".into())
        );
        assert!(parse_input(Some("2026-02-30"), LogicalType::Date).is_err());
        assert_eq!(
            parse_input(Some("2026-01-02T03:04"), LogicalType::DateTime).unwrap(),
            Value::Text("2026-01-02 03:04:00".into())
        );
        assert_eq!(
            parse_input(Some("TRUE"), LogicalType::Boolean).unwrap(),
            Value::Integer(1)
        );
    }
}

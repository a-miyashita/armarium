//! Maps PostgreSQL values to SQLite values (spec 10, section 5.3).
//!
//! The input is the PostgreSQL **text** output of a value. The session sets `DateStyle = ISO`,
//! `IntervalStyle = postgres`, `bytea_output = hex`, `extra_float_digits = 3`, and `TimeZone`.

use crate::model::{CellValue, LogicalType};
use ::postgres::types::{Kind as PgKind, Type};
use std::fmt::Write;

/// How Tabellica converts one column.
#[derive(Debug, Clone, PartialEq)]
pub enum Conv {
    Bool,
    Int,
    Float,
    Numeric,
    TimestampTz,
    Json,
    Array(Box<Conv>),
    /// Text as PostgreSQL writes it (text, varchar, uuid, enum, date, timestamp, bytea, interval, ...).
    Text,
}

/// The logical type of a column.
pub fn logical_type(ty: &Type) -> LogicalType {
    match *ty {
        Type::BOOL => LogicalType::Boolean,
        Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => LogicalType::Integer,
        Type::FLOAT4 | Type::FLOAT8 | Type::NUMERIC => LogicalType::Real,
        Type::DATE => LogicalType::Date,
        Type::TIMESTAMP | Type::TIMESTAMPTZ => LogicalType::DateTime,
        _ => match ty.kind() {
            PgKind::Domain(base) => logical_type(base),
            _ => LogicalType::Text,
        },
    }
}

pub fn conv_of(ty: &Type) -> Conv {
    match *ty {
        Type::BOOL => Conv::Bool,
        Type::INT2 | Type::INT4 | Type::INT8 | Type::OID => Conv::Int,
        Type::FLOAT4 | Type::FLOAT8 => Conv::Float,
        Type::NUMERIC => Conv::Numeric,
        Type::TIMESTAMPTZ => Conv::TimestampTz,
        Type::JSON | Type::JSONB => Conv::Json,
        _ => match ty.kind() {
            PgKind::Array(elem) => Conv::Array(Box::new(conv_of(elem))),
            PgKind::Domain(base) => conv_of(base),
            _ => Conv::Text,
        },
    }
}

pub fn convert(conv: &Conv, text: Option<&str>) -> CellValue {
    let Some(s) = text else {
        return CellValue::Null;
    };
    match conv {
        Conv::Bool => CellValue::Integer((s == "t") as i64),
        Conv::Int => s
            .parse()
            .map(CellValue::Integer)
            .unwrap_or_else(|_| CellValue::Text(s.into())),
        Conv::Float => float(s),
        Conv::Numeric => numeric(s),
        Conv::TimestampTz => CellValue::Text(timestamptz(s)),
        Conv::Json | Conv::Text => CellValue::Text(s.into()),
        Conv::Array(elem) => match array_to_json(s, elem) {
            Some(j) => CellValue::Text(j),
            None => CellValue::Text(s.into()),
        },
    }
}

/// `NaN` stays text: SQLite stores a NaN REAL as NULL.
pub fn float(s: &str) -> CellValue {
    match s {
        "NaN" => CellValue::Text(s.into()),
        "Infinity" => CellValue::Real(f64::INFINITY),
        "-Infinity" => CellValue::Real(f64::NEG_INFINITY),
        _ => s
            .parse()
            .map(CellValue::Real)
            .unwrap_or_else(|_| CellValue::Text(s.into())),
    }
}

/// `numeric` without loss:
/// - no decimal point and fits in i64 → INTEGER
/// - a decimal point and at most 15 significant digits → REAL (a double keeps 15 digits exactly)
/// - other values (more digits, `NaN`) → TEXT with the exact digits
pub fn numeric(s: &str) -> CellValue {
    match s {
        "NaN" => return CellValue::Text(s.into()),
        "Infinity" => return CellValue::Real(f64::INFINITY),
        "-Infinity" => return CellValue::Real(f64::NEG_INFINITY),
        _ => {}
    }
    if !s.contains('.') {
        return s
            .parse()
            .map(CellValue::Integer)
            .unwrap_or_else(|_| CellValue::Text(s.into()));
    }
    if significant_digits(s) <= 15 {
        if let Ok(f) = s.parse::<f64>() {
            return CellValue::Real(f);
        }
    }
    CellValue::Text(s.into())
}

fn significant_digits(s: &str) -> usize {
    let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
    let t = digits.trim_start_matches('0');
    // Trailing zeros after the decimal point are not significant for a double.
    let t = if s.contains('.') {
        t.trim_end_matches('0')
    } else {
        t
    };
    t.len()
}

/// `2026-03-08 18:30:00.123456+09` → `2026-03-08 18:30:00.123456+09:00`.
pub fn timestamptz(s: &str) -> String {
    // The offset starts at the last '+' or '-' after the time part.
    let tail_from = 19.min(s.len());
    if let Some(p) = s[tail_from..].rfind(['+', '-']).map(|p| p + tail_from) {
        let off = &s[p..];
        let rest = off.find(' ').map(|i| &off[i..]).unwrap_or(""); // " BC"
        let off = &off[..off.len() - rest.len()];
        if off.len() == 3 {
            return format!("{}{}:00{}", &s[..p], off, rest);
        }
    }
    s.into()
}

/// Converts the text of a PostgreSQL array (`{1,2,NULL}`, `{{a,"b\"q"},{c,NULL}}`) to JSON.
/// Returns `None` for a form that this function does not handle.
pub fn array_to_json(s: &str, elem: &Conv) -> Option<String> {
    // Arrays with explicit bounds: `[0:1]={1,2}`. The bounds are lost.
    let s = match s.find("={") {
        Some(i) if s.starts_with('[') => &s[i + 1..],
        _ => s,
    };
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len() + 8);
    let mut i = 0;
    let mut depth = 0usize;
    while i < b.len() {
        match b[i] {
            b'{' => {
                out.push('[');
                depth += 1;
                i += 1;
            }
            b'}' => {
                out.push(']');
                depth = depth.checked_sub(1)?;
                i += 1;
            }
            b',' => {
                out.push(',');
                i += 1;
            }
            b'"' => {
                let mut v = String::new();
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    let ch = s[i..].chars().next()?;
                    v.push(ch);
                    i += ch.len_utf8();
                }
                i += 1;
                element(&mut out, Some(&v), elem);
            }
            _ => {
                let start = i;
                while i < b.len() && !matches!(b[i], b',' | b'}') {
                    i += 1;
                }
                let raw = s[start..i].trim();
                let v = if raw.eq_ignore_ascii_case("NULL") {
                    None
                } else {
                    Some(raw)
                };
                element(&mut out, v, elem);
            }
        }
    }
    (depth == 0).then_some(out)
}

fn element(out: &mut String, v: Option<&str>, elem: &Conv) {
    let Some(v) = v else {
        out.push_str("null");
        return;
    };
    match elem {
        Conv::Bool => out.push_str(if v == "t" { "true" } else { "false" }),
        Conv::Int | Conv::Float | Conv::Numeric
            if !matches!(v, "NaN" | "Infinity" | "-Infinity") =>
        {
            out.push_str(v)
        }
        Conv::Json => out.push_str(v),
        Conv::TimestampTz => json_string(out, &timestamptz(v)),
        _ => json_string(out, v),
    }
}

fn json_string(out: &mut String, v: &str) {
    out.push('"');
    for c in v.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numeric_rules() {
        assert_eq!(numeric("42"), CellValue::Integer(42));
        assert_eq!(numeric("9223372036854775807"), CellValue::Integer(i64::MAX));
        assert_eq!(
            numeric("9223372036854775808"),
            CellValue::Text("9223372036854775808".into())
        );
        assert_eq!(numeric("1234.50"), CellValue::Real(1234.5));
        assert_eq!(
            numeric("1234567890.12345"),
            CellValue::Real(1234567890.12345)
        );
        assert_eq!(
            numeric("12345678901234.567"),
            CellValue::Text("12345678901234.567".into())
        );
        assert_eq!(numeric("0.000001"), CellValue::Real(0.000001));
        assert_eq!(numeric("NaN"), CellValue::Text("NaN".into()));
    }

    #[test]
    fn timestamptz_offsets() {
        assert_eq!(
            timestamptz("2026-03-08 18:30:00.123456+09"),
            "2026-03-08 18:30:00.123456+09:00"
        );
        assert_eq!(
            timestamptz("2026-03-08 18:30:00+05:30"),
            "2026-03-08 18:30:00+05:30"
        );
        assert_eq!(
            timestamptz("2026-03-08 01:30:00-08"),
            "2026-03-08 01:30:00-08:00"
        );
        assert_eq!(
            timestamptz("0044-03-15 10:00:00+00 BC"),
            "0044-03-15 10:00:00+00:00 BC"
        );
        assert_eq!(timestamptz("infinity"), "infinity");
    }

    #[test]
    fn arrays() {
        assert_eq!(
            array_to_json("{1,2,NULL}", &Conv::Int).unwrap(),
            "[1,2,null]"
        );
        assert_eq!(
            array_to_json(r#"{{a,"b\"q"},{"c,d",NULL}}"#, &Conv::Text).unwrap(),
            r#"[["a","b\"q"],["c,d",null]]"#
        );
        assert_eq!(
            array_to_json(r#"{"NULL",x}"#, &Conv::Text).unwrap(),
            r#"["NULL","x"]"#
        );
        assert_eq!(array_to_json("{}", &Conv::Int).unwrap(), "[]");
        assert_eq!(array_to_json("[0:1]={7,8}", &Conv::Int).unwrap(), "[7,8]");
        assert_eq!(array_to_json("{t,f}", &Conv::Bool).unwrap(), "[true,false]");
        assert_eq!(
            array_to_json("{NaN,1.5}", &Conv::Float).unwrap(),
            r#"["NaN",1.5]"#
        );
    }
}

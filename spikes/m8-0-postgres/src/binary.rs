//! Binary decoders, only for the throughput comparison with the text cursor.
//! They cover the types of the benchmark table. A product would need a decoder for every type,
//! and a time zone database for `timestamptz` (the binary value is UTC).

use crate::types::{self, Val};
use anyhow::{bail, Result};
use chrono::{DateTime, Duration, NaiveDate};
use postgres::types::Type;
use std::fmt::Write;

const PG_EPOCH_DAYS: i64 = 10957; // 2000-01-01 - 1970-01-01

pub fn decode(ty: &Type, raw: Option<&[u8]>) -> Result<Val> {
    let Some(b) = raw else { return Ok(Val::Null) };
    Ok(match *ty {
        Type::BOOL => Val::Int((b[0] != 0) as i64),
        Type::INT2 => Val::Int(i16::from_be_bytes(b.try_into()?) as i64),
        Type::INT4 => Val::Int(i32::from_be_bytes(b.try_into()?) as i64),
        Type::INT8 => Val::Int(i64::from_be_bytes(b.try_into()?)),
        Type::FLOAT4 => Val::Real(f32::from_be_bytes(b.try_into()?) as f64),
        Type::FLOAT8 => Val::Real(f64::from_be_bytes(b.try_into()?)),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME => Val::Text(std::str::from_utf8(b)?.to_string()),
        Type::NUMERIC => types::numeric(&numeric_text(b)?),
        Type::DATE => {
            let days = i32::from_be_bytes(b.try_into()?) as i64;
            let d = NaiveDate::from_num_days_from_ce_opt((days + PG_EPOCH_DAYS + 719163) as i32)
                .ok_or_else(|| anyhow::anyhow!("date out of range"))?;
            Val::Text(d.format("%Y-%m-%d").to_string())
        }
        Type::TIMESTAMPTZ => {
            let us = i64::from_be_bytes(b.try_into()?);
            let t = DateTime::from_timestamp(PG_EPOCH_DAYS * 86400, 0).unwrap() + Duration::microseconds(us);
            // A product must convert to the session time zone here.
            Val::Text(t.format("%Y-%m-%d %H:%M:%S%.f+00:00").to_string())
        }
        _ => bail!("no binary decoder for {ty}"),
    })
}

/// The binary `numeric` format: ndigits, weight, sign, dscale, then base-10000 digits.
pub fn numeric_text(b: &[u8]) -> Result<String> {
    let rd = |i: usize| i16::from_be_bytes([b[i], b[i + 1]]);
    let ndigits = rd(0) as i32;
    let weight = rd(2) as i32;
    let sign = u16::from_be_bytes([b[4], b[5]]);
    let dscale = u16::from_be_bytes([b[6], b[7]]) as usize;
    match sign {
        0xC000 => return Ok("NaN".into()),
        0xD000 => return Ok("Infinity".into()),
        0xF000 => return Ok("-Infinity".into()),
        _ => {}
    }
    let digit = |i: i32| if i >= 0 && i < ndigits { rd(8 + 2 * i as usize) } else { 0 };
    let mut s = String::new();
    if sign == 0x4000 {
        s.push('-');
    }
    if weight < 0 {
        s.push('0');
    } else {
        for i in 0..=weight {
            if i == 0 {
                write!(s, "{}", digit(i))?;
            } else {
                write!(s, "{:04}", digit(i))?;
            }
        }
    }
    if dscale > 0 {
        s.push('.');
        let mut frac = String::new();
        let mut i = weight + 1;
        while frac.len() < dscale {
            write!(frac, "{:04}", digit(i))?;
            i += 1;
        }
        frac.truncate(dscale);
        s.push_str(&frac);
    }
    Ok(s)
}

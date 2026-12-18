//! Read-only rating over a scoped runtime snapshot. Keep the metric quantity,
//! original pricing unit and converted amount separate until projection.
mod adjustments;
mod evaluation;
mod models;
mod queued;
pub(crate) use queued::{calculate, consumed, install, prepared};
mod simulation;
pub use adjustments::{Line, adjust, convert, price_type_filter, validate_price_type_filters};
pub(crate) use adjustments::{adjust_on_invoice, matches_filters};
pub use evaluation::{Installment, installments, rate_usage, register};
pub(crate) use evaluation::{Usage, number};
pub use models::{capped_tiers, percent_composite, rate};
pub use simulation::{Scenario, simulate};

use anyhow::{Context, Result, bail, ensure};
use num_bigint::BigInt;
pub use num_rational::BigRational as Amount;
use serde_json::Value;

#[derive(Debug)]
struct Unsupported(&'static str);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Unsupported rating rule: {}", self.0)
    }
}
impl std::error::Error for Unsupported {}

fn zero() -> Amount {
    Amount::from_integer(0.into())
}
fn one() -> Amount {
    Amount::from_integer(1.into())
}

/// Read nonnegative decimal strings or original JSON number lexemes. Never
/// pass a rate, quantity or bound through binary floating point.
pub fn decimal(v: &Value) -> Result<Amount> {
    let text = match v {
        Value::String(s) => s.as_str(),
        Value::Number(n) => n.as_str(),
        _ => bail!("decimal"),
    };
    ensure!(text.len() <= 256);
    let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let e = exponent.parse::<i32>()?;
    ensure!((-256..=256).contains(&e));
    let (whole, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    ensure!(
        !whole.is_empty()
            && !mantissa.ends_with('.')
            && whole
                .bytes()
                .chain(frac.bytes())
                .all(|b| b.is_ascii_digit())
    );
    let n = BigInt::parse_bytes(format!("{whole}{frac}").as_bytes(), 10).context("digits")?;
    let scale = frac.len() as i32 - e;
    let factor = BigInt::from(10).pow(scale.unsigned_abs());
    Ok(if scale < 0 {
        Amount::from_integer(n * factor)
    } else {
        Amount::new(n, factor)
    })
}

fn default_decimal(v: &Value, default: Amount) -> Result<Amount> {
    if v.is_null() { Ok(default) } else { decimal(v) }
}

/// Render terminating decimals exactly, padding to at least cents.
/// For recurring shares round only the projection, with ties away from zero.
pub fn display(x: &Amount) -> String {
    if x.is_integer() {
        return format!("{}.00", x.to_integer());
    }
    // A reduced fraction terminates iff the denominator contains only 2s and 5s.
    let twos = x.denom().trailing_zeros().unwrap_or_default() as usize;
    let mut rest = x.denom() >> twos;
    let mut fives = 0;
    while &rest % 5 == BigInt::from(0) {
        rest /= 5;
        fives += 1;
    }
    let places = if rest == BigInt::from(1) {
        twos.max(fives).max(2)
    } else {
        28
    };
    let mut digits = (x * BigInt::from(10).pow(places as u32))
        .round()
        .to_integer()
        .to_string();
    let sign = if digits.starts_with('-') {
        digits.remove(0);
        "-"
    } else {
        ""
    };
    let width = places + 1;
    let mut digits = format!("{digits:0>width$}");
    digits.insert(digits.len() - places, '.');
    let min_len = digits.len() - places + 2;
    while digits.len() > min_len && digits.ends_with('0') {
        digits.pop();
    }
    format!("{sign}{digits}")
}

fn key<'a>(v: &'a Value, k: &str) -> Result<&'a str> {
    v[k].as_str().filter(|s| !s.is_empty()).context("key")
}
fn list(v: &Value) -> Result<&[Value]> {
    Ok(v.as_array()
        .filter(|a| !a.is_empty())
        .context("nonempty list")?)
}

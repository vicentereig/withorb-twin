//! Bounded, read-only subset of the computed-property grammar. Client text
//! never reaches SQLite. Missing or incomparable values yield SQL UNKNOWN.
use super::customer;
use crate::runtime::State;
use num_bigint::BigInt;
use serde_json::{Number, Value, json};
use std::cmp::Ordering;

const MAX_FILTER_BYTES: usize = 4096;

pub(super) enum Filter {
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Not(Box<Self>),
    IsNull(String),
    Compare(String, String, Value),
    In(String, Vec<Value>),
    Bool(bool),
}

impl Filter {
    pub fn parse(sql: &str) -> Option<Self> {
        if sql.len() > MAX_FILTER_BYTES {
            return None;
        }
        let mut parser = Parser(sql.trim(), 128);
        let filter = parser.or(0)?;
        parser.0.is_empty().then_some(filter)
    }

    pub fn matches(&self, state: &State, row: &Value) -> bool {
        let field = |key: &str| match key {
            "customer_id" => customer(state, row).map_or(Value::Null, |c| c["id"].clone()),
            "timestamp_millis" => json!(super::occurrence(row).unwrap().timestamp_millis()),
            "event_name" | "idempotency_key" | "external_customer_id" => row[key].clone(),
            _ => row["properties"][key.strip_prefix("properties.").unwrap_or(key)].clone(),
        };
        self.eval(&field) == Some(true)
    }

    fn eval(&self, field: &impl Fn(&str) -> Value) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Not(a) => Some(!a.eval(field)?),
            Self::And(a, b) => match (a.eval(field), b.eval(field)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            },
            Self::Or(a, b) => match (a.eval(field), b.eval(field)) {
                (Some(true), _) | (_, Some(true)) => Some(true),
                (Some(false), Some(false)) => Some(false),
                _ => None,
            },
            Self::IsNull(k) => Some(field(k).is_null()),
            Self::Compare(k, op, n) => {
                let order = compare(&field(k), n)?;
                Some(match op.as_str() {
                    "=" => order.is_eq(),
                    "!=" | "<>" => !order.is_eq(),
                    "<" => order.is_lt(),
                    "<=" => order.is_le(),
                    ">" => order.is_gt(),
                    ">=" => order.is_ge(),
                    _ => unreachable!(),
                })
            }
            Self::In(k, values) => {
                let v = field(k);
                let mut result = Some(false);
                for n in values {
                    match compare(&v, n) {
                        Some(Ordering::Equal) => return Some(true),
                        None => result = None,
                        _ => (),
                    }
                }
                result
            }
        }
    }
}

// Every comparison is a field against a bounded SQL literal. An exponent
// with MAX_FILTER_BYTES significant digits already exceeds any literal's
// exponent, even after shifting by the mantissa length. Bound the work on
// longer event exponents without changing their order against any literal.
fn filter_exponent(raw: &str) -> BigInt {
    let digits = raw.trim_start_matches(['+', '-']).trim_start_matches('0');
    if digits.is_empty() {
        return BigInt::default();
    }
    let exponent = digits[..digits.len().min(MAX_FILTER_BYTES)]
        .parse::<BigInt>()
        .expect("validated JSON exponent digits");
    if raw.starts_with('-') {
        -exponent
    } else {
        exponent
    }
}

// Compare significant digits without binary rounding or expanding exponents.
fn magnitude(number: &Number) -> (i8, BigInt, String) {
    let text = number.as_str();
    let unsigned = text.trim_start_matches('-');
    let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let fraction = mantissa.split_once('.').map_or(0, |(_, f)| f.len());
    let digits = mantissa.replace('.', "");
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return (0, BigInt::default(), String::new());
    }
    let places = filter_exponent(exponent) + digits.len() - fraction;
    (
        if text.starts_with('-') { -1 } else { 1 },
        places,
        digits.trim_end_matches('0').to_owned(),
    )
}

fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    Some(match (a, b) {
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::String(a), Value::String(b)) => a.cmp(b),
        (Value::Number(a), Value::Number(b)) => {
            let a = magnitude(a);
            let b = magnitude(b);
            if a.0 == -1 && b.0 == -1 {
                b.cmp(&a)
            } else {
                a.cmp(&b)
            }
        }
        _ => return None,
    })
}

struct Parser<'a>(&'a str, u8);
impl<'a> Parser<'a> {
    fn take(&mut self, word: &str) -> bool {
        if self
            .0
            .get(..word.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(word))
        {
            let rest = &self.0[word.len()..];
            if word.as_bytes()[0].is_ascii_alphabetic() && rest.starts_with(ident) {
                return false;
            }
            self.0 = rest.trim_start();
            return true;
        }
        false
    }

    fn or(&mut self, depth: u8) -> Option<Filter> {
        let mut result = self.and(depth)?;
        while self.take("OR") {
            result = Filter::Or(Box::new(result), Box::new(self.and(depth)?));
        }
        Some(result)
    }

    fn and(&mut self, depth: u8) -> Option<Filter> {
        let mut result = self.atom(depth)?;
        while self.take("AND") {
            result = Filter::And(Box::new(result), Box::new(self.atom(depth)?));
        }
        Some(result)
    }

    fn atom(&mut self, depth: u8) -> Option<Filter> {
        // Bound both recursive parsing and the depth of left-associated
        // trees produced by a long flat series of AND or OR terms.
        if depth > 24 || self.1 == 0 {
            return None;
        }
        self.1 -= 1;
        if self.take("(") {
            let result = self.or(depth + 1)?;
            return self.take(")").then_some(result);
        }
        if self.take("NOT") {
            return Some(Filter::Not(Box::new(self.atom(depth + 1)?)));
        }
        if self.take("true") {
            return Some(Filter::Bool(true));
        }
        if self.take("false") {
            return Some(Filter::Bool(false));
        }
        let mut name = self.name()?.to_owned();
        if name == "properties" && self.take(".") {
            name.push('.');
            name.push_str(self.name()?);
        }
        if self.take("IS") {
            let not = self.take("NOT");
            if !self.take("NULL") {
                return None;
            }
            let check = Filter::IsNull(name);
            return Some(if not {
                Filter::Not(Box::new(check))
            } else {
                check
            });
        }
        if self.take("IN") {
            if !self.take("(") {
                return None;
            }
            let mut list = vec![self.literal()?];
            while self.take(",") {
                list.push(self.literal()?);
            }
            return self.take(")").then_some(Filter::In(name, list));
        }
        let op = ["<>", "!=", ">=", "<=", "=", ">", "<"]
            .into_iter()
            .find(|op| self.take(op))?;
        Some(Filter::Compare(name, op.into(), self.literal()?))
    }

    fn name(&mut self) -> Option<&'a str> {
        if !self
            .0
            .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        {
            return None;
        }
        let (word, rest) = self
            .0
            .split_at(self.0.find(|c| !ident(c)).unwrap_or(self.0.len()));
        self.0 = rest.trim_start();
        Some(word)
    }

    fn literal(&mut self) -> Option<Value> {
        if self.take("true") {
            return Some(json!(true));
        }
        if self.take("false") {
            return Some(json!(false));
        }
        if let Some(mut rest) = self.0.strip_prefix('\'') {
            let mut text = String::new();
            loop {
                let (s, tail) = rest.split_once('\'')?;
                text.push_str(s);
                if let Some(next) = tail.strip_prefix('\'') {
                    rest = next;
                    text.push('\'');
                } else {
                    self.0 = tail.trim_start();
                    return Some(Value::String(text));
                }
            }
        }
        let (raw, rest) = self.0.split_at(
            self.0
                .find(|c: char| !c.is_ascii_digit() && !".-+eE".contains(c))
                .unwrap_or(self.0.len()),
        );
        self.0 = rest.trim_start();
        raw.parse::<Number>().ok().map(Value::Number)
    }
}

fn ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

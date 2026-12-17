//! Evaluate plans over an explicitly supplied set of attributed reports.
//! A derived table can see only the columns returned by its child.
use crate::runtime::Instant;
use anyhow::{Context, Result, bail, ensure};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Scalar {
    Null,
    Bool(bool),
    Num(Decimal),
    Text(String),
}
use Scalar::*;

impl Scalar {
    pub(crate) fn parse(value: &Value) -> Result<Self> {
        Ok(match value {
            Value::Null => Null,
            Value::Bool(v) => Bool(*v),
            Value::Number(v) => {
                let text = v.as_str();
                Num(if let Some((mantissa, _)) = text.split_once(['e', 'E']) {
                    // from_scientific alone rounds oversized mantissas.
                    Decimal::from_str_exact(mantissa)?;
                    Decimal::from_scientific(text)?
                } else {
                    Decimal::from_str_exact(text)?
                })
            }
            Value::String(v) => Text(v.clone()),
            _ => bail!("scalar expected"),
        })
    }
    fn number(&self) -> Result<Decimal> {
        if let Num(n) = self {
            Ok(*n)
        } else {
            bail!("numeric expression required")
        }
    }
    fn truth(&self) -> Result<Option<bool>> {
        match self {
            Bool(v) => Ok(Some(*v)),
            Null => Ok(None),
            _ => bail!("boolean expected"),
        }
    }
    fn comparable(&self, b: &Self) -> Result<()> {
        ensure!(
            std::mem::discriminant(self) == std::mem::discriminant(b),
            "incompatible types"
        );
        Ok(())
    }
}

pub struct Row<'a> {
    pub at: Instant,
    pub event: &'a Value,
    pub customer: String,
    projected: Option<BTreeMap<String, Scalar>>,
}
impl<'a> Row<'a> {
    pub fn new(event: &'a Value, customer: String) -> Result<Self> {
        Ok(Self {
            event,
            customer,
            at: event["timestamp"]
                .as_str()
                .context("event timestamp")?
                .parse()?,
            projected: None,
        })
    }
    fn field(&self, key: &str) -> Result<Scalar> {
        let name = key.split_once('.').map_or(key, |(_, k)| k);
        if let Some(fields) = &self.projected {
            return fields.get(name).cloned().context("column");
        }
        if key.starts_with("properties.") {
            return Scalar::parse(&self.event["properties"][name]);
        }
        match name {
            "customer_id" => Ok(Text(self.customer.clone())),
            "timestamp_millis" => Ok(Num(self.at.timestamp_millis().into())),
            "event_name" | "idempotency_key" => Scalar::parse(&self.event[name]),
            "properties" => Ok(Text(self.event["properties"].to_string())),
            _ => Scalar::parse(&self.event["properties"][name]),
        }
    }
    fn id(&self) -> &str {
        self.event["idempotency_key"].as_str().unwrap_or("")
    }
}

#[derive(Clone, PartialEq)]
pub enum Expr {
    Literal(Scalar),
    Field(String),
    Call(String, Vec<Expr>),
}
pub struct Query {
    pub(super) source: Option<Box<Query>>,
    pub(super) columns: Vec<(String, Expr)>,
    pub(super) groups: Vec<Expr>,
    pub(super) filter: Option<Expr>,
    pub(super) distinct: bool,
    pub(super) limit: usize,
    pub(super) aggregate: bool,
}

fn reducer(op: &str) -> bool {
    matches!(
        op,
        "COUNT" | "COUNT DISTINCT" | "SUM" | "MIN" | "MAX" | "AVG" | "EARLIEST_BY" | "LATEST_BY"
    )
}

impl Expr {
    pub(super) fn call(op: &str, args: Vec<Expr>) -> Result<Self> {
        let n = args.len();
        ensure!(match op {
            "COALESCE" | "LEAST" | "GREATEST" | "CONCAT" => n >= 1,
            "IN" | "CASE" => n >= 2,
            "ROUND" => n == 1 || n == 2,
            "COUNT"
            | "COUNT DISTINCT"
            | "SUM"
            | "AVG"
            | "MIN"
            | "MAX"
            | "NOT"
            | "ISNULL"
            | "NOTNULL"
            | "HOUR_FLOOR_TIMESTAMP_MILLIS"
            | "CEIL"
            | "FLOOR" => n == 1,
            _ => n == 2,
        });
        ensure!(!reducer(op) || !args.iter().any(Self::aggregate));
        if matches!(
            op,
            "SUM"
                | "AVG"
                | "+"
                | "-"
                | "*"
                | "/"
                | "CEIL"
                | "FLOOR"
                | "ROUND"
                | "HOUR_FLOOR_TIMESTAMP_MILLIS"
        ) {
            ensure!(!args.iter().any(Self::non_numeric));
        }
        ensure!(args.iter().all(|e| e.depth() < 24));
        Ok(Self::Call(op.to_owned(), args))
    }
    fn depth(&self) -> usize {
        match self {
            Self::Call(_, a) => 1 + a.iter().map(Self::depth).max().unwrap_or(0),
            _ => 1,
        }
    }
    pub(super) fn validate_fields(
        &self,
        source: Option<&Query>,
        alias: Option<&str>,
    ) -> Result<()> {
        match self {
            Self::Field(key) => {
                let name = if let Some((prefix, name)) = key.split_once('.') {
                    ensure!(
                        Some(prefix) == alias
                            || (source.is_none() && matches!(prefix, "events" | "properties"))
                    );
                    name
                } else {
                    key
                };
                if let Some(s) = source {
                    ensure!(s.columns.iter().any(|(k, _)| k == name));
                }
            }
            Self::Call(_, a) => {
                for e in a {
                    e.validate_fields(source, alias)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn non_numeric(&self) -> bool {
        match self {
            Self::Literal(Bool(_) | Text(_)) => true,
            Self::Call(op, args)
                if matches!(op.as_str(), "MIN" | "MAX" | "EARLIEST_BY" | "LATEST_BY") =>
            {
                args[0].non_numeric()
            }
            Self::Call(op, _) => matches!(
                op.as_str(),
                "CONCAT"
                    | "ISNULL"
                    | "NOTNULL"
                    | "NOT"
                    | "IN"
                    | "LIKE"
                    | "AND"
                    | "OR"
                    | "="
                    | "!="
                    | "<>"
                    | "<"
                    | ">"
                    | "<="
                    | ">="
            ),
            _ => false,
        }
    }
    pub(super) fn aggregate(&self) -> bool {
        matches!(self,Self::Call(op,a) if reducer(op)||a.iter().any(Self::aggregate))
    }
    // Linear combinations of per-event sums and counts remain additive.
    fn additive(&self) -> bool {
        let Self::Call(op, args) = self else {
            return false;
        };
        match op.as_str() {
            "SUM" | "COUNT" => true,
            "+" | "-" => args.iter().all(Self::additive),
            "*" | "/" => {
                (args[0].additive() && matches!(args[1], Self::Literal(Num(_))))
                    || (op == "*" && matches!(args[0], Self::Literal(Num(_))) && args[1].additive())
            }
            _ => false,
        }
    }
    pub(super) fn grouped(&self, groups: &[Expr]) -> bool {
        groups.contains(self)
            || match self {
                Self::Literal(_) => true,
                Self::Field(_) => false,
                Self::Call(op, a) => reducer(op) || a.iter().all(|e| e.grouped(groups)),
            }
    }
    pub fn matches(&self, row: &Row) -> Result<bool> {
        Ok(self.eval(&[row])?.truth()? == Some(true))
    }
    pub fn scalar(&self, row: &Row) -> Result<Scalar> {
        self.eval(&[row])
    }

    fn eval(&self, rows: &[&Row]) -> Result<Scalar> {
        let (op, args) = match self {
            Self::Literal(v) => return Ok(v.clone()),
            Self::Field(key) => return rows.first().context("empty group")?.field(key),
            Self::Call(op, args) => (op.as_str(), args),
        };
        if reducer(op) {
            return reduce(op, args, rows);
        }
        if op == "CASE" {
            for pair in args.chunks_exact(2) {
                if pair[0].eval(rows)?.truth()? == Some(true) {
                    return pair[1].eval(rows);
                }
            }
            return args.last().unwrap().eval(rows);
        }
        if op == "COALESCE" {
            for e in args {
                let v = e.eval(rows)?;
                if v != Null {
                    return Ok(v);
                }
            }
            return Ok(Null);
        }
        let vals = args
            .iter()
            .map(|e| e.eval(rows))
            .collect::<Result<Vec<_>>>()?;
        compute(op, &vals)
    }
}

fn reduce(op: &str, args: &[Expr], rows: &[&Row]) -> Result<Scalar> {
    let mut total = Decimal::ZERO;
    let mut count = 0u64;
    let mut distinct = BTreeSet::new();
    let mut best = None::<(Scalar, &str, Scalar)>;
    for row in rows {
        let val = args[0].scalar(row)?;
        if val == Null {
            continue;
        }
        count += 1;
        match op {
            "COUNT" => {}
            "COUNT DISTINCT" => {
                distinct.insert(val);
            }
            "SUM" | "AVG" => total = total.checked_add(val.number()?).context("sum overflow")?,
            _ => {
                let key = if args.len() == 2 {
                    args[1].scalar(row)?
                } else {
                    val.clone()
                };
                if key == Null {
                    continue;
                }
                if let Some((prev, id, _)) = &best {
                    key.comparable(prev)?;
                    let ord = (&key, row.id()).cmp(&(prev, *id));
                    let replace = if matches!(op, "MAX" | "LATEST_BY") {
                        ord.is_gt()
                    } else {
                        ord.is_lt()
                    };
                    if !replace {
                        continue;
                    }
                }
                best = Some((key, row.id(), val));
            }
        }
    }
    Ok(match op {
        "COUNT" => Num(count.into()),
        "COUNT DISTINCT" => Num((distinct.len() as u64).into()),
        _ if count == 0 => Null,
        "SUM" => Num(total),
        "AVG" => Num(total.checked_div(count.into()).context("average")?),
        _ => best.map_or(Null, |(_, _, v)| v),
    })
}

fn compute(op: &str, v: &[Scalar]) -> Result<Scalar> {
    let a = &v[0];
    match op {
        "ISNULL" => return Ok(Bool(a == &Null)),
        "NOTNULL" => return Ok(Bool(a != &Null)),
        "AND" | "OR" => {
            let (x, y) = (a.truth()?, v[1].truth()?);
            let stop = op == "OR";
            return Ok(if x == Some(stop) || y == Some(stop) {
                Bool(stop)
            } else if x.is_none() || y.is_none() {
                Null
            } else {
                Bool(!stop)
            });
        }
        "IN" if a != &Null => {
            for b in &v[1..] {
                if b != &Null {
                    a.comparable(b)?;
                    if a == b {
                        return Ok(Bool(true));
                    }
                }
            }
            return Ok(if v.contains(&Null) { Null } else { Bool(false) });
        }
        _ if v.contains(&Null) => return Ok(Null),
        _ => {}
    }
    Ok(match op {
        "NOT" => Bool(a.truth()? == Some(false)),
        "LEAST" | "GREATEST" => {
            for b in &v[1..] {
                a.comparable(b)?;
            }
            if op == "LEAST" {
                v.iter().min()
            } else {
                v.iter().max()
            }
            .unwrap()
            .clone()
        }
        "CONCAT" => {
            let mut s = String::new();
            for x in v {
                let Text(t) = x else { bail!("text expected") };
                ensure!(s.len() + t.len() <= 65536);
                s.push_str(t);
            }
            Text(s)
        }
        "LIKE" => {
            let (Text(s), Text(p)) = (a, &v[1]) else {
                bail!("text expected")
            };
            Bool(like(s, p)?)
        }
        "CEIL" => Num(a.number()?.ceil()),
        "FLOOR" => Num(a.number()?.floor()),
        "ROUND" => {
            let places = if v.len() == 1 {
                0
            } else {
                v[1].number()?.normalize().to_string().parse::<u32>()?
            };
            ensure!(places <= 28);
            Num(a
                .number()?
                .round_dp_with_strategy(places, RoundingStrategy::MidpointAwayFromZero))
        }
        "HOUR_FLOOR_TIMESTAMP_MILLIS" => {
            let ms = i64::try_from(a.number()?.floor())?;
            Num(ms
                .div_euclid(3600000)
                .checked_mul(3600000)
                .context("hour")?
                .into())
        }
        "+" | "-" | "*" | "/" => {
            let (x, y) = (a.number()?, v[1].number()?);
            Num(match op {
                "+" => x.checked_add(y),
                "-" => x.checked_sub(y),
                "*" => x.checked_mul(y),
                _ => x.checked_div(y),
            }
            .context("invalid arithmetic")?)
        }
        _ => {
            let b = &v[1];
            a.comparable(b)?;
            Bool(match op {
                "=" => a == b,
                "<>" | "!=" => a != b,
                ">" => a > b,
                "<" => a < b,
                ">=" => a >= b,
                "<=" => a <= b,
                _ => bail!("operator"),
            })
        }
    })
}

// SQL wildcards span Unicode scalar values. Bound work for long event strings.
fn like(s: &str, pattern: &str) -> Result<bool> {
    ensure!(s.len().saturating_mul(pattern.len()) <= 1_000_000);
    let mut matched = vec![true; 1];
    matched.resize(s.chars().count() + 1, false);
    for p in pattern.chars() {
        let mut prev = matched[0];
        matched[0] &= p == '%';
        for (i, c) in s.chars().enumerate() {
            let next = if p == '%' {
                matched[i] || matched[i + 1]
            } else {
                prev && (p == '_' || p == c)
            };
            prev = std::mem::replace(&mut matched[i + 1], next);
        }
    }
    Ok(*matched.last().unwrap())
}

impl Query {
    pub fn decomposable(&self) -> bool {
        self.source.is_none() && self.groups.is_empty() && self.columns[0].1.additive()
    }
    pub fn matches(&self, row: &Row) -> Result<bool> {
        if let Some(source) = &self.source {
            return source.matches(row);
        }
        self.filter.as_ref().map_or(Ok(true), |f| f.matches(row))
    }
    pub fn quantity(&self, rows: &[&Row]) -> Result<Decimal> {
        if rows.is_empty() {
            return Ok(Decimal::ZERO);
        }
        let result = self.execute(rows)?;
        ensure!(result.len() <= 1);
        match result
            .first()
            .and_then(|r| r.projected.as_ref())
            .and_then(|fields| fields.values().next())
        {
            None | Some(Null) => Ok(Decimal::ZERO),
            Some(v) => v.number(),
        }
    }
    fn execute<'a>(&self, rows: &[&Row<'a>]) -> Result<Vec<Row<'a>>> {
        let derived;
        let refs;
        let input = if let Some(source) = &self.source {
            derived = source.execute(rows)?;
            refs = derived.iter().collect::<Vec<_>>();
            refs.as_slice()
        } else {
            rows
        };
        let mut groups = BTreeMap::<Vec<Scalar>, Vec<&Row>>::new();
        if self.aggregate && self.groups.is_empty() {
            groups.insert(vec![], vec![]);
        }
        for (i, row) in input.iter().enumerate() {
            if let Some(f) = &self.filter
                && !f.matches(row)?
            {
                continue;
            }
            let key = if self.aggregate {
                self.groups
                    .iter()
                    .map(|e| e.scalar(row))
                    .collect::<Result<_>>()?
            } else {
                vec![Num((i as u64).into())]
            };
            groups.entry(key).or_default().push(row);
        }
        let mut out = vec![];
        let mut seen = BTreeSet::new();
        for group in groups.into_values() {
            if out.len() >= self.limit {
                break;
            }
            let fields = self
                .columns
                .iter()
                .map(|(key, e)| Ok((key.clone(), e.eval(&group)?)))
                .collect::<Result<BTreeMap<_, _>>>()?;
            if self.distinct && !seen.insert(fields.clone()) {
                continue;
            }
            out.push(Row {
                at: Instant::UNIX_EPOCH,
                event: group.first().map_or(&Value::Null, |row| row.event),
                customer: String::new(),
                projected: Some(fields),
            });
        }
        Ok(out)
    }
}

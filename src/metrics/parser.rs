//! Strict SELECT grammar. Tokens are either consumed by a supported production
//! or rejected. Parameters become literal AST nodes, never SQL source.
use super::query::{Expr, Query, Scalar};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn initial(c: char) -> bool {
    c == '_' || c.is_ascii_alphabetic()
}
fn name(s: &str) -> bool {
    s.starts_with(initial) && s.chars().all(|c| initial(c) || c.is_ascii_digit())
}
fn tokens(mut sql: &str) -> Result<Vec<&str>> {
    ensure!(sql.len() <= 8192);
    let mut result = vec![];
    while let Some(c) = {
        sql = sql.trim_start();
        sql.chars().next()
    } {
        ensure!(result.len() < 512);
        let len = if c == '\'' {
            let mut end = 1;
            loop {
                end += sql[end..].find('\'').context("string")? + 1;
                if !sql[end..].starts_with('\'') {
                    break end;
                }
                end += 1;
            }
        } else if sql.starts_with("{{") {
            sql.find("}}").context("parameter")? + 2
        } else if initial(c) {
            sql.find(|v: char| !initial(v) && !v.is_ascii_digit())
                .unwrap_or(sql.len())
        } else if c.is_ascii_digit() {
            sql.find(|v: char| !v.is_ascii_digit() && v != '.')
                .unwrap_or(sql.len())
        } else if ["<>", "!=", "<=", ">="]
            .iter()
            .any(|op| sql.starts_with(op))
        {
            2
        } else {
            ensure!("(),.+-*/=<>;".contains(c));
            1
        };
        result.push(&sql[..len]);
        sql = &sql[len..];
    }
    result.reverse();
    Ok(result)
}

pub(super) type Parameters<'a> = BTreeMap<&'a str, Scalar>;

struct Parser<'a> {
    tokens: Vec<&'a str>,
    params: &'a Parameters<'a>,
    used: BTreeSet<&'a str>,
}

impl Query {
    pub fn parse(sql: &str, defs: &Value, overrides: &Value) -> Result<Self> {
        Self::parse_resolved(sql, &Self::resolve_parameters(defs, overrides)?)
    }

    pub(super) fn resolve_parameters<'a>(
        defs: &'a Value,
        overrides: &Value,
    ) -> Result<Parameters<'a>> {
        ensure!(defs.is_null() || defs.is_array());
        ensure!(overrides.is_null() || overrides.is_object());
        let mut params = Parameters::new();
        for def in defs.as_array().into_iter().flatten() {
            let key = def["name"].as_str().context("parameter")?;
            ensure!(name(key) && params.len() < 10);
            let default = &def["default_value"];
            let val = overrides.get(key).unwrap_or(default);
            ensure!(
                (val.is_number() && default.is_number())
                    || (val.is_string() && default.is_string())
            );
            ensure!(params.insert(key, Scalar::parse(val)?).is_none());
        }
        if let Some(map) = overrides.as_object() {
            ensure!(!params.is_empty() && map.keys().all(|k| params.contains_key(k.as_str())));
        }
        Ok(params)
    }

    pub(super) fn parse_resolved(sql: &str, params: &Parameters<'_>) -> Result<Self> {
        let mut p = Parser {
            tokens: tokens(sql)?,
            params,
            used: BTreeSet::new(),
        };
        let query = p.select(0)?;
        p.take(";");
        ensure!(p.tokens.is_empty() && p.used.len() == p.params.len());
        ensure!(
            query.columns.len() == 1
                && ((query.aggregate && query.groups.is_empty()) || query.limit == 1)
        );
        ensure!(!query.columns[0].1.non_numeric());
        Ok(query)
    }
}

impl Expr {
    pub fn parse(sql: &str) -> Result<Self> {
        let mut p = Parser {
            tokens: tokens(sql)?,
            params: &Parameters::new(),
            used: BTreeSet::new(),
        };
        let expr = p.expr(0, 0)?;
        ensure!(p.tokens.is_empty() && !expr.aggregate());
        expr.validate_fields(None, None)?;
        Ok(expr)
    }
}
impl<'a> Parser<'a> {
    fn peek(&self) -> &'a str {
        self.tokens.last().copied().unwrap_or("")
    }
    fn pop(&mut self) -> Result<&'a str> {
        self.tokens.pop().context("incomplete SQL")
    }
    fn take(&mut self, s: &str) -> bool {
        if self.peek().eq_ignore_ascii_case(s) {
            self.tokens.pop();
            true
        } else {
            false
        }
    }
    fn expect(&mut self, s: &str) -> Result<()> {
        ensure!(self.take(s), "expected {s}");
        Ok(())
    }
    fn ident(&mut self) -> Result<&'a str> {
        let id = self.pop()?;
        ensure!(name(id));
        Ok(id)
    }
    fn alias(&mut self) -> Result<Option<&'a str>> {
        let explicit = self.take("AS");
        if explicit
            || (name(self.peek())
                && !matches!(
                    self.peek().to_ascii_uppercase().as_str(),
                    "FROM"
                        | "WHERE"
                        | "GROUP"
                        | "LIMIT"
                        | "ORDER"
                        | "JOIN"
                        | "HAVING"
                        | "UNION"
                        | "LATERAL"
                        | "WITH"
                ))
        {
            Ok(Some(self.ident()?))
        } else {
            Ok(None)
        }
    }
    fn select(&mut self, depth: u8) -> Result<Query> {
        ensure!(depth <= 6);
        self.expect("SELECT")?;
        let distinct = self.take("DISTINCT");
        let mut columns = vec![];
        let mut names = BTreeSet::new();
        loop {
            let expr = self.expr(0, 0)?;
            let key = match (self.alias()?, &expr) {
                (Some(alias), _) => alias.to_owned(),
                (_, Expr::Field(field)) => field.rsplit('.').next().unwrap().to_owned(),
                _ => format!("#{}", columns.len()),
            };
            ensure!(names.insert(key.clone()));
            columns.push((key, expr));
            if !self.take(",") {
                break;
            }
        }
        self.expect("FROM")?;
        let source = if self.take("(") {
            let inner = self.select(depth + 1)?;
            self.expect(")")?;
            Some(Box::new(inner))
        } else {
            self.expect("events")?;
            None
        };
        let alias = self.alias()?;
        let filter = if self.take("WHERE") {
            let expr = self.expr(0, 0)?;
            ensure!(!expr.aggregate());
            Some(expr)
        } else {
            None
        };
        let mut groups = vec![];
        if self.take("GROUP") {
            self.expect("BY")?;
            loop {
                let mut expr = self.expr(0, 0)?;
                if let Expr::Field(key) = &expr
                    && let Some((_, e)) = columns.iter().find(|(k, _)| k == key)
                {
                    expr = e.clone();
                }
                ensure!(!expr.aggregate());
                groups.push(expr);
                if !self.take(",") {
                    break;
                }
            }
        }
        let limit = if self.take("LIMIT") {
            self.pop()?.parse()?
        } else {
            usize::MAX
        };
        let aggregate = !groups.is_empty() || columns.iter().any(|(_, e)| e.aggregate());
        for (_, e) in &columns {
            ensure!(!aggregate || e.grouped(&groups));
        }
        for e in columns.iter().map(|(_, e)| e).chain(&groups).chain(&filter) {
            e.validate_fields(source.as_deref(), alias)?;
        }
        Ok(Query {
            source,
            filter,
            groups,
            columns,
            distinct,
            limit,
            aggregate,
        })
    }
    fn expr(&mut self, min: u8, depth: u8) -> Result<Expr> {
        ensure!(depth < 18);
        let d = depth + 1;
        let mut lhs = self.atom(d)?;
        loop {
            let op = self.peek().to_ascii_uppercase();
            let prec = match op.as_str() {
                "OR" => 1,
                "AND" => 2,
                "=" | "<>" | "!=" | "<" | ">" | "<=" | ">=" | "LIKE" | "NOT" | "IS" | "IN" => 3,
                "+" | "-" => 4,
                "*" | "/" => 5,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.pop()?;
            let neg = op == "NOT";
            let mut args = vec![lhs];
            let mut op = if neg {
                let next = self.pop()?.to_ascii_uppercase();
                ensure!(matches!(next.as_str(), "IN" | "LIKE"));
                next
            } else {
                op
            };
            match op.as_str() {
                "IS" => {
                    op = if self.take("NOT") {
                        "NOTNULL"
                    } else {
                        "ISNULL"
                    }
                    .into();
                    self.expect("NULL")?;
                }
                "IN" => {
                    self.expect("(")?;
                    args.extend(self.list(d)?);
                }
                _ => args.push(self.expr(prec + 1, d)?),
            }
            lhs = Expr::call(&op, args)?;
            if neg {
                lhs = Expr::call("NOT", vec![lhs])?;
            }
        }
        Ok(lhs)
    }
    fn list(&mut self, d: u8) -> Result<Vec<Expr>> {
        let mut args = vec![self.expr(0, d)?];
        while self.take(",") {
            args.push(self.expr(0, d)?);
        }
        self.expect(")")?;
        Ok(args)
    }
    fn atom(&mut self, d: u8) -> Result<Expr> {
        if self.take("(") {
            let e = self.expr(0, d)?;
            self.expect(")")?;
            return Ok(e);
        }
        if self.take("CASE") {
            let mut args = vec![];
            while self.take("WHEN") {
                args.push(self.expr(0, d)?);
                self.expect("THEN")?;
                args.push(self.expr(0, d)?);
            }
            ensure!(!args.is_empty());
            args.push(if self.take("ELSE") {
                self.expr(0, d)?
            } else {
                Expr::Literal(Scalar::Null)
            });
            self.expect("END")?;
            return Expr::call("CASE", args);
        }
        if self.take("NOT") {
            return Expr::call("NOT", vec![self.expr(3, d)?]);
        }
        if self.take("-") {
            return Expr::call(
                "-",
                vec![Expr::Literal(Scalar::Num(0.into())), self.expr(6, d)?],
            );
        }
        let token = self.pop()?;
        let upper = token.to_ascii_uppercase();
        let val = if token.starts_with('\'') {
            Scalar::Text(token[1..token.len() - 1].replace("''", "'"))
        } else if token.starts_with("{{") {
            let key = &token[2..token.len() - 2];
            self.used.insert(key);
            self.params.get(key).context("undefined parameter")?.clone()
        } else if token.starts_with(|c: char| c.is_ascii_digit()) {
            Scalar::Num(rust_decimal::Decimal::from_str_exact(token)?)
        } else if upper == "NULL" {
            Scalar::Null
        } else if matches!(upper.as_str(), "TRUE" | "FALSE") {
            Scalar::Bool(upper == "TRUE")
        } else {
            ensure!(name(token));
            if self.take("(") {
                let mut func = upper.as_str();
                let args = if func == "COUNT" && self.take("*") {
                    self.expect(")")?;
                    vec![Expr::Literal(Scalar::Num(1.into()))]
                } else {
                    if func == "COUNT" && self.take("DISTINCT") {
                        func = "COUNT DISTINCT";
                    }
                    self.list(d)?
                };
                ensure!(
                    matches!(
                        func,
                        "COUNT"
                            | "COUNT DISTINCT"
                            | "SUM"
                            | "MIN"
                            | "MAX"
                            | "AVG"
                            | "EARLIEST_BY"
                            | "LATEST_BY"
                            | "COALESCE"
                            | "LEAST"
                            | "GREATEST"
                            | "CEIL"
                            | "FLOOR"
                            | "ROUND"
                            | "CONCAT"
                            | "HOUR_FLOOR_TIMESTAMP_MILLIS"
                    ),
                    "unknown function"
                );
                return Expr::call(func, args);
            }
            let key = if self.take(".") {
                format!("{token}.{}", self.ident()?)
            } else {
                token.into()
            };
            return Ok(Expr::Field(key));
        };
        Ok(Expr::Literal(val))
    }
}

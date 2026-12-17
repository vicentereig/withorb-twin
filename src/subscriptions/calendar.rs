use crate::runtime::Instant;
use anyhow::{Context, Result, ensure};
use chrono::{Datelike, Days, NaiveDate};
use jiff::{Timestamp, civil::DateTime, tz::TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Anchor {
    pub day: u32,
    pub month: u32,
    pub year: i32,
}

#[derive(Clone, Copy)]
pub enum Cycle {
    Months(i64),
    Days(i64),
}

impl Cycle {
    pub fn from_config(config: &Value) -> Result<Self> {
        let n = config["duration"].as_i64().context("duration")?;
        ensure!(n > 0);
        Ok(if config["duration_unit"] == "day" {
            Self::Days(n)
        } else {
            Self::Months(n)
        })
    }
    pub fn phase(phase: &Value) -> Result<Self> {
        let n = phase["duration"].as_i64().context("phase duration")?;
        let factor = match phase["duration_unit"].as_str() {
            Some("daily") => return Ok(Self::Days(n)),
            Some("quarterly") => 3,
            Some("semi_annual") => 6,
            Some("annual") => 12,
            _ => 1,
        };
        Ok(Self::Months(
            n.checked_mul(factor).context("phase duration")?,
        ))
    }
}

pub struct Calendar(TimeZone);
impl Calendar {
    pub fn new(zone: &str) -> Result<Self> {
        let (name, bytes) = jiff_tzdb::get(zone).context("timezone")?;
        Ok(Self(TimeZone::tzif(name, bytes)?))
    }
    pub fn date(&self, at: Instant) -> Result<NaiveDate> {
        let date = self
            .0
            .to_datetime(Timestamp::from_second(at.timestamp())?)
            .date();
        NaiveDate::from_ymd_opt(date.year().into(), date.month() as u32, date.day() as u32)
            .context("date")
    }
    fn local(&self, dt: DateTime) -> Result<Instant> {
        let ts = self.0.to_timestamp(dt)?;
        Instant::from_timestamp(ts.as_second(), ts.subsec_nanosecond() as u32).context("date")
    }
    fn midnight(&self, d: NaiveDate) -> Result<Instant> {
        self.local(DateTime::new(
            d.year().try_into()?,
            d.month() as i8,
            d.day() as i8,
            0,
            0,
            0,
            0,
        )?)
    }
    pub fn parse(&self, s: &str) -> Result<Instant> {
        if s.len() == 10 {
            return self.midnight(s.parse()?);
        }
        if let Ok(at) = s.parse::<Instant>() {
            ensure!(at.timestamp_subsec_nanos() < 1_000_000_000);
            self.date(at)?;
            Ok(at)
        } else {
            self.local(s.parse()?)
        }
    }
    pub fn months(&self, at: Instant, count: i64) -> Result<Instant> {
        let local = self.0.to_datetime(Timestamp::new(
            at.timestamp(),
            at.timestamp_subsec_nanos().try_into()?,
        )?);
        self.local(local.checked_add(jiff::Span::new().months(count))?)
    }
    pub fn days(&self, at: Instant, days: u64) -> Result<Instant> {
        self.midnight(
            self.date(at)?
                .checked_add_days(Days::new(days))
                .context("days")?,
        )
    }
    pub fn anchor(&self, at: Instant, config: &Value, align: bool) -> Result<Anchor> {
        let date = self.date(at)?;
        let mut a = Anchor {
            day: if align { date.day() } else { 1 },
            month: date.month(),
            year: date.year(),
        };
        if !config.is_null() {
            a.day = config["day"].as_u64().context("day")?.try_into()?;
            if !config["month"].is_null() {
                a.month = config["month"].as_u64().context("month")?.try_into()?;
            }
            if !config["year"].is_null() {
                a.year = config["year"].as_i64().context("year")?.try_into()?;
            }
        }
        ensure!(
            (1..=31).contains(&a.day)
                && (1..=12).contains(&a.month)
                && (1..=9999).contains(&a.year)
        );
        Ok(a)
    }
    // Always reconstruct day-of-month from the original anchor. A clamped
    // February boundary must never become the anchor for March.
    fn month(&self, serial: i64, day: u32) -> Result<Instant> {
        let y = serial.div_euclid(12).try_into()?;
        ensure!((1..=9999).contains(&y));
        let m = serial.rem_euclid(12) as u32 + 1;
        let d = (1..=day)
            .rev()
            .find_map(|day| NaiveDate::from_ymd_opt(y, m, day))
            .context("day")?;
        self.midnight(d)
    }
    pub fn period(&self, a: Anchor, c: Cycle, at: Instant) -> Result<(Instant, Instant)> {
        let d = self.date(at)?;
        let origin = i64::from(a.year) * 12 + i64::from(a.month) - 1;
        match c {
            Cycle::Months(n) => {
                let mut m = i64::from(d.year()) * 12 + i64::from(d.month0());
                if self.month(m, a.day)? > at {
                    m -= 1
                }
                let first = m.checked_sub((m - origin).rem_euclid(n)).context("month")?;
                Ok((
                    self.month(first, a.day)?,
                    self.month(first.checked_add(n).context("month")?, a.day)?,
                ))
            }
            Cycle::Days(n) => {
                let base = self.date(self.month(origin, a.day)?)?;
                let offset = (d - base).num_days().rem_euclid(n) as u64;
                let start = self.midnight(d.checked_sub_days(Days::new(offset)).context("day")?)?;
                Ok((start, self.days(start, n as u64)?))
            }
        }
    }
    pub fn phase_end(&self, a: Anchor, phase: &Value, start: Instant) -> Result<Instant> {
        match Cycle::phase(phase)? {
            Cycle::Days(n) => self.days(start, n as u64),
            Cycle::Months(n) => {
                let first = self.date(self.period(a, Cycle::Months(1), start)?.1)?;
                let serial = i64::from(first.year()) * 12 + i64::from(first.month0());
                self.month(serial.checked_add(n - 1).context("duration")?, a.day)
            }
        }
    }
}

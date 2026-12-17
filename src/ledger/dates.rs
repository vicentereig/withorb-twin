use super::*;
use jiff::{Timestamp, civil::Date, tz::TimeZone};

impl Account<'_> {
    fn timezone(&self) -> Result<TimeZone> {
        let (name, data) = jiff_tzdb::get(self.customer["timezone"].as_str().unwrap_or("UTC"))
            .context("unknown zone")?;
        Ok(TimeZone::tzif(name, data)?)
    }

    fn local_date(&self, t: Instant) -> Result<Date> {
        Ok(self
            .timezone()?
            .to_datetime(Timestamp::from_second(t.timestamp())?)
            .date())
    }

    fn midnight(&self, date: Date) -> Result<Instant> {
        let t = self.timezone()?.to_timestamp(date.at(0, 0, 0, 0))?;
        Instant::from_timestamp(t.as_second(), 0).context("date out of range")
    }

    pub(super) fn when(&self, value: &Value) -> Result<Option<Instant>> {
        let Some(s) = value.as_str() else {
            return Ok(None);
        };
        let t = if s.len() == 10 {
            self.midnight(s.parse()?)?
        } else {
            s.parse()?
        };
        Timestamp::from_second(t.timestamp())?;
        Ok(Some(t))
    }

    pub(super) fn calendar(&self, start: Instant, quantity: u32, unit: &str) -> Result<Instant> {
        use jiff::Span;
        let delta = if unit == "month" {
            Span::new().try_months(quantity)?
        } else {
            Span::new().try_days(quantity)?
        };
        self.midnight(self.local_date(start)?.checked_add(delta)?)
    }
}

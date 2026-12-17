//! Volatile, per-Runtime cache. Compare actual inputs, not just revision
//! numbers, which can repeat on different branches of a SQLite checkpoint.
use super::*;
use crate::fixture::sha256;
use std::sync::Mutex;

struct Entry {
    checked: Instant,
    revision: String,
    body: Value,
}
#[derive(Default)]
pub(crate) struct Cache(Mutex<BTreeMap<String, Entry>>);
impl Cache {
    pub(crate) fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
}

impl Snapshot<'_> {
    fn revision(&self, id: &str) -> Result<String> {
        let resources = &self.state.resources;
        let book = resources.get(&format!("ledger.book.{id}"));
        let seats: Vec<_> = self
            .subs
            .iter()
            .map(|s| resources.get(&format!("licenses.subscription.{}", s.id)))
            .collect();
        let metrics: BTreeMap<_, _> = self
            .subs
            .iter()
            .flat_map(|s| &s.intervals)
            .filter_map(|p| p.price["billable_metric"]["id"].as_str())
            .map(|m| (m, metrics::lookup(self.input, self.state, m)))
            .collect();
        let reports: Vec<_> = self.rows.iter().map(|r| (&r.customer, r.event)).collect();
        Ok(sha256(&serde_json::to_vec(&(
            self.subs,
            reports,
            book,
            seats,
            metrics,
            resources.get("catalog"),
        ))?))
    }

    pub(super) fn cached(
        &self,
        owner: &Value,
        windows: &[(usize, Window)],
        opts: Options,
    ) -> Result<(Value, Option<Instant>)> {
        let input = self.input;
        let mut ages = input.headers.get_all("orb-cache-max-age-seconds").iter();
        let age = ages
            .next()
            .map(|v| -> Result<u64> {
                let raw = v.to_str()?;
                ensure!(raw.bytes().all(|b| b.is_ascii_digit()));
                Ok(raw.parse()?)
            })
            .transpose()?;
        ensure!(ages.next().is_none());
        if input
            .headers
            .get("orb-cache-control")
            .is_none_or(|v| v != "cache")
        {
            return Ok((self.daily(windows, opts)?, None));
        }
        let now = self.state.now();
        let id = owner["id"].as_str().context("owner")?;
        let key = sha256(&serde_json::to_vec(&(
            &input.api_key_id,
            input.operation,
            id,
            &input.params,
            &input.query,
            self.currency,
            windows,
            opts.minify,
            opts.nonzero,
            opts.periodic,
        ))?);
        let revision = self.revision(id)?;
        let cache = input.cost_cache;
        if let Some(entry) = cache.0.lock().unwrap().get_mut(&key) {
            if entry.revision == revision {
                entry.checked = now;
                return Ok((entry.body.clone(), Some(now)));
            }
            // In the held fixture the last known fresh instant gives a
            // conservative upper bound on the time since invalidation.
            let elapsed = now - entry.checked;
            if input.flags.get("hold_cost_refresh") == Some(&true)
                && elapsed >= chrono::TimeDelta::zero()
                && age.is_none_or(|n| {
                    n > 0
                        && elapsed
                            .to_std()
                            .is_ok_and(|d| d <= std::time::Duration::from_secs(n))
                })
            {
                return Ok((entry.body.clone(), Some(entry.checked)));
            }
        }
        let body = self.daily(windows, opts)?;
        let mut entries = cache.0.lock().unwrap();
        if entries.len() >= 32 {
            entries.pop_first();
        }
        entries.insert(
            key,
            Entry {
                revision,
                checked: now,
                body: body.clone(),
            },
        );
        Ok((body, Some(now)))
    }
}

use super::{Input, Reply, json, validation};
use crate::{fixture::sha256, runtime::Instant};
use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;

type Position = (Instant, String);

impl Input<'_> {
    pub(crate) fn token(&self, position: &Position) -> Result<String> {
        let mut pairs = self.sorted_pairs();
        pairs.retain(|(k, _)| !matches!(*k, "cursor" | "limit"));
        let digest = sha256(&serde_json::to_vec(&(
            self.scope,
            self.operation,
            self.path,
            pairs,
            "created_at,id:desc",
            position,
        ))?);
        Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(&(position, digest))?))
    }

    // Computed series can seek to the next page without building every row.
    pub(crate) fn page_window(&self) -> Result<(usize, Option<Position>), Reply> {
        let limit = self
            .param("limit")
            .unwrap_or("20")
            .parse::<usize>()
            .map_err(|_| validation("limit"))?;
        let maximum = if self.path.ends_with("/credits/ledger") {
            1000
        } else {
            100
        };
        if !(1..=maximum).contains(&limit) {
            return Err(validation("limit"));
        }
        let mut after = None;
        if let Some(cursor) = self.param("cursor") {
            let Some((position, _)) = URL_SAFE_NO_PAD
                .decode(cursor)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<(Position, String)>(&bytes).ok())
            else {
                return Err(validation("cursor"));
            };
            if self.token(&position).as_deref().ok() != Some(cursor) {
                return Err(validation("cursor"));
            }
            after = Some(position);
        }
        Ok((limit, after))
    }

    /// Apply domain filters before calling this helper. The keyset does not
    /// require the preceding row to still exist in the collection.
    pub fn page(&self, rows: impl IntoIterator<Item = Value>) -> Result<Reply> {
        let (limit, after) = match self.page_window() {
            Ok(window) => window,
            Err(error) => return Ok(error),
        };
        let mut data = Vec::new();
        for row in rows {
            let position = (
                serde_json::from_value::<Instant>(row["created_at"].clone())?,
                row["id"].as_str().context("Missing row ID")?.to_owned(),
            );
            if after.as_ref().is_none_or(|key| position < *key) {
                data.push((position, row));
            }
        }
        data.sort_unstable_by(|a, b| b.0.cmp(&a.0));
        let more = data.len() > limit;
        data.truncate(limit);
        let next = if more {
            Some(self.token(&data[limit - 1].0)?)
        } else {
            None
        };
        let rows: Vec<_> = data.into_iter().map(|(_, row)| row).collect();
        Ok(json(
            200,
            json!({"data":rows,"pagination_metadata":{"has_more":more,"next_cursor":next}}),
        ))
    }
}

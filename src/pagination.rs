//! Exclusive keyset pagination for timeline candidates.

use url::Url;

const MAX_BATCHES: usize = 8;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Cursor {
    // The status ID breaks ties and remains the external cursor in Link.
    order: i64,
    id: i64,
}

impl Cursor {
    pub fn new(id: i64) -> Option<Self> {
        Self::ordered(id, id)
    }

    pub(crate) fn ordered(order: i64, id: i64) -> Option<Self> {
        (order > 0 && id > 0).then_some(Self { order, id })
    }

    pub(crate) fn order(self) -> i64 {
        self.order
    }

    pub fn get(self) -> i64 {
        self.id
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Scan {
    pub above: Option<Cursor>,
    pub below: Option<Cursor>,
    pub ascending: bool,
    pub limit: usize,
}

impl Scan {
    pub fn contains(&self, id: Cursor) -> bool {
        self.above.is_none_or(|lower| id > lower) && self.below.is_none_or(|upper| id < upper)
    }
}

pub struct Request {
    scan: Scan,
    since: Option<Cursor>,
    limit: usize,
}

#[derive(Debug)]
pub enum PageError<E> {
    Source(E),
    InvalidBatch,
}

pub struct Page<T> {
    pub items: Vec<T>,
    newest: Option<Cursor>,
    oldest: Option<Cursor>,
    limit: usize,
}

impl Request {
    /// Read pagination fields from a raw query. Other fields belong to the endpoint.
    pub fn parse(query: &str) -> Option<Self> {
        Self::parse_limit(query, false)
    }

    // Elk requests 1000 list members. Keep the same bounded page and Link contract.
    pub(crate) fn list_members(query: &str) -> Option<Self> {
        Self::parse_limit(query, true)
    }

    fn parse_limit(query: &str, clamp: bool) -> Option<Self> {
        let (mut max, mut since, mut min, mut limit) = (None, None, None, None);
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            let slot = match key.as_ref() {
                "max_id" => &mut max,
                "since_id" => &mut since,
                "min_id" => &mut min,
                "limit" => &mut limit,
                _ => continue,
            };
            let n = value.parse::<i64>().ok()?;
            if slot.is_some() || value != n.to_string() {
                return None;
            }
            *slot = Some(Cursor::new(n)?);
        }
        let limit = limit.map_or(20, Cursor::get);
        let limit = if clamp { limit.min(40) } else { limit };
        (limit <= 40).then_some(Self {
            scan: Scan {
                above: min,
                below: max,
                ascending: min.is_some(),
                limit: limit as usize,
            },
            since,
            limit: limit as usize,
        })
    }

    /// Only plain descending requests can extend a remote history.
    pub(crate) fn history(&self) -> Option<Option<Cursor>> {
        (self.scan.above.is_none() && self.since.is_none()).then_some(self.scan.below)
    }

    pub(crate) fn bounds(&self) -> impl Iterator<Item = i64> {
        [self.scan.above, self.since, self.scan.below]
            .into_iter()
            .flatten()
            .map(Cursor::get)
    }

    // Resolve both lower bounds before choosing the stricter one. A
    // numerically larger boost ID can represent an older original.
    pub(crate) fn order_by_original(&mut self, boosts: &[(i64, i64)]) {
        for bound in [&mut self.scan.above, &mut self.since, &mut self.scan.below]
            .into_iter()
            .flatten()
        {
            if let Some((_, original)) = boosts.iter().find(|(id, _)| *id == bound.id) {
                bound.order = *original;
            }
        }
    }

    // A profile backfill can cross three 20-item outbox pages full of boosts
    // whose originals are hidden. SQL skips other filtered rows, but even a
    // one-item client page must be able to scan past these.
    pub(crate) fn filtered_profile(mut self, filtered: bool) -> Self {
        if filtered {
            self.scan.limit = self.scan.limit.max(60_usize.div_ceil(MAX_BATCHES));
        }
        self
    }

    /// Fetch unique keys in scan order, including rejected rows as (key, None).
    /// A short batch signals exhaustion. Only supply authorized values as Some.
    pub async fn page<T, E>(
        self,
        mut fetch: impl AsyncFnMut(Scan) -> Result<Vec<(Cursor, Option<T>)>, E>,
    ) -> Result<Page<T>, PageError<E>> {
        let mut scan = self.scan;
        scan.above = scan.above.max(self.since);
        let mut page = Page {
            items: Vec::with_capacity(self.limit),
            newest: None,
            oldest: None,
            limit: self.limit,
        };
        for _ in 0..MAX_BATCHES {
            if matches!((scan.above,scan.below),(Some(lo),Some(hi)) if lo >= hi) {
                break;
            }
            let rows = fetch(scan).await.map_err(PageError::Source)?;
            if rows.len() > scan.limit {
                return Err(PageError::InvalidBatch);
            }
            let exhausted = rows.len() < scan.limit;
            for (id, item) in rows {
                if !scan.contains(id) {
                    return Err(PageError::InvalidBatch);
                }
                if scan.ascending {
                    scan.above = Some(id);
                } else {
                    scan.below = Some(id);
                }
                if let Some(item) = item {
                    page.newest = page.newest.max(Some(id));
                    page.oldest = Some(page.oldest.map_or(id, |old| old.min(id)));
                    page.items.push(item);
                    if page.items.len() == page.limit {
                        break;
                    }
                }
            }
            if exhausted || page.items.len() == page.limit {
                break;
            }
        }
        if scan.ascending {
            page.items.reverse();
        }
        Ok(page)
    }
}

impl<T> Page<T> {
    /// HTTP Link value. Supply a trusted endpoint with only validated filters,
    /// excluding credentials and pagination parameters.
    pub fn link(&self, endpoint: &Url) -> Option<String> {
        let target = |key: &str, id: Cursor| {
            let mut url = endpoint.clone();
            url.query_pairs_mut()
                .append_pair("limit", &self.limit.to_string())
                .append_pair(key, &id.get().to_string());
            url
        };
        Some(format!(
            r#"<{}>; rel="next", <{}>; rel="prev""#,
            target("max_id", self.oldest?),
            target("min_id", self.newest?)
        ))
    }
}

#[cfg(test)]
mod tests;

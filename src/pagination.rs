//! Exclusive keyset pagination for timeline candidates.

use std::time::{Duration, Instant};

use url::Url;

const MAX_BATCHES: usize = 8;
/// A window of candidates grows up to this size.
const MAX_SPAN: usize = 4096;
/// Start no further batch after this time. The page then leads on from there.
const BUDGET: Duration = Duration::from_secs(1);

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
    /// How many candidates a source may check that rejects some of them itself.
    /// Most pages need one small window. A long run of rejected ones is passed
    /// in ever larger steps.
    pub span: usize,
}

/// What a source found in one step
pub struct Batch<T> {
    /// Unique keys in scan order, including rejected rows as (key, None). Only
    /// supply authorized values as Some.
    pub rows: Vec<(Cursor, Option<T>)>,
    /// Whether candidates can follow. Without an answer a short batch is the end.
    pub more: Option<bool>,
}

impl<T> FromIterator<(Cursor, Option<T>)> for Batch<T> {
    fn from_iter<I: IntoIterator<Item = (Cursor, Option<T>)>>(rows: I) -> Self {
        Self {
            rows: rows.into_iter().collect(),
            more: None,
        }
    }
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
        Self::parse_limit(query, 20, 40, false, false)
    }

    /// The reference's size for lists of staff. A larger limit counts as the highest.
    /// Everything comes after 0, so `min_id=0` begins with the very first one.
    pub(crate) fn staff(query: &str) -> Option<Self> {
        Self::parse_limit(query, 100, 200, true, true)
    }

    pub(crate) fn domain_blocks(query: &str) -> Option<Scan> {
        Some(Self::parse_limit(query, 100, 500, true, true)?.closest())
    }

    /// The reference uses the closest newer page whenever min_id is present.
    pub(crate) fn closest(self) -> Scan {
        if self.scan.ascending {
            self.scan
        } else {
            self.single()
        }
    }

    // Elk requests 1000 list members. Keep the same bounded page and Link contract.
    pub(crate) fn list_members(query: &str) -> Option<Self> {
        Self::parse_limit(query, 20, 40, true, false)
    }

    fn parse_limit(query: &str, usual: i64, most: i64, clamp: bool, first: bool) -> Option<Self> {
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
            let start = first && n == 0 && matches!(key.as_ref(), "since_id" | "min_id");
            let bound = Cursor::new(n);
            if bound.is_none() && !start {
                return None;
            }
            *slot = Some(bound);
        }
        let limit = limit.flatten().map_or(usual, Cursor::get);
        let limit = if clamp { limit.min(most) } else { limit };
        (limit <= most).then_some(Self {
            scan: Scan {
                above: min.flatten(),
                below: max.flatten(),
                ascending: min.is_some(),
                limit: limit as usize,
                span: (2 * limit as usize).max(40),
            },
            since: since.flatten(),
            limit: limit as usize,
        })
    }

    /// Only plain descending requests can extend a remote history.
    pub(crate) fn history(&self) -> Option<Option<Cursor>> {
        (self.scan.above.is_none() && self.since.is_none()).then_some(self.scan.below)
    }

    /// The whole page for a source that needs only one query.
    pub(crate) fn single(self) -> Scan {
        let mut scan = self.scan;
        scan.above = scan.above.max(self.since);
        scan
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

    /// Read up to `limit` rows at a time until the page is full. A source that
    /// checks a window of `span` candidates itself returns only what fits, and
    /// at the end the last candidate to say how far it came.
    pub async fn page<T, E>(
        self,
        mut fetch: impl AsyncFnMut(Scan) -> Result<Batch<T>, E>,
    ) -> Result<Page<T>, PageError<E>> {
        let started = Instant::now();
        let limit = self.limit;
        let mut scan = self.single();
        let mut page = Page {
            items: Vec::with_capacity(limit),
            newest: None,
            oldest: None,
            limit,
        };
        let mut reached = None;
        for _ in 0..MAX_BATCHES {
            if matches!((scan.above,scan.below),(Some(lo),Some(hi)) if lo >= hi) {
                reached = None;
                break;
            }
            let Batch { rows, more } = fetch(scan).await.map_err(PageError::Source)?;
            if rows.len() > scan.limit {
                return Err(PageError::InvalidBatch);
            }
            let more = more.unwrap_or(rows.len() == scan.limit);
            reached = None;
            for (id, item) in rows {
                if !scan.contains(id) {
                    return Err(PageError::InvalidBatch);
                }
                if scan.ascending {
                    scan.above = Some(id);
                } else {
                    scan.below = Some(id);
                }
                reached = Some(id);
                if let Some(item) = item {
                    page.newest = page.newest.max(Some(id));
                    page.oldest = Some(page.oldest.map_or(id, |old| old.min(id)));
                    page.items.push(item);
                    if page.items.len() == page.limit {
                        break;
                    }
                }
            }
            if !more {
                reached = None;
            }
            if reached.is_none() || page.items.len() == page.limit || started.elapsed() > BUDGET {
                break;
            }
            scan.span = (4 * scan.span).min(MAX_SPAN);
        }
        if let Some(reached) = reached {
            // Go on behind the rejected rows, or a client that sees a short
            // page would have them checked again.
            page.lead_on(reached);
            let end = if scan.ascending {
                &mut page.newest
            } else {
                &mut page.oldest
            };
            *end = Some(reached);
        }
        if scan.ascending {
            page.items.reverse();
        }
        Ok(page)
    }
}

impl<T> Page<T> {
    /// A page without links ends a list. Link past what was searched if more
    /// can follow.
    pub(crate) fn lead_on(&mut self, reached: Cursor) {
        if self.oldest.is_none() {
            (self.newest, self.oldest) = (Some(reached), Some(reached));
        }
    }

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

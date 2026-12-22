//! Post-search syntax and cost controls. Eligibility is a separate input.
use chrono::NaiveDate;
use chrono_tz::Tz;
use sqlx::{Connection, PgPool, Postgres, QueryBuilder};
use std::time::Duration;
use tokio::sync::Semaphore;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    TooLarge,
    Busy,
    Unavailable,
}

use Error::{Invalid, TooLarge, Unavailable};

/// Intentionally no Debug or Display for any type holding search terms.
pub struct Search {
    scope: Scope,
    clauses: Vec<(bool, Predicate)>,
    limit: u32,
    offset: u32,
}

enum Scope {
    Both,
    Public,
    Library,
}

enum Predicate {
    Term(String),
    Phrase(String),
    Tag(String),
    Author(String),
    Property(String),
    Language(String),
    Date(Comparison, Tz, NaiveDate),
}

enum Comparison {
    Before,
    During,
    After,
}

fn handle(value: &str, domain: &str) -> Result<String, Error> {
    let value = value
        .strip_prefix('@')
        .unwrap_or(value)
        .to_ascii_lowercase();
    let (name, host) = value.split_once('@').unwrap_or((&value, domain));
    if name.is_empty()
        || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        || !crate::config::canonical_host(host)
    {
        return Err(Invalid);
    }
    Ok(format!("{name}@{host}"))
}

fn filter(key: &str, value: &str, me: &str, domain: &str, zone: Tz) -> Result<Predicate, Error> {
    let value = value.to_ascii_lowercase();
    let v = value.as_str();
    Ok(match key.to_ascii_lowercase().as_str() {
        "from" if v == "me" => Predicate::Author(me.into()),
        "from" => Predicate::Author(handle(v, domain)?),
        "has"
            if matches!(
                v,
                "media" | "image" | "video" | "audio" | "poll" | "link" | "embed"
            ) =>
        {
            Predicate::Property(value)
        }
        "is" if matches!(v, "reply" | "sensitive" | "quote") => Predicate::Property(value),
        "language" => {
            let mut parts = v.split('-');
            let lang = parts.next().ok_or(Invalid)?;
            if !(2..=3).contains(&lang.len())
                || !lang.bytes().all(|b| b.is_ascii_alphabetic())
                || parts.any(|p| {
                    !(2..=8).contains(&p.len()) || !p.bytes().all(|b| b.is_ascii_alphanumeric())
                })
            {
                return Err(Invalid);
            }
            Predicate::Language(value)
        }
        op @ ("before" | "after" | "during") => {
            let date = v.parse::<NaiveDate>().map_err(|_| Invalid)?;
            if v.len() != 10
                || !v.starts_with(|c: char| c.is_ascii_digit())
                || v.starts_with("0000")
                || date.to_string() != v
            {
                return Err(Invalid);
            }
            let cmp = match op {
                "before" => Comparison::Before,
                "after" => Comparison::After,
                _ => Comparison::During,
            };
            Predicate::Date(cmp, zone, date)
        }
        _ => return Err(Invalid),
    })
}

impl Search {
    /// Supply the authenticated acting account's local username and instance domain.
    pub fn parse(
        input: &str,
        username: &str,
        domain: &str,
        timezone: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Self, Error> {
        if input.len() > 1024 || !(1..=40).contains(&limit) || offset > 1000 {
            return Err(TooLarge);
        }
        if input.contains('\0') {
            return Err(Invalid);
        }
        let zone = timezone.and_then(|s| s.parse().ok()).unwrap_or(Tz::UTC);
        let me = handle(username, domain)?;
        let mut scope = Scope::Both;
        let mut clauses = Vec::new();
        let mut positive = false;
        let mut rest = input.trim_start();
        let mut count = 0;
        while !rest.is_empty() {
            count += 1;
            if count > 16 {
                return Err(TooLarge);
            }
            let negative = rest.starts_with('-');
            rest = rest.strip_prefix(['+', '-']).unwrap_or(rest);
            let predicate = if let Some(body) = rest.strip_prefix('"') {
                let (phrase, tail) = body.split_once('"').ok_or(Invalid)?;
                if phrase.trim().is_empty()
                    || !(tail.is_empty() || tail.starts_with(char::is_whitespace))
                {
                    return Err(Invalid);
                }
                rest = tail.trim_start();
                Predicate::Phrase(phrase.into())
            } else {
                let (word, tail) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                rest = tail.trim_start();
                if word.is_empty() || word.contains('"') || word.starts_with(['+', '-']) {
                    return Err(Invalid);
                }
                if let Some(tag) = word.strip_prefix('#') {
                    if tag.chars().count() > 100
                        || !tag.chars().any(char::is_alphabetic)
                        || !tag.chars().all(|c| c.is_alphanumeric() || c == '_')
                    {
                        return Err(Invalid);
                    }
                    Predicate::Tag(tag.into())
                } else if word.starts_with("https://")
                    || word.starts_with("http://")
                    || (word.starts_with(':') && word.ends_with(':') && word.len() > 2)
                {
                    Predicate::Term(word.into())
                } else if let Some((key, value)) = word.split_once(':') {
                    if key.eq_ignore_ascii_case("in") {
                        if negative || !matches!(scope, Scope::Both) {
                            return Err(Invalid);
                        }
                        scope = match value {
                            "public" => Scope::Public,
                            "library" => Scope::Library,
                            _ => return Err(Invalid),
                        };
                        continue;
                    }
                    filter(key, value, &me, domain, zone)?
                } else {
                    Predicate::Term(word.into())
                }
            };
            positive |= !negative
                && match &predicate {
                    Predicate::Term(_) | Predicate::Phrase(_) | Predicate::Tag(_) => true,
                    Predicate::Author(name) => name == &me,
                    _ => false,
                };
            clauses.push((negative, predicate));
        }
        if !positive && !matches!(scope, Scope::Library) {
            return Err(Invalid);
        }
        Ok(Self {
            scope,
            clauses,
            limit,
            offset,
        })
    }

    fn append(&self, sql: &mut QueryBuilder<Postgres>) {
        sql.push(match self.scope {
            Scope::Both => " AND (s.public_entry OR s.library)",
            Scope::Public => " AND s.public_entry",
            Scope::Library => " AND s.library",
        });
        for (negative, predicate) in &self.clauses {
            sql.push(" AND (");
            match predicate {
                Predicate::Term(text) | Predicate::Phrase(text) => {
                    sql.push(if matches!(predicate, Predicate::Phrase(_)) {
                        "s.terms @@ phraseto_tsquery('simple',"
                    } else {
                        "s.terms @@ plainto_tsquery('simple',"
                    })
                    .push_bind(text)
                    .push(")");
                }
                Predicate::Tag(tag) => {
                    sql.push("EXISTS (SELECT FROM fedis.post_tags t WHERE t.post_id=s.id AND t.tag=fedis.tag_name(").push_bind(tag).push("))");
                }
                Predicate::Author(name) => {
                    sql.push("s.author_handle=").push_bind(name);
                }
                Predicate::Property(prop) => {
                    sql.push_bind(prop).push("=ANY(s.properties)");
                }
                Predicate::Language(lang) => {
                    sql.push("lower(s.language)=").push_bind(lang);
                }
                Predicate::Date(cmp, zone, date) => {
                    sql.push("(s.published_at AT TIME ZONE ")
                        .push_bind(zone.name())
                        .push(")::date")
                        .push(match cmp {
                            Comparison::Before => "<",
                            Comparison::After => ">",
                            Comparison::During => "=",
                        })
                        .push_bind(date.to_string())
                        .push("::date");
                }
            }
            sql.push(if *negative { ") IS NOT TRUE" } else { ")" });
        }
        sql.push(" ORDER BY s.id DESC LIMIT ")
            .push_bind(i64::from(self.limit))
            .push(" OFFSET ")
            .push_bind(i64::from(self.offset));
    }
}

/// Share one executor per application pool. Reserve capacity for other work.
pub struct Executor {
    pool: PgPool,
    slots: Semaphore,
}

impl Executor {
    pub fn new(pool: PgPool) -> Self {
        let capacity = pool
            .options()
            .get_max_connections()
            .saturating_sub(1)
            .min(2);
        Self {
            pool,
            slots: Semaphore::new(capacity as usize),
        }
    }

    /// The caller supplies a trusted SELECT s.id FROM ... s WHERE (access)
    /// with all live authorization checks, one row per original post.
    pub async fn ids(
        &self,
        search: &Search,
        mut sql: QueryBuilder<Postgres>,
    ) -> Result<Vec<i64>, Error> {
        let _slot = self.slots.try_acquire().map_err(|_| Error::Busy)?;
        search.append(&mut sql);
        tokio::time::timeout(Duration::from_secs(2), async {
            let mut conn = self.pool.acquire().await.map_err(|_| Unavailable)?;
            let mut tx = conn.begin().await.map_err(|_| Unavailable)?;
            sqlx::query("SET LOCAL statement_timeout = '750ms'")
                .execute(&mut *tx)
                .await
                .map_err(|_| Unavailable)?;
            let rows = sql
                .build_query_scalar()
                .persistent(false)
                .fetch_all(&mut *tx)
                .await
                .map_err(|_| Unavailable)?;
            tx.commit().await.map_err(|_| Unavailable)?;
            Ok(rows)
        })
        .await
        .map_err(|_| Unavailable)?
    }
}

#[cfg(test)]
mod tests;

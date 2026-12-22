//! Local federation rules. Recheck against the current policy on each attempt,
//! including redirects. Transport address validation is a separate step.

use std::collections::HashMap;
use url::{Host, Url};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    #[default]
    Noop,
    Silence,
    Suspend,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Restrictions {
    pub severity: Severity,
    pub reject_media: bool,
    pub reject_reports: bool,
}

impl Restrictions {
    fn combine(&mut self, other: Self) {
        self.severity = self.severity.max(other.severity);
        self.reject_media |= other.reject_media;
        self.reject_reports |= other.reject_reports;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Federation,
    Media,
    Report,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denial {
    InvalidDomain,
    InvalidOrigin,
    Restricted,
}

#[derive(Default)]
pub struct Policy {
    rules: HashMap<String, Restrictions>,
}

fn canonical(name: &str) -> Result<&str, Denial> {
    let name = name.strip_suffix('.').unwrap_or(name);
    crate::config::canonical_host(name)
        .then_some(name)
        .ok_or(Denial::InvalidDomain)
}

pub(crate) fn normalize(name: &str) -> Result<String, Denial> {
    let Ok(Host::Domain(ascii)) = Host::parse(name) else {
        return Err(Denial::InvalidDomain);
    };
    canonical(&ascii).map(str::to_owned)
}

impl Policy {
    pub(crate) fn search_denials(&self) -> Vec<String> {
        self.rules
            .iter()
            .filter(|(_, r)| r.severity != Severity::Noop)
            .map(|(name, _)| name.clone())
            .collect()
    }
    /// Replace the rule at exactly this DNS name, or remove it with None.
    pub fn set(&mut self, name: &str, rule: Option<Restrictions>) -> Result<(), Denial> {
        let key = normalize(name)?;
        if let Some(rule) = rule {
            self.rules.insert(key, rule);
        } else {
            self.rules.remove(&key);
        }
        Ok(())
    }

    /// Ports and paths cannot narrow a domain restriction.
    pub fn evaluate(&self, url: &Url) -> Result<Restrictions, Denial> {
        if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
            return Err(Denial::InvalidOrigin);
        }
        let mut name = canonical(url.domain().ok_or(Denial::InvalidOrigin)?)?;
        let mut result = Restrictions::default();
        loop {
            if let Some(rule) = self.rules.get(name) {
                result.combine(*rule);
            }
            let Some((_, parent)) = name.split_once('.') else {
                return Ok(result);
            };
            name = parent;
        }
    }

    /// Check both origins immediately before an operation. Silence is returned
    /// for visibility decisions and does not by itself stop federation.
    pub fn check(
        &self,
        actor: &Url,
        destination: &Url,
        operation: Operation,
    ) -> Result<Restrictions, Denial> {
        let mut rules = self.evaluate(actor)?;
        rules.combine(self.evaluate(destination)?);
        if rules.severity == Severity::Suspend
            || (operation == Operation::Media && rules.reject_media)
            || (operation == Operation::Report && rules.reject_reports)
        {
            return Err(Denial::Restricted);
        }
        Ok(rules)
    }
}

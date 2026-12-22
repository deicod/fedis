use percent_encoding::percent_decode_str;
use std::{env, net::SocketAddr};
use url::{Host, Url};

/// HTTP bind address for serve. Non-loopback listeners require explicit configuration.
pub fn listen_addr() -> Result<SocketAddr, &'static str> {
    let Some(value) = env::var_os("FEDIS_LISTEN_ADDR") else {
        return Ok(([127, 0, 0, 1], 8080).into());
    };
    value
        .to_str()
        .and_then(|value| value.parse::<SocketAddr>().ok())
        .filter(|addr| addr.port() != 0)
        .ok_or("FEDIS_LISTEN_ADDR must be an IP address with a nonzero port")
}

// Only static diagnostics cross the configuration boundary, even under Debug.
pub fn validate<'a>(
    domain: Option<&'a str>,
    database: Option<&'a str>,
) -> Result<(&'a str, &'a str), &'static str> {
    let Some(domain) = domain.filter(|name| canonical_host(name)) else {
        return Err("FEDIS_DOMAIN must be a canonical lowercase DNS hostname");
    };
    let Some(database) = database.filter(|url| postgres_url(url)) else {
        return Err(
            "DATABASE_URL must be a PostgreSQL URL with a user, password, host and database",
        );
    };
    Ok((domain, database))
}

pub(crate) fn canonical_host(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
        })
        && matches!(Host::parse(name), Ok(Host::Domain(parsed)) if parsed == name)
}

fn valid_component(value: &str) -> bool {
    value.split('%').skip(1).all(|part| {
        part.as_bytes()
            .get(..2)
            .is_some_and(|hex| hex.iter().all(u8::is_ascii_hexdigit))
    }) && percent_decode_str(value)
        .decode_utf8()
        .is_ok_and(|s| !s.is_empty() && !s.contains(char::is_control))
}

fn postgres_url(raw: &str) -> bool {
    if raw.contains(char::is_whitespace)
        || raw.contains(char::is_control)
        || raw.contains(['\\', '?', '#'])
    {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !matches!(url.scheme(), "postgres" | "postgresql") || url.port() == Some(0) {
        return false;
    }
    // Require one explicit database and reject paths normalized by the URL parser.
    let Some((authority, database)) = raw
        .split_once("://")
        .and_then(|(_, rest)| rest.split_once('/'))
    else {
        return false;
    };
    let host_ok = match url.host() {
        Some(Host::Ipv6(_)) => true,
        Some(Host::Domain(host)) => {
            canonical_host(&host.to_ascii_lowercase()) || host.parse::<std::net::Ipv4Addr>().is_ok()
        }
        _ => false,
    };
    host_ok
        && !authority.ends_with(':')
        && authority.matches('@').count() == 1
        && valid_component(url.username())
        && url.password().is_some_and(valid_component)
        && !database.contains('/')
        && url.path().strip_prefix('/') == Some(database)
        && valid_component(database)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_dns_names_only() {
        assert!(canonical_host("my-1.social.example"));
        for name in [
            "",
            "Social.example",
            "social.example.",
            "a..b",
            "-a.b",
            "a-.b",
            "a_b",
            "https://a.b",
            "a.b:443",
            "user@a.b",
            "a.b/path",
            "a.b?x",
            "a.b#x",
            " a.b",
            "127.0.0.1",
            "[::1]",
            "127.1",
            &"a".repeat(64),
            &"abc.".repeat(64),
        ] {
            assert!(!canonical_host(name), "{name}");
        }
    }

    #[test]
    fn require_explicit_postgres_credentials_and_target() {
        for url in [
            "postgres://user:p%40ss@127.0.0.1:5432/db",
            "postgresql://role:pass@[::1]/db",
        ] {
            assert!(postgres_url(url));
        }
        for url in [
            "",
            "mysql://u:p@host/db",
            "postgres://host/db",
            "postgres://:p@host/db",
            "postgres://u@host/db",
            "postgres://u:@host/db",
            "postgres://u:p@/db",
            "postgres://u:p@host",
            "postgres://u:p@host/",
            "postgres://u:p@host:0/db",
            "postgres://u:p@host/db#x",
            "postgres://u:p@host/db?user=",
            "postgres://u:%zz@host/db",
            "postgres://u:%00@host/db",
            "postgres://u:p@host/a/../db",
            "postgres://u:p@host/..",
            "postgres://u:p@bad host/db",
        ] {
            assert!(!postgres_url(url), "{url}");
        }
    }

    #[test]
    fn diagnostics_never_include_credentials() {
        let error = validate(
            Some("social.example"),
            Some("postgres://u:synthetic-secret@host:bad/db"),
        )
        .unwrap_err();
        assert!(!format!("{error} {error:?}").contains("synthetic-secret"));
    }
}

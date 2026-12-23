use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header::*},
    middleware::{Next, from_fn_with_state},
    response::{IntoResponse, Response},
};
use std::io;
use url::Url;

fn parse_origin(raw: &str) -> Option<HeaderValue> {
    let url = Url::parse(raw).ok()?;
    if raw.contains('*')
        || url.scheme() != "https"
        || url.port() == Some(0)
        || url.origin().ascii_serialization() != raw
    {
        return None;
    }
    HeaderValue::from_str(raw).ok()
}

pub(super) fn configured(app: Router) -> io::Result<Router> {
    let Some(value) = std::env::var_os("FEDIS_ELK_ORIGIN") else {
        return Ok(app);
    };
    let origin = value.to_str().and_then(parse_origin).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "FEDIS_ELK_ORIGIN must be a canonical HTTPS origin",
        )
    })?;
    // Wrap the complete router. Axum sets Allow after individual route layers run.
    Ok(Router::new()
        .fallback_service(app)
        .layer(from_fn_with_state(origin, handle)))
}

fn client(path: &str) -> bool {
    matches!(
        path,
        "/.well-known/oauth-authorization-server"
            | "/nodeinfo/2.0" // Elk probes this even on servers without NodeInfo.
            | "/oauth/token"
            | "/oauth/revoke"
            | "/oauth/userinfo"
    ) || (path.starts_with("/api/v1/") || path.starts_with("/api/v2/"))
        && !path.starts_with("/api/v1/admin/")
        && !path.starts_with("/api/v2/admin/")
}

const HEADERS: &str = "Authorization, Content-Type, Idempotency-Key";

fn preflight(headers: &HeaderMap) -> Option<HeaderValue> {
    let mut methods = headers.get_all(ACCESS_CONTROL_REQUEST_METHOD).iter();
    let method = methods.next()?;
    if methods.next().is_some()
        || !matches!(
            method.as_bytes(),
            b"GET" | b"POST" | b"PUT" | b"DELETE" | b"PATCH"
        )
    {
        return None;
    }
    for value in headers.get_all(ACCESS_CONTROL_REQUEST_HEADERS) {
        for name in value.to_str().ok()?.split(',') {
            if !HEADERS
                .split(", ")
                .any(|allowed| allowed.eq_ignore_ascii_case(name.trim()))
            {
                return None;
            }
        }
    }
    Some(method.clone())
}

async fn handle(State(origin): State<HeaderValue>, request: Request, next: Next) -> Response {
    if !client(request.uri().path()) {
        return next.run(request).await;
    }
    let headers = request.headers();
    let allowed = headers.get_all(ORIGIN).iter().eq([&origin]);
    let options = request.method() == Method::OPTIONS;
    let requested = if options && allowed {
        preflight(headers)
    } else {
        None
    };
    // Dispatch OPTIONS unchanged. Only the method rejection can become a grant.
    let mut response = next.run(request).await;
    if options {
        if let Some(method) = requested.filter(|method| {
            response.status() == StatusCode::METHOD_NOT_ALLOWED
                && response
                    .headers()
                    .get(ALLOW)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|list| list.split(',').any(|m| m.trim() == method))
        }) {
            response = StatusCode::NO_CONTENT.into_response();
            let headers = response.headers_mut();
            headers.insert(ACCESS_CONTROL_ALLOW_METHODS, method);
            headers.insert(
                ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(HEADERS),
            );
            headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        }
        response.headers_mut().append(
            VARY,
            HeaderValue::from_static(
                "Access-Control-Request-Method, Access-Control-Request-Headers",
            ),
        );
    } else if allowed {
        let headers = response.headers_mut();
        headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.insert(
            ACCESS_CONTROL_EXPOSE_HEADERS,
            HeaderValue::from_static("Link"),
        );
    }
    response
        .headers_mut()
        .append(VARY, HeaderValue::from_static("Origin"));
    response
}

#[test]
fn one_serialized_https_origin() {
    assert!(parse_origin("https://elk.test:8443").is_some());
    for invalid in [
        "*",
        "https://*.test",
        "null",
        "http://elk.test",
        "https://elk.test/",
        "https://user@elk.test",
        "https://elk.test:443",
        "https://elk.test:0",
        "https://elk.test?x",
        "https://elk.test#x",
        "https://elk.test https://other.test",
    ] {
        assert!(parse_origin(invalid).is_none());
    }
}

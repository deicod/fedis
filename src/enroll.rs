use crate::{Instance, session, web};
use axum::{
    body::Bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
};

pub async fn signup(State(instance): State<Instance>) -> Result<Response, StatusCode> {
    if !instance.signup_enabled().await {
        return Err(StatusCode::NOT_FOUND);
    }
    Ok(browser_page(include_str!("signup.html").into()).into_response())
}

pub async fn page() -> impl IntoResponse {
    browser_page(with_recovery(include_str!("enroll.html"), web::offered()))
}

/// Lead whoever lost the passkey on. The pages for that belong to the client.
/// The second link appears after every failed sign-in, whatever the reason.
pub(super) fn with_recovery(html: &str, offered: bool) -> String {
    let links = r#"<p class="lost"><a href="/recover">I can't sign in any more</a></p>
  <p id="decided" class="lost" hidden><a href="/appeal">Read decisions about my profile or login</a></p>"#;
    html.replace("<!-- recovery -->", if offered { links } else { "" })
}

fn browser_page(html: String) -> impl IntoResponse {
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'none'",
            ),
        ],
        Html(html),
    )
}

pub async fn script() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        include_str!("enroll.js"),
    )
}

/// The font face of the client's basics names this file relative to the styles.
pub const TYPEFACE: &str = "/typeface/atkinson-hyperlegible-next-latin-wght-normal.woff2";

/// These pages look like the client, even where nobody has built or wants it.
pub async fn styles() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        concat!(
            include_str!("../web/src/parts/tokens.css"),
            include_str!("../web/src/parts/base.css"),
            include_str!("pages.css")
        ),
    )
}

pub async fn typeface() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "font/woff2"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "public, max-age=604800"),
        ],
        include_bytes!(
            "../web/src/parts/typeface/atkinson-hyperlegible-next-latin-wght-normal.woff2"
        )
        .as_slice(),
    )
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Inspection {
    user: String,
}

pub async fn inspect(
    State(instance): State<Instance>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<impl IntoResponse, StatusCode> {
    let (id, request) = session::json_post::<Inspection>(&headers, &instance.domain, &body)?;
    let person = request
        .user
        .parse::<i64>()
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let event: Option<String> = sqlx::query_scalar("SELECT fedis.inspect_appointment($1,$2)")
        .bind(session::digest(&id))
        .bind(person)
        .fetch_one(&instance.pool)
        .await
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        event.ok_or(StatusCode::FORBIDDEN)?,
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn sign_in_leads_to_recovery_only_with_the_client() {
        for html in [
            include_str!("enroll.html"),
            include_str!("oauth_login.html"),
        ] {
            for link in [r#"href="/recover""#, r#"hidden><a href="/appeal""#] {
                assert!(super::with_recovery(html, true).contains(link));
                assert!(!super::with_recovery(html, false).contains(link));
            }
        }
    }

    #[test]
    fn styles_name_the_typeface() {
        let file = super::TYPEFACE.trim_start_matches('/');
        let basics = include_str!("../web/src/parts/base.css");
        assert!(basics.contains(&format!("url(\"./{file}\")")));
    }
}

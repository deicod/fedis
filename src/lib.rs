#[cfg(all(test, unix))]
#[path = "../tests/support/mod.rs"]
#[allow(dead_code)]
mod support;

mod abuse;
mod access;
pub mod actors;
mod addresses;
mod authorize;
mod browser;
pub mod config;
mod cors;
pub mod database;
pub mod domain_policy;
mod enroll;
mod incoming;
mod jobs;
pub mod live;
mod mail;
#[cfg(unix)]
pub mod media;
#[cfg(unix)]
mod uploads;
pub use jobs::run_worker;
use search::directory;
mod notifications;
pub mod observe;
pub mod outbound;
pub mod pagination;
mod passkey;
mod password;
pub mod posts;
mod profiles;
mod push;
mod recovery;
mod registration;
pub mod search;
pub mod session;
mod settings;
mod statuses;
mod team;
mod token;
mod totp;
mod tracking;
mod verification;
mod web;
mod webfinger;

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::net::TcpListener;

/// Fedis package version embedded at build time.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
struct Instance {
    shutdown: tokio::sync::watch::Receiver<()>,
    live: live::transport::Service,
    pool: sqlx::PgPool,
    domain: String,
    passkeys: passkey::Service,
    passwords: password::Service,
    recovery: recovery::Service,
    totp: totp::Service,
    registrations: registration::Limit,
    sessions: registration::Limit,
    uses: access::Uses,
}

impl Instance {
    fn streaming_url(&self) -> String {
        format!("wss://{}", self.domain)
    }

    async fn signup_enabled(&self) -> bool {
        self.passkeys.has_mail()
            && sqlx::query_scalar("SELECT public_signup FROM fedis.instance WHERE singleton")
                .fetch_one(&self.pool)
                .await
                .unwrap_or(false)
    }

    async fn ready(&self) -> bool {
        // Leave room in the one-second budget for sending the HTTP response.
        matches!(
            tokio::time::timeout(
                Duration::from_millis(950),
                database::check(&self.pool, &self.domain)
            )
            .await,
            Ok(Ok(()))
        )
    }
}

async fn readiness(State(instance): State<Instance>) -> StatusCode {
    if instance.ready().await {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

type Discovery = Result<Json<Value>, (StatusCode, Json<Value>)>;

async fn discovery_ready(instance: &Instance) -> Result<(), (StatusCode, Json<Value>)> {
    if instance.ready().await {
        Ok(())
    } else {
        Err((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "Service unavailable"})),
        ))
    }
}

async fn legacy_discovery(
    State(instance): State<Instance>,
    axum::Extension(limit): axum::Extension<statuses::ComposerLimits>,
) -> Result<Response, (StatusCode, Json<Value>)> {
    discovery_ready(&instance).await?;
    let settings = settings::public(&instance).await?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(json!({
            "uri": instance.domain,
            "title": settings["title"],
            "short_description": settings["description"],
            "description": settings["description_html"],
            "email": settings["email"],
            "contact_account": settings["account"],
            "languages": settings["languages"],
            "rules": settings["rules"],
            "version": VERSION,
            "registrations": settings["signup"],
            "approval_required": false,
            "urls": {"streaming_api": instance.streaming_url()},
            "configuration": limit.configuration(),
        })),
    )
        .into_response())
}

async fn discovery(
    State(instance): State<Instance>,
    axum::Extension(limit): axum::Extension<statuses::ComposerLimits>,
    axum::Extension(alerts): axum::Extension<push::Offer>,
    headers: HeaderMap,
) -> Result<Response, (StatusCode, Json<Value>)> {
    discovery_ready(&instance).await?;
    let settings = settings::public(&instance).await?;
    let registrations = if settings["signup"] == true {
        json!({"enabled":true,"oauth":true,"approval_required":false,"reason_required":false,
          "url":format!("https://{}/signup",instance.domain)})
    } else {
        json!({"enabled":false,"oauth":false})
    };
    let mut configuration = limit.configuration();
    configuration["urls"] = json!({"streaming": instance.streaming_url()});
    // The client has the only pages about the instance.
    if web::offered() {
        let about = format!("https://{}/about", instance.domain);
        configuration["urls"]["privacy_policy"] = json!(format!("{about}#privacy"));
        configuration["urls"]["about"] = json!(about);
    }
    alerts.describe(&mut configuration);
    // Android gates S256 on level 3. This is a response format hint only,
    // never a client identity or an exception to OAuth validation.
    let android = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("MastodonAndroid/"))
        .is_some_and(|version| !version.is_empty());
    let versions = if android {
        json!({"mastodon":3})
    } else {
        json!({})
    };
    Ok((
        [
            (header::VARY, "User-Agent"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Json(json!({
            "domain": instance.domain,
            "title": settings["title"],
            "description": settings["description"],
            "contact": {"email": settings["email"], "account": settings["account"]},
            "languages": settings["languages"],
            "rules": settings["rules"],
            "version": VERSION,
            "registrations": registrations,
            "configuration":configuration,
            "api_versions": versions
        })),
    )
        .into_response())
}

async fn oauth_metadata(State(instance): State<Instance>) -> Discovery {
    discovery_ready(&instance).await?;
    let prompts = if instance.signup_enabled().await {
        vec!["login", "create"]
    } else {
        vec!["login"]
    };
    let origin = format!("https://{}", instance.domain);
    Ok(Json(json!({
        "issuer": format!("{origin}/"),
        "app_registration_endpoint": format!("{origin}/api/v1/apps"),
        "authorization_endpoint": format!("{origin}/oauth/authorize"),
        "token_endpoint": format!("{origin}/oauth/token"),
        "userinfo_endpoint": format!("{origin}/oauth/userinfo"),
        "revocation_endpoint": format!("{origin}/oauth/revoke"),
        "response_types_supported": ["code"],
        "response_modes_supported": ["query"],
        "grant_types_supported": ["authorization_code", "client_credentials"],
        "token_endpoint_auth_methods_supported": ["client_secret_basic", "client_secret_post"],
        "code_challenge_methods_supported": ["S256"],
        "prompt_values_supported": prompts,
        // Only advertise scopes backed by protected resources.
        "scopes_supported": ["read", "read:accounts","read:follows","read:blocks","read:mutes","read:statuses","read:search","read:filters","read:notifications","write:notifications","profile", "write:accounts", "write:statuses", "write:follows","write:blocks","write:mutes","write:media","write:reports", "write", "follow"]
    })))
}

/// Serve the instance API on loopback or the explicitly configured FEDIS_LISTEN_ADDR.
pub async fn serve(
    listener: TcpListener,
    pool: sqlx::PgPool,
    domain: String,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let mail = mail::Mail::configured().map_err(io::Error::other)?;
    let key = totp::parse_key(std::env::var("FEDIS_TOTP_KEY").ok());
    serve_configured(listener, pool, domain, mail, key, shutdown).await
}

pub use passkey::LocalMail;

/// Isolated test deployment. Only the harness holding this mailbox can read it.
pub async fn serve_with_mail(
    listener: TcpListener,
    pool: sqlx::PgPool,
    domain: String,
    mail: LocalMail,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let key = totp::parse_key(std::env::var("FEDIS_TOTP_KEY").ok());
    serve_with_factors(listener, pool, domain, mail, key, shutdown).await
}

/// Like serve_with_mail, with an explicit external TOTP key for isolated instances.
pub async fn serve_with_factors(
    listener: TcpListener,
    pool: sqlx::PgPool,
    domain: String,
    mail: LocalMail,
    key: Option<[u8; 32]>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    serve_configured(listener, pool, domain, mail.into(), key, shutdown).await
}

async fn serve_configured(
    listener: TcpListener,
    pool: sqlx::PgPool,
    domain: String,
    mail: mail::Mail,
    key: Option<[u8; 32]>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let local = listener.local_addr()?;
    if !local.ip().is_loopback() && config::listen_addr() != Ok(local) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected loopback or the configured HTTP listener",
        ));
    }

    // Axum otherwise handles HEAD implicitly and advertises it in Allow.
    let reject = || async { (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET")]) };
    let health = get(|| async { "OK" }).head(reject).fallback(reject);
    let ready = get(readiness).head(reject).fallback(reject);
    let instance = get(discovery)
        .head(reject)
        .fallback(reject)
        .layer(axum::Extension(push::Offer::configured()));
    let (federation, _verifier) = incoming::routes(pool.clone(), domain.clone())?;
    let actor_enabled = _verifier.is_some();
    let (stop, stopping) = tokio::sync::watch::channel(());
    let uses = access::Uses::default();
    use statuses::interactions::{change, saved};
    let app = notifications::routes()
        .merge(push::routes())
        .route(
            "/api/v1/instance",
            get(legacy_discovery).head(reject).fallback(reject),
        )
        .route("/api/v2/instance", instance)
        .merge(settings::routes())
        .route(
            "/api/v1/custom_emojis",
            // Fedis has no listed local emoji. Attachments are never catalog entries.
            get(|| async { ([(header::CACHE_CONTROL, "no-store")], Json(json!([]))) })
                .head(reject)
                .fallback(reject),
        );
    let directory = std::sync::Arc::new(search::Executor::new(pool.clone()));
    let app = app
        .route(
            "/api/v1/accounts/lookup",
            directory::route(directory.clone(), true, None).head(reject),
        )
        .route(
            "/api/v1/accounts/search",
            directory::route(directory.clone(), false, _verifier.clone()).head(reject),
        )
        .route(
            "/api/v2/search",
            search::api::route(directory, _verifier.clone()).head(reject),
        );
    #[cfg(unix)]
    let store = uploads::configured_store()?;
    #[cfg(unix)]
    let limit = statuses::ComposerLimits::new(store.is_some());
    #[cfg(not(unix))]
    let limit = statuses::ComposerLimits::new(false);
    #[cfg(unix)]
    let uploads = uploads::Service::new(store);
    #[cfg(unix)]
    let app = app
        .route(
            "/api/v1/media/{id}",
            get(uploads::poll)
                .put(uploads::update)
                .delete(uploads::delete)
                .head(reject),
        )
        .route("/api/v1/media", axum::routing::post(uploads::create))
        .route("/api/v2/media", axum::routing::post(uploads::create))
        .route(
            "/media/{id}/{version}/{variant}",
            get(uploads::files::serve).layer(axum::Extension(_verifier.clone())),
        )
        .layer(axum::Extension(uploads.clone()));
    let update = axum::routing::patch(verification::update);
    let image = get(profiles::image).head(reject);
    let preview = get(statuses::remote::preview).head(reject);
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let [update, image, preview]: [axum::routing::MethodRouter<Instance>; 3] =
        [update, image, preview].map(|route| route.layer(axum::Extension(uploads.clone())));
    let app = app
        .route(
            "/api/v1/polls/{id}",
            get(statuses::polls::show).head(reject),
        )
        .route(
            "/api/v1/polls/{id}/votes",
            axum::routing::post(statuses::polls::vote)
                .layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route("/api/v1/favourites", saved("favourite").head(reject))
        .route("/api/v1/bookmarks", saved("bookmark").head(reject))
        .route(
            "/api/v1/statuses/{id}/quote/{decision}",
            axum::routing::post(statuses::decide_quote),
        )
        .route("/api/v1/statuses/{id}/reblog", change("reblog", true))
        .route("/api/v1/statuses/{id}/unreblog", change("reblog", false))
        .route("/api/v1/statuses/{id}/favourite", change("favourite", true))
        .route(
            "/api/v1/statuses/{id}/unfavourite",
            change("favourite", false),
        )
        .route("/api/v1/statuses/{id}/bookmark", change("bookmark", true))
        .route(
            "/api/v1/statuses/{id}/unbookmark",
            change("bookmark", false),
        )
        .route("/api/v1/statuses/{id}/mute", change("mute", true))
        .route("/api/v1/statuses/{id}/unmute", change("mute", false))
        .route(
            "/api/v1/streaming/{*stream}",
            get(live::transport::events).head(reject),
        )
        .route(
            "/api/v1/streaming",
            get(live::transport::upgrade).head(reject),
        )
        .route(
            "/recovery",
            axum::routing::post(recovery::handle).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route(
            "/totp",
            axum::routing::post(totp::handle).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route(
            "/password",
            axum::routing::post(password::handle).layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/passkeys",
            axum::routing::post(passkey::handle)
                .layer(axum::extract::DefaultBodyLimit::max(32 * 1024)),
        )
        .route(
            "/team",
            axum::routing::post(team::handle).layer(axum::extract::DefaultBodyLimit::max(2048)),
        )
        .route("/oauth/authorize", get(authorize::begin).head(reject))
        .route(
            "/oauth/consent/{handle}",
            get(authorize::show)
                .post(authorize::decide)
                .head(reject)
                .layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route("/signup", get(enroll::signup).head(reject))
        .route("/enroll", get(enroll::page).head(reject))
        .route("/enroll.js", get(enroll::script).head(reject))
        .route("/pages.css", get(enroll::styles).head(reject))
        .route(enroll::TYPEFACE, get(enroll::typeface).head(reject))
        .route(
            "/admin/appointment",
            axum::routing::post(enroll::inspect).layer(axum::extract::DefaultBodyLimit::max(256)),
        )
        .route("/session", get(session::show).head(reject))
        .route(
            "/browser",
            axum::routing::post(browser::handle).layer(axum::extract::DefaultBodyLimit::max(256)),
        )
        .route(
            "/access",
            axum::routing::post(access::handle).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route(
            "/logout",
            axum::routing::post(session::logout).layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route("/health", health)
        .route("/ready", ready)
        .route(
            "/api/v1/timelines/tag/{tag}",
            get(statuses::tag).head(reject),
        )
        .route(
            "/api/v1/followed_tags",
            get(statuses::followed_tags).head(reject),
        )
        .route("/api/v1/tags/{tag}", get(statuses::show_tag).head(reject))
        .route("/api/v1/tags/{tag}/follow", statuses::tag_follow(true))
        .route("/api/v1/tags/{tag}/unfollow", statuses::tag_follow(false))
        .route(
            "/api/v1/timelines/public",
            get(statuses::public).head(reject),
        )
        .route(
            "/api/v1/accounts/{id}",
            get(profiles::show)
                .head(reject)
                .layer(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/accounts/familiar_followers",
            get(profiles::familiar).head(reject),
        )
        .route(
            "/api/v1/accounts/relationships",
            get(profiles::relationships).head(reject),
        )
        .route(
            "/api/v1/accounts/{id}/followers",
            profiles::connections(statuses::People::Followers).head(reject),
        )
        .route(
            "/api/v1/accounts/{id}/following",
            profiles::connections(statuses::People::Following).head(reject),
        )
        .route(
            "/api/v1/accounts/{id}/featured_tags",
            get(profiles::featured).head(reject),
        )
        .route(
            "/api/v1/accounts/{id}/images/{kind}",
            image.layer(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/accounts/{id}/statuses",
            get(statuses::account)
                .head(reject)
                .layer(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/accounts/{id}/lists",
            get(statuses::lists::index).head(reject),
        )
        .route(
            "/api/v1/lists",
            get(statuses::lists::index)
                .head(reject)
                .post(statuses::lists::change)
                .layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/v1/lists/{id}",
            get(statuses::lists::show)
                .head(reject)
                .put(statuses::lists::edit)
                .delete(statuses::lists::edit)
                .layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/v1/lists/{id}/accounts",
            get(statuses::lists::members)
                .head(reject)
                .post(statuses::lists::change)
                .delete(statuses::lists::change)
                .layer(axum::extract::DefaultBodyLimit::max(8192)),
        )
        .route(
            "/api/v1/timelines/list/{id}",
            get(statuses::personal)
                .head(reject)
                .layer(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/timelines/home",
            get(statuses::personal)
                .head(reject)
                .layer(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/statuses/{id}",
            get(statuses::show)
                .layer(axum::Extension(_verifier.clone()))
                .put(statuses::edit)
                .delete(statuses::delete)
                .head(reject)
                .layer(axum::extract::DefaultBodyLimit::max(
                    statuses::MAX_REQUEST_BYTES,
                )),
        )
        .route(
            "/api/v1/statuses/{id}/preview",
            preview.layer(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/statuses/{id}/context",
            get(statuses::context)
                .head(reject)
                .layer(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/statuses/{id}/source",
            get(statuses::source).head(reject),
        )
        .route(
            "/api/v1/statuses/{id}/history",
            get(statuses::history).head(reject),
        )
        .route(
            "/.well-known/webfinger",
            get(move |state, query| webfinger::lookup(state, query, actor_enabled)),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(oauth_metadata).head(reject).fallback(reject),
        )
        .route(
            "/appeals",
            axum::routing::post(statuses::appeals::handle)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/v1/admin/appeals",
            get(statuses::appeals::list).head(reject),
        )
        .route(
            statuses::audit::ENDPOINT,
            get(statuses::audit::list).head(reject),
        )
        .route(
            "/api/v1/admin/appeals/{id}",
            axum::routing::post(statuses::appeals::review)
                .layer(axum::extract::DefaultBodyLimit::max(1024)),
        )
        .route(
            "/api/v1/admin/domain_blocks",
            get(statuses::domains::list)
                .post(statuses::domains::create)
                .head(reject)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/v1/admin/domain_blocks/preview",
            get(statuses::domains::preview).head(reject),
        )
        .route(
            "/api/v1/admin/domain_blocks/{id}",
            get(statuses::domains::item)
                .put(statuses::domains::item)
                .delete(statuses::domains::item)
                .head(reject)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            statuses::email_domains::ENDPOINT,
            get(statuses::email_domains::list)
                .post(statuses::email_domains::create)
                .head(reject)
                .layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/v1/admin/email_domain_blocks/{id}",
            get(statuses::email_domains::item)
                .delete(statuses::email_domains::item)
                .head(reject)
                .layer(axum::extract::DefaultBodyLimit::max(4096)),
        )
        .route(
            "/api/v1/admin/accounts",
            get(statuses::accounts::first_list).head(reject),
        )
        .route(
            "/api/v2/admin/accounts",
            get(statuses::accounts::list).head(reject),
        )
        .route(
            "/api/v1/admin/accounts/{id}",
            get(statuses::accounts::show).head(reject),
        )
        .route(
            "/api/v1/admin/accounts/{id}/action",
            axum::routing::post(statuses::decisions::apply)
                .layer(axum::extract::DefaultBodyLimit::max(36 * 1024)),
        )
        .route(
            "/api/v1/admin/accounts/{id}/{command}",
            axum::routing::post(statuses::accounts::lift),
        )
        .route(
            "/api/v1/admin/statuses/{id}/action",
            axum::routing::post(statuses::decisions::apply_to_post)
                .layer(axum::extract::DefaultBodyLimit::max(36 * 1024)),
        )
        .route(
            "/api/v1/admin/reports",
            get(statuses::reports::list)
                .head(reject)
                .layer(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/admin/reports/{id}",
            get(statuses::reports::show)
                .put(statuses::reports::update)
                .head(reject)
                .layer::<_, std::convert::Infallible>(axum::Extension(_verifier.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/v1/admin/reports/{id}/evidence/{post}",
            get(statuses::reports::evidence).head(reject),
        )
        .route(
            "/api/v1/admin/reports/{id}/{command}",
            axum::routing::post(statuses::reports::change)
                .layer::<_, std::convert::Infallible>(axum::Extension(_verifier.clone())),
        )
        .route(
            "/api/v1/reports",
            axum::routing::post(statuses::reports::create)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/v1/statuses",
            axum::routing::post(statuses::create)
                .layer::<_, std::convert::Infallible>(axum::Extension(_verifier.clone()))
                .layer(axum::extract::DefaultBodyLimit::max(
                    statuses::MAX_REQUEST_BYTES,
                )),
        )
        .route(
            "/api/v1/apps",
            axum::routing::post(registration::register)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/oauth/token",
            axum::routing::post(token::issue)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/oauth/revoke",
            axum::routing::post(token::revoke)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route(
            "/api/v1/apps/verify_credentials",
            get(verification::app).head(reject).fallback(reject),
        )
        .route(
            "/api/v1/accounts/verify_credentials",
            get(verification::account).head(reject).fallback(reject),
        )
        .route("/api/v1/accounts/update_credentials", update)
        .route("/api/v1/profile/avatar", verification::clear("avatar"))
        .route("/api/v1/profile/header", verification::clear("header"))
        .route(
            "/api/v1/announcements",
            get(verification::announcements)
                .head(reject)
                .fallback(reject),
        )
        .route(
            "/api/v2/filters",
            get(verification::filters).head(reject).fallback(reject),
        )
        .route(
            "/api/v1/preferences",
            get(verification::preferences).head(reject).fallback(reject),
        )
        .route(
            "/api/v1/accounts/{id}/follow",
            verification::relationship("follow"),
        )
        .route(
            "/api/v1/accounts/{id}/unfollow",
            verification::relationship("unfollow"),
        )
        .route(
            "/api/v1/accounts/{id}/block",
            verification::relationship("block"),
        )
        .route(
            "/api/v1/accounts/{id}/unblock",
            verification::relationship("unblock"),
        )
        .route(
            "/api/v1/accounts/{id}/remove_from_followers",
            verification::relationship("remove_from_followers"),
        )
        .route("/api/v1/blocks", get(statuses::blocks).head(reject))
        .route(
            "/api/v1/accounts/{id}/mute",
            verification::relationship("mute"),
        )
        .route(
            "/api/v1/accounts/{id}/unmute",
            verification::relationship("unmute"),
        )
        .route("/api/v1/mutes", get(statuses::mutes).head(reject))
        .route(
            "/api/v1/follow_requests",
            get(statuses::follow_requests).head(reject),
        )
        .route(
            "/api/v1/follow_requests/{id}/authorize",
            verification::relationship("authorize"),
        )
        .route(
            "/api/v1/follow_requests/{id}/reject",
            verification::relationship("reject"),
        )
        .route(
            "/api/v1/follow_requests/{id}",
            verification::relationship("pending"),
        )
        .route(
            "/oauth/userinfo",
            get(verification::userinfo)
                .post(verification::userinfo)
                .head(reject)
                .fallback(|| async {
                    (
                        StatusCode::METHOD_NOT_ALLOWED,
                        [(header::ALLOW, "GET, POST")],
                    )
                }),
        )
        .layer(axum::Extension(limit))
        .layer(axum::middleware::from_fn_with_state(
            (uses.clone(), pool.clone()),
            access::track,
        ))
        .with_state(Instance {
            uses,
            shutdown: stopping,
            live: Default::default(),
            pool,
            passwords: Default::default(),
            recovery: recovery::Service::new(mail.clone()),
            totp: totp::Service::new(key),
            passkeys: passkey::Service::new(&domain, mail)?,
            domain,
            registrations: Default::default(),
            sessions: Default::default(),
        })
        .merge(federation)
        .merge(web::routes())
        .layer(axum::middleware::from_fn_with_state(
            _verifier,
            addresses::negotiate,
        ));
    let app = cors::configured(app)?;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        // End long-lived HTTP responses before waiting for requests to drain.
        drop(stop);
    })
    .await
}

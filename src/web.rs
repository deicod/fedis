//! Serve the web client that `build.rs` embeds if the instance asks for it.
//! Otherwise, and without a built client, the addresses below do not exist.
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::get,
};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};

/// Client addresses from docs/web-client.md#addresses. Everything else keeps
/// returning 404.
const PAGES: &[&str] = &[
    "/",
    "/@{name}",
    "/@{name}/with_replies",
    "/@{name}/media",
    "/@{name}/followers",
    "/@{name}/following",
    "/@{name}/{id}",
    "/home",
    "/notifications",
    "/notifications/mentions",
    "/notifications/requests",
    "/search",
    "/tags/{tag}",
    "/public",
    "/public/local",
    "/bookmarks",
    "/favourites",
    "/lists",
    "/lists/{id}",
    "/lists/{id}/members",
    "/follow_requests",
    "/blocks",
    "/mutes",
    "/publish",
    "/share",
    "/authorize_interaction",
    "/settings",
    "/settings/access",
    "/settings/alerts",
    "/settings/notifications",
    "/settings/profile",
    "/settings/team",
    "/settings/{*page}",
    "/recover",
    "/appeal",
    "/about",
    "/admin",
    "/admin/action_logs",
    "/admin/accounts",
    "/admin/accounts/{id}",
    "/admin/appeals/{id}",
    "/admin/domain_blocks",
    "/admin/instance",
    "/admin/reports",
    "/admin/reports/{id}",
    "/admin/{*page}",
];

/// Where apps look for a decision that the inbox tells of. Everybody reads and
/// answers theirs on one page.
const STRIKE: &str = "/disputes/strikes/{id}";

const POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; \
    img-src 'self' blob:; media-src 'self' blob:; connect-src 'self'; font-src 'self'; \
    manifest-src 'self'; worker-src 'self'; base-uri 'none'; form-action 'none'; \
    frame-ancestors 'none'; require-trusted-types-for 'script'; \
    trusted-types svelte-trusted-html fedis-html fedis-worker";

type Headers = &'static [(HeaderName, &'static str)];

const PAGE: Headers = &[
    (header::CACHE_CONTROL, "no-cache"),
    (header::CONTENT_SECURITY_POLICY, POLICY),
    (header::REFERRER_POLICY, "no-referrer"),
];
const ASSET: Headers = &[(header::CACHE_CONTROL, "public, max-age=31536000, immutable")];
/// These keep their address, so browsers have to ask for a newer version.
const FIXED: Headers = &[(header::CACHE_CONTROL, "no-cache")];
const WORKER: Headers = &[
    (header::CACHE_CONTROL, "no-cache"),
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; connect-src 'self'",
    ),
];

struct File {
    path: &'static str,
    media: &'static str,
    plain: &'static [u8],
    brotli: Option<&'static [u8]>,
}

const EMBEDDED: &[File] = include!(concat!(env!("OUT_DIR"), "/web.rs"));

/// Any value but 1 turns the client off, so that "false" does not leave it on.
fn wanted() -> bool {
    std::env::var_os("FEDIS_WEB_CLIENT").is_none_or(|value| value == "1")
}

/// Whether the addresses below lead anywhere
pub(crate) fn offered() -> bool {
    wanted() && !EMBEDDED.is_empty()
}

pub(super) fn routes() -> Router {
    build(if wanted() { EMBEDDED } else { &[] })
}

fn build(files: &[File]) -> Router {
    let mut assets: HashMap<_, _> = files
        .iter()
        .map(|file| {
            let headers = match file.path {
                "/index.html" => PAGE,
                "/worker.js" => WORKER,
                path if path.starts_with("/assets/") => ASSET,
                _ => FIXED,
            };
            (file.path, Served::new(file, headers))
        })
        .collect();
    let Some(page) = assets.remove("/index.html") else {
        return Router::new();
    };
    // The worker, the manifest and its icons
    let fixed = assets.keys().filter(|path| !path.starts_with("/assets/"));
    let router = fixed.fold(Router::new(), |router, path| router.route(path, get(asset)));
    PAGES
        .iter()
        .fold(router, |router, path| router.route(path, get(show)))
        .route(STRIKE, get(strike))
        .route("/assets/{file}", get(asset))
        .with_state(Arc::new(Client { page, assets }))
}

struct Client {
    page: Served,
    assets: HashMap<&'static str, Served>,
}

async fn show(State(client): State<Arc<Client>>, request: HeaderMap) -> Response {
    client.page.respond(&request)
}

async fn strike() -> impl IntoResponse {
    (StatusCode::FOUND, [(header::LOCATION, "/appeal")])
}

async fn asset(State(client): State<Arc<Client>>, uri: Uri, request: HeaderMap) -> Response {
    match client.assets.get(uri.path()) {
        Some(file) => file.respond(&request),
        // Another release may have this file. Keep caches from remembering its absence.
        None => (StatusCode::NOT_FOUND, [(header::CACHE_CONTROL, "no-store")]).into_response(),
    }
}

struct Served {
    media: &'static str,
    headers: Headers,
    plain: Encoding,
    brotli: Option<Encoding>,
}

struct Encoding {
    body: Bytes,
    tag: String,
}

impl Served {
    fn new(file: &File, headers: Headers) -> Self {
        let encoding = |body: &'static [u8]| {
            // A changed policy must replace a cached page with the same body.
            let digest = headers
                .iter()
                .fold(Sha256::new(), |digest, (_, value)| {
                    digest.chain_update(value)
                })
                .chain_update(body)
                .finalize();
            Encoding {
                body: Bytes::from_static(body),
                tag: format!("\"{}\"", hex::encode(digest)),
            }
        };
        Self {
            media: file.media,
            headers,
            plain: encoding(file.plain),
            brotli: file.brotli.map(encoding),
        }
    }

    fn respond(&self, request: &HeaderMap) -> Response {
        let brotli = self.brotli.as_ref().filter(|_| accepts_brotli(request));
        let Encoding { body, tag } = brotli.unwrap_or(&self.plain);
        let mut response = if list(request, header::IF_NONE_MATCH)
            .any(|known| known == "*" || known.strip_prefix("W/").unwrap_or(known) == tag)
        {
            StatusCode::NOT_MODIFIED.into_response()
        } else {
            let mut response = ([(header::CONTENT_TYPE, self.media)], body.clone()).into_response();
            if brotli.is_some() {
                response
                    .headers_mut()
                    .insert(header::CONTENT_ENCODING, HeaderValue::from_static("br"));
            }
            response
        };
        let headers = response.headers_mut();
        headers.insert(header::ETAG, tag.parse().expect("hexadecimal tag"));
        headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
        headers.insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        for (name, value) in self.headers {
            headers.insert(name, HeaderValue::from_static(value));
        }
        response
    }
}

fn accepts_brotli(request: &HeaderMap) -> bool {
    list(request, header::ACCEPT_ENCODING).any(|item| {
        let (name, weight) = item.split_once(';').unwrap_or((item, ""));
        let refused = weight
            .trim()
            .to_ascii_lowercase()
            .strip_prefix("q=")
            .is_some_and(|weight| weight.parse() == Ok(0.0));
        name.trim().eq_ignore_ascii_case("br") && !refused
    })
}

pub(crate) fn list(request: &HeaderMap, name: HeaderName) -> impl Iterator<Item = &str> {
    request
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .map(str::trim)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    const CLIENT: &[File] = &[
        File {
            path: "/index.html",
            media: "text/html; charset=utf-8",
            plain: b"<!doctype html>",
            brotli: Some(b"brotli page"),
        },
        File {
            path: "/assets/index-1.js",
            media: "text/javascript; charset=utf-8",
            plain: b"start()",
            brotli: Some(b"brotli script"),
        },
        File {
            path: "/assets/type-1.woff2",
            media: "font/woff2",
            plain: b"typeface",
            brotli: None,
        },
        File {
            path: "/worker.js",
            media: "text/javascript; charset=utf-8",
            plain: b"wait()",
            brotli: Some(b"brotli worker"),
        },
        File {
            path: "/icon.svg",
            media: "image/svg+xml",
            plain: b"<svg>",
            brotli: Some(b"brotli icon"),
        },
    ];

    struct Site(std::net::SocketAddr);

    impl Site {
        async fn start(files: &[File]) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let address = listener.local_addr().unwrap();
            let app = build(files);
            tokio::spawn(async move { axum::serve(listener, app).await });
            Self(address)
        }

        /// Send a request without normalizing its path.
        async fn send(&self, method: &str, path: &str, headers: &str) -> Reply {
            let mut stream = TcpStream::connect(self.0).await.unwrap();
            let request = format!(
                "{method} {path} HTTP/1.1\r\nHost: a.test\r\n{headers}Connection: close\r\n\r\n"
            );
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut response = String::new();
            stream.read_to_string(&mut response).await.unwrap();
            let (head, body) = response.split_once("\r\n\r\n").unwrap();
            let (status, head) = head.split_once("\r\n").unwrap();
            Reply {
                status: status.split(' ').nth(1).unwrap().parse().unwrap(),
                headers: head
                    .lines()
                    .filter_map(|line| line.split_once(": "))
                    .map(|(name, value)| (name.to_owned(), value.to_owned()))
                    .collect(),
                body: body.into(),
            }
        }

        async fn status(&self, method: &str, path: &str) -> u16 {
            self.send(method, path, "").await.status
        }
    }

    struct Reply {
        status: u16,
        headers: HashMap<String, String>,
        body: String,
    }

    impl Reply {
        fn header(&self, name: &str) -> &str {
            self.headers.get(name).map_or("", String::as_str)
        }
    }

    #[test]
    fn policy_matches_the_design() {
        let design = include_str!("../docs/web-client.md");
        let documented = design
            .split("```text\n")
            .find_map(|block| {
                block
                    .starts_with("default-src")
                    .then(|| block.split("```").next())
            })
            .flatten()
            .unwrap();
        assert_eq!(
            POLICY,
            documented.split_whitespace().collect::<Vec<_>>().join(" ")
        );
    }

    #[tokio::test]
    async fn only_listed_addresses_show_the_page() {
        let site = Site::start(CLIENT).await;
        let empty = Site::start(&[]).await;
        for path in PAGES {
            let path = path.replace(['{', '}', '*'], "");
            let page = site.send("GET", &path, "").await;
            assert_eq!(
                (page.status, &*page.body),
                (200, "<!doctype html>"),
                "{path}"
            );
            assert_eq!(site.status("POST", &path).await, 405, "{path}");
            assert_eq!(empty.status("GET", &path).await, 404, "{path}");
        }
        for path in [
            "/@carol@peer.test/42",
            "/@alex?tab=media",
            "/tags/caf%C3%A9",
            "/share?text=a%2Fb",
        ] {
            assert_eq!(site.status("GET", path).await, 200, "{path}");
        }
        // Apps lead an owner here from the alert about a decision.
        let decision = site.send("GET", "/disputes/strikes/12", "").await;
        assert_eq!(
            (decision.status, decision.header("location")),
            (302, "/appeal")
        );
        assert_eq!(empty.status("GET", "/disputes/strikes/12").await, 404);
        for path in [
            "/index.html",
            "/index.html.br",
            "/unknown",
            "/home/",
            "/home/more",
            "/%2Fhome",
            "/@",
            "/@alex/42/more",
            "/api",
            "/api/v1/unknown",
            "/api/v9/home",
            "/oauth/unknown",
            "/.well-known/unknown",
        ] {
            assert_eq!(site.status("GET", path).await, 404, "{path}");
        }
        for path in ["/assets/index-1.js", "/worker.js", "/icon.svg"] {
            assert_eq!(site.status("GET", path).await, 200, "{path}");
            assert_eq!(empty.status("GET", path).await, 404, "{path}");
        }
    }

    #[tokio::test]
    async fn assets_match_their_exact_name() {
        let site = Site::start(CLIENT).await;
        assert_eq!(site.status("GET", "/assets/index-1.js").await, 200);
        for path in [
            "/assets",
            "/assets/",
            "/assets/index-0.js", // From an earlier build
            "/assets/index-1.js/",
            "/assets/index-1.js.br",
            "/assets/index%2D1.js",
            "/assets//index-1.js",
            "/assets%2Findex-1.js",
            "/assets/../index.html",
            "/assets/..%2Findex.html",
            "/assets/%2e%2e/index.html",
            "/assets/..%5C..%5CCargo.toml",
            "/assets/%2Fetc%2Fpasswd",
            "/assets/index-1.js%00",
        ] {
            let missing = site.send("GET", path, "").await;
            assert_eq!((missing.status, &*missing.body), (404, ""), "{path}");
            assert_eq!(missing.header("content-security-policy"), "");
        }
        let missing = site.send("GET", "/assets/index-0.js", "").await;
        assert_eq!(missing.header("cache-control"), "no-store");
    }

    #[tokio::test]
    async fn headers_and_revalidation() {
        let site = Site::start(CLIENT).await;
        for (path, media, cache, policy) in [
            ("/home", "text/html; charset=utf-8", "no-cache", POLICY),
            (
                "/assets/index-1.js",
                "text/javascript; charset=utf-8",
                "public, max-age=31536000, immutable",
                "",
            ),
            (
                "/worker.js",
                "text/javascript; charset=utf-8",
                "no-cache",
                "default-src 'none'; connect-src 'self'",
            ),
            ("/icon.svg", "image/svg+xml", "no-cache", ""),
        ] {
            let plain = site.send("GET", path, "").await;
            let brotli = site
                .send("GET", path, "Accept-Encoding: gzip, deflate, br, zstd\r\n")
                .await;
            assert_eq!(plain.header("content-encoding"), "");
            assert_eq!(brotli.header("content-encoding"), "br");
            assert!(brotli.body.starts_with("brotli "));
            assert_ne!(plain.header("etag"), brotli.header("etag"));

            let known = format!("If-None-Match: \"other\", W/{}\r\n", plain.header("etag"));
            let unchanged = site.send("GET", path, &known).await;
            assert_eq!((unchanged.status, &*unchanged.body), (304, ""));
            assert_eq!(unchanged.header("etag"), plain.header("etag"));
            assert_eq!(unchanged.header("content-type"), "");
            // The tag belongs to one encoding.
            let other = site
                .send("GET", path, &format!("{known}Accept-Encoding: br\r\n"))
                .await;
            assert_eq!(other.status, 200);
            assert_eq!(
                site.send("GET", path, "If-None-Match: \"other\"\r\n")
                    .await
                    .status,
                200
            );

            let head = site.send("HEAD", path, "").await;
            assert_eq!((head.status, &*head.body), (200, ""));
            assert_eq!(
                head.header("content-length"),
                plain.header("content-length")
            );

            for reply in [&plain, &brotli, &head] {
                assert_eq!(reply.header("content-type"), media);
            }
            for reply in [&plain, &brotli, &head, &unchanged] {
                assert_eq!(reply.header("cache-control"), cache);
                assert_eq!(reply.header("content-security-policy"), policy);
                assert_eq!(reply.header("vary"), "Accept-Encoding");
                assert_eq!(reply.header("x-content-type-options"), "nosniff");
            }
        }
        // There is no smaller copy of a typeface.
        let typeface = site
            .send("GET", "/assets/type-1.woff2", "Accept-Encoding: br\r\n")
            .await;
        assert_eq!(typeface.header("content-encoding"), "");
        assert_eq!(typeface.body, "typeface");
    }

    #[test]
    fn brotli_only_when_accepted() {
        let accepts = |value: &str| {
            let headers = [(header::ACCEPT_ENCODING, value.parse().unwrap())];
            accepts_brotli(&headers.into_iter().collect())
        };
        for value in ["br", "gzip, BR", "gzip;q=1.0, br;q=0.5", "br ; Q=1"] {
            assert!(accepts(value), "{value}");
        }
        for value in [
            "",
            "gzip",
            "identity",
            "br;q=0",
            "br; q=0.000",
            "brotli",
            "x-br",
        ] {
            assert!(!accepts(value), "{value}");
        }
        assert!(!accepts_brotli(&HeaderMap::new()));
    }
}

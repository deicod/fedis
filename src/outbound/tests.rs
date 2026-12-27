use super::*;
use crate::domain_policy::{Restrictions, Severity};
use flate2::{Compression, write::GzEncoder};
use hyper::{server::conn::http1::Builder, service::service_fn};
use std::{
    io::Write,
    sync::atomic::{AtomicUsize, Ordering},
};
use tokio::{net::TcpListener, sync::Notify};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

// Concurrent signer tests can otherwise exhaust the two shared RSA slots.
static TEST_SIGNER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

const PUBLIC: &str = "93.184.216.34";
const V6: &str = "2606:4700:4700::1111";

fn url(target: &str) -> Url {
    Url::parse(target).unwrap()
}

fn get() -> Request {
    Request::Get {
        accept: HeaderValue::from_static("application/json"),
    }
}

#[derive(Default)]
pub(crate) struct Log {
    documents: Mutex<std::collections::HashMap<String, (&'static str, serde_json::Value)>>,
    dials: Mutex<Vec<SocketAddr>>,
    pub(crate) requests: Mutex<Vec<http::Request<Bytes>>>,
    stalled: Notify,
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    resume: Notify,
}

pub(crate) struct Fixture {
    pub(crate) transport: Transport,
    pub(crate) log: Arc<Log>,
}

impl Fixture {
    pub(crate) async fn start() -> Self {
        let cert = rcgen::generate_simple_self_signed(vec!["peer.test".into(), "next.test".into()])
            .unwrap();
        let key = PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der());
        let server = ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(vec![cert.cert.der().clone()], key.into())
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local = listener.local_addr().unwrap();
        let log = Arc::new(Log::default());
        let recorder = log.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let acceptor = acceptor.clone();
                let log = recorder.clone();
                tokio::spawn(async move {
                    let Ok(tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let service = service_fn(move |request| respond(log.clone(), request));
                    let _ = Builder::new()
                        .serve_connection(TokioIo::new(tls), service)
                        .await;
                });
            }
        });
        let mut transport = Transport::new(Default::default());
        let mut roots = RootCertStore::empty();
        roots.add(cert.cert.der().clone()).unwrap();
        transport.tls = connector(roots);
        transport.resolve = Arc::new(|host| {
            Ok(vec![
                match host {
                    "next.test" => V6,
                    "private.test" => "169.254.169.254",
                    _ => PUBLIC,
                }
                .parse()
                .unwrap(),
            ])
        });
        let dials = log.clone();
        transport.route = Some(Arc::new(move |address| {
            dials.dials.lock().unwrap().push(address);
            local
        }));
        Self { transport, log }
    }

    async fn send(&self, destination: &str, request: Request) -> Result<Response<Bytes>, Error> {
        self.transport
            .send(
                &url("https://author.test/user"),
                Operation::Federation,
                &url(destination),
                request,
            )
            .await
    }
}

/// Noise on a gradient, so that a PNG of it weighs as much as a real photo.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn photo(large: bool) -> Bytes {
    static PHOTOS: [std::sync::LazyLock<Bytes>; 2] = [
        std::sync::LazyLock::new(|| draw(640, 480)),
        std::sync::LazyLock::new(|| draw(1200, 900)),
    ];
    fn draw(width: u32, height: u32) -> Bytes {
        let mut seed = 1_u32;
        let picture = image::RgbImage::from_fn(width, height, |x, y| {
            let (x, y) = (x * 640 / width, y * 480 / height);
            image::Rgb([x / 3, y / 2, (x + y) / 5].map(|shade| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (shade + seed % 16) as u8
            }))
        });
        let mut jpeg = std::io::Cursor::new(Vec::new());
        picture
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        jpeg.into_inner().into()
    }
    PHOTOS[usize::from(large)].clone()
}

async fn respond(
    log: Arc<Log>,
    request: http::Request<hyper::body::Incoming>,
) -> Result<Response<Full<Bytes>>, io::Error> {
    let (parts, body) = request.into_parts();
    let path = parts.uri.path().to_owned();
    let target = parts.uri.to_string();
    let modern = parts.headers.contains_key("signature-input");
    let body = body.collect().await.unwrap().to_bytes();
    log.requests
        .lock()
        .unwrap()
        .push(http::Request::from_parts(parts, body));
    let mut response = Response::builder();
    if let Some((media, body)) = log.documents.lock().unwrap().get(&target) {
        return Ok(response
            .header(header::CONTENT_TYPE, *media)
            .body(Full::new(body.to_string().into()))
            .unwrap());
    }
    let body = match path.as_str() {
        "/redirect" | "/private" | "/downgrade" | "/loop" | "/relative" => {
            let location = match path.as_str() {
                "/redirect" => "https://next.test:8443/final?q=one#local",
                "/private" => "https://private.test/",
                "/downgrade" => "http://next.test/",
                "/loop" => "/loop",
                _ => "/final",
            };
            response = response.status(307).header(header::LOCATION, location);
            Bytes::new()
        }
        "/reject" => {
            response = response.status(401);
            Bytes::new()
        }
        "/modern" if !modern => {
            response = response.status(400);
            Bytes::new()
        }
        "/lost"
            if log
                .requests
                .lock()
                .unwrap()
                .iter()
                .filter(|r| r.uri().path() == "/lost")
                .count()
                == 1 =>
        {
            return Err(io::ErrorKind::ConnectionReset.into());
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        "/picture" | "/pause" | "/icon" => {
            if path == "/pause" {
                log.stalled.notify_one();
                log.resume.notified().await;
            }
            // The input MIME is deliberately untrusted.
            response = response.header(header::CONTENT_TYPE, "text/html");
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(5, 3)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            png.into_inner().into()
        }
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        path if path.starts_with("/photo/") => {
            response = response.header(header::CONTENT_TYPE, "image/jpeg");
            photo(path.starts_with("/photo/large"))
        }
        "/removed" => {
            response = response.status(410);
            Bytes::new()
        }
        "/stall" => {
            log.stalled.notify_one();
            std::future::pending().await
        }
        "/raw" => vec![1; MAX_BODY + 1].into(),
        "/huge" => vec![1; 2 * MAX_BODY + 1].into(),
        "/compressed" | "/exact" => {
            response = response.header(header::CONTENT_ENCODING, "gzip");
            let mut writer = GzEncoder::new(Vec::new(), Compression::fast());
            writer
                .write_all(&vec![1; MAX_BODY + usize::from(path == "/compressed")])
                .unwrap();
            writer.finish().unwrap().into()
        }
        "/unknown" => {
            response = response.header(header::CONTENT_ENCODING, "br");
            Bytes::new()
        }
        _ => Bytes::from_static(b"received"),
    };
    Ok(response.body(Full::new(body)).unwrap())
}

#[tokio::test]
async fn pins_one_answer_per_hop_and_keeps_target_host() {
    let fixture = Fixture::start().await;
    let response = fixture
        .send("https://peer.test/redirect", get())
        .await
        .unwrap();
    assert_eq!(response.body(), "received");
    assert_eq!(
        *fixture.log.dials.lock().unwrap(),
        [
            SocketAddr::new(PUBLIC.parse().unwrap(), 443),
            SocketAddr::new(V6.parse().unwrap(), 8443),
        ]
    );
    {
        let requests = fixture.log.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].headers()[header::HOST], "peer.test");
        assert_eq!(requests[1].headers()[header::HOST], "next.test:8443");
        assert_eq!(requests[1].uri(), "/final?q=one");
    }
    assert_eq!(
        fixture
            .send("https://wrong.test/", get())
            .await
            .unwrap_err(),
        Error::Tls
    );
    assert_eq!(fixture.log.requests.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn rejects_non_public_and_mixed_answers_before_connecting() {
    let mut fixture = Fixture::start().await;
    for ip in [
        "0.1.1.1",
        "10.0.0.1",
        "100.100.100.200",
        "127.1.2.3",
        "168.63.129.16",
        "169.254.169.254",
        "172.31.0.1",
        "192.0.0.1",
        "192.0.2.1",
        "192.88.99.1",
        "192.168.0.1",
        "198.19.1.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.1.1.1",
        "255.255.255.255",
        "::",
        "::1",
        "::ffff:127.0.0.1",
        "64:ff9b::a00:1",
        "100::1",
        "2001::1",
        "2001:db8::1",
        "2002:7f00:1::",
        "3fff::1",
        "fd00:ec2::254",
        "fe80::1",
        "ff02::1",
    ] {
        fixture.transport.resolve =
            Arc::new(move |_| Ok(vec![PUBLIC.parse().unwrap(), ip.parse().unwrap()]));
        assert_eq!(
            fixture.send("https://peer.test/", get()).await.unwrap_err(),
            Error::Denied,
            "{ip}"
        );
    }
    fixture.transport.resolve = Arc::new(|_| Ok(Vec::new()));
    assert_eq!(
        fixture.send("https://peer.test/", get()).await.unwrap_err(),
        Error::Resolution
    );
    assert!(fixture.log.dials.lock().unwrap().is_empty());
    assert!(fixture.log.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn checks_policy_before_dns_and_after_changes() {
    let mut fixture = Fixture::start().await;
    let policy = fixture.transport.policy.clone();
    let suspend = Restrictions {
        severity: Severity::Suspend,
        ..Default::default()
    };
    policy
        .write()
        .unwrap()
        .set("next.test", Some(suspend))
        .unwrap();
    assert_eq!(
        fixture
            .send("https://peer.test/redirect", get())
            .await
            .unwrap_err(),
        Error::Denied
    );
    fixture.transport.resolve = Arc::new(|_| panic!("unexpected lookup"));
    for target in [
        "http://peer.test",
        "https://user:pass@peer.test",
        "https://127.0.0.1",
        "https://[::1]",
        "https://sub.next.test",
    ] {
        assert_eq!(
            fixture.send(target, get()).await.unwrap_err(),
            Error::Denied
        );
    }
    fixture.transport.resolve = Arc::new(move |_| {
        policy
            .write()
            .unwrap()
            .set("author.test", Some(suspend))
            .unwrap();
        Ok(vec![PUBLIC.parse().unwrap()])
    });
    assert_eq!(
        fixture.send("https://peer.test/", get()).await.unwrap_err(),
        Error::Denied
    );
    assert_eq!(fixture.log.dials.lock().unwrap().len(), 1);
    assert_eq!(fixture.log.requests.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn changed_resolution_is_checked_even_for_relative_redirects() {
    let mut fixture = Fixture::start().await;
    let count = Arc::new(AtomicUsize::new(0));
    let queries = count.clone();
    fixture.transport.resolve = Arc::new(move |host| {
        assert_eq!(host, "peer.test");
        let ip = if queries.fetch_add(1, Ordering::SeqCst) == 0 {
            PUBLIC
        } else {
            "127.0.0.1"
        };
        Ok(vec![ip.parse().unwrap()])
    });
    assert_eq!(
        fixture
            .send("https://peer.test/relative", get())
            .await
            .unwrap_err(),
        Error::Denied
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(fixture.log.requests.lock().unwrap().len(), 1);
    assert_eq!(fixture.log.dials.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn negotiates_only_on_explicit_rejection_and_never_unsigned() {
    let _guard = TEST_SIGNER.lock().await;
    let mut fixture = Fixture::start().await;
    let signer = Signer::fixture();
    let get = || Request::SignedGet {
        signer: signer.clone(),
    };
    let post = || Request::Post {
        signer: signer.clone(),
        body: Bytes::from_static(b"activity"),
    };
    assert_eq!(
        fixture
            .send("https://peer.test/modern", get())
            .await
            .unwrap()
            .status(),
        200
    );
    let rejected = "https://peer.test/reject";
    assert_eq!(fixture.send(rejected, post()).await.unwrap().status(), 401);
    fixture
        .transport
        .set_signature_format(&url(rejected), SignatureFormat::Cavage);
    fixture
        .transport
        .set_signature_format(&url("https://peer.test:8443"), SignatureFormat::Rfc9421);
    assert_eq!(fixture.send(rejected, get()).await.unwrap().status(), 401);
    assert_eq!(
        fixture
            .send("https://peer.test:8443/reject", post())
            .await
            .unwrap()
            .status(),
        401
    );
    let requests = fixture.log.requests.lock().unwrap();
    assert_eq!(requests.len(), 6);
    for pair in requests.chunks(2) {
        for (i, request) in pair.iter().enumerate() {
            let headers = request.headers();
            assert!(headers.contains_key("signature"));
            assert_eq!(headers.contains_key("signature-input"), i == 1);
            if request.method() == Method::POST {
                assert_eq!(request.body(), "activity");
                assert_eq!(headers.contains_key("content-digest"), i == 1);
                assert_eq!(headers.contains_key("digest"), i == 0);
            }
        }
    }
}

#[tokio::test]
async fn rejects_unsafe_redirects_and_never_replays_signatures() {
    let _guard = TEST_SIGNER.lock().await;
    let fixture = Fixture::start().await;
    for target in ["https://peer.test/private", "https://peer.test/downgrade"] {
        assert_eq!(
            fixture.send(target, get()).await.unwrap_err(),
            Error::Denied
        );
    }
    let signer = Signer::fixture();
    let post = Request::Post {
        signer: signer.clone(),
        body: Bytes::from_static(b"activity"),
    };
    for request in [post, Request::SignedGet { signer }] {
        assert_eq!(
            fixture
                .send("https://peer.test/redirect", request)
                .await
                .unwrap_err(),
            Error::Redirect
        );
    }
    assert_eq!(fixture.log.dials.lock().unwrap().len(), 4);
    {
        let requests = fixture.log.requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[2].method(), Method::POST);
        assert_eq!(requests[2].body(), "activity");
        assert!(requests[2].headers().contains_key("signature"));
    }
    assert_eq!(
        fixture
            .send("https://peer.test/loop", get())
            .await
            .unwrap_err(),
        Error::Redirect
    );
    assert_eq!(
        fixture.log.requests.lock().unwrap().len(),
        4 + MAX_REDIRECTS + 1
    );
}

#[tokio::test]
async fn bounds_both_encoded_and_decoded_bytes() {
    let fixture = Fixture::start().await;
    for target in ["https://peer.test/raw", "https://peer.test/compressed"] {
        assert_eq!(
            fixture.send(target, get()).await.unwrap_err(),
            Error::TooLarge
        );
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        let actor = url("https://peer.test/users/Bob");
        for path in ["raw", "compressed"] {
            let src = url(&format!("https://peer.test/{path}"));
            assert_eq!(
                fixture
                    .transport
                    .profile_image(&actor, &src)
                    .await
                    .unwrap()
                    .body()
                    .len(),
                MAX_BODY + 1
            );
        }
        let src = url("https://peer.test/huge");
        assert_eq!(
            fixture
                .transport
                .profile_image(&actor, &src)
                .await
                .unwrap_err(),
            Error::TooLarge
        );
    }
    let exact = fixture
        .send("https://peer.test/exact", get())
        .await
        .unwrap();
    assert_eq!(exact.body().len(), MAX_BODY);
    assert!(!exact.headers().contains_key(header::CONTENT_ENCODING));
    assert_eq!(
        fixture
            .send("https://peer.test/unknown", get())
            .await
            .unwrap_err(),
        Error::Encoding
    );
}

#[tokio::test]
async fn sender_key_during_signed_discovery() {
    let _guard = TEST_SIGNER.lock().await;
    let fixture = Fixture::start().await;
    let signer = Signer::fixture();
    let peer = url("https://peer.test/actor");
    let kid = "https://peer.test/actor#main-key";
    let pem = openssl::rsa::Rsa::generate(2048)
        .unwrap()
        .public_key_to_pem()
        .unwrap();
    let pem = String::from_utf8(pem).unwrap();
    fixture.log.documents.lock().unwrap().insert(
        "/actor".into(),
        (
            "application/activity+json",
            serde_json::json!({
                "id":peer.as_str(), "type":"Application", "preferredUsername":"peer.test",
                "inbox":"https://peer.test/actor/inbox",
                "publicKey":{"id":kid, "owner":peer.as_str(), "publicKeyPem":pem}
            }),
        ),
    );
    // The peer waits for its signed GET of our actor before returning a profile.
    let pending = fixture.send(
        "https://peer.test/stall",
        Request::SignedGet {
            signer: signer.clone(),
        },
    );
    tokio::select! {
        result = pending => panic!("profile returned before verification: {result:?}"),
        () = async {
            fixture.log.stalled.notified().await;
            let key = discovery::sender_key(&fixture.transport, &peer, None, signer).await.unwrap();
            assert_eq!(key, (kid.into(), pem));
            assert_eq!(fixture.send(peer.as_str(), get()).await.unwrap_err(), Error::Busy);
            let log = fixture.log.requests.lock().unwrap();
            assert_eq!(log.len(), 2);
            assert_eq!(log[1].uri(), "/actor");
            assert!(log[1].headers().contains_key("signature"));
        } => {}
    }
    assert!(fixture.transport.active.lock().unwrap().is_empty());
}

#[tokio::test]
async fn slow_peer_leaves_capacity_and_releases_slot_on_timeout() {
    let mut fixture = Fixture::start().await;
    fixture.transport.deadline = Duration::from_secs(1);
    let stalled = fixture.send("https://peer.test/stall", get());
    let check = async {
        fixture.log.stalled.notified().await;
        assert_eq!(
            fixture
                .send("https://peer.test.:443/", get())
                .await
                .unwrap_err(),
            Error::Busy
        );
        fixture.send("https://next.test/", get()).await.unwrap();
        let active = &fixture.transport.active;
        let _verification = Slot::reserve(active, "peer.test", 443, SlotKind::SenderKey).unwrap();
        assert!(matches!(
            Slot::reserve(active, "peer.test", 443, SlotKind::SenderKey),
            Err(Error::Busy)
        ));
        let _slots: Vec<_> = (2..MAX_ACTIVE)
            .map(|i| Slot::reserve(active, &format!("{i}.test"), 443, SlotKind::Regular).unwrap())
            .collect();
        assert!(matches!(
            Slot::reserve(active, "next.test", 443, SlotKind::SenderKey),
            Err(Error::Busy)
        ));
        assert_eq!(
            fixture.send("https://next.test/", get()).await.unwrap_err(),
            Error::Busy
        );
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(stalled, check)
    })
    .await
    .unwrap();
    assert_eq!(result.unwrap_err(), Error::Timeout);
    fixture.send("https://peer.test/", get()).await.unwrap();
}

#[tokio::test]
async fn cancelled_lookup_holds_capacity_until_blocking_work_finishes() {
    let mut fixture = Fixture::start().await;
    let (release, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    let started = Arc::new(Notify::new());
    let signal = started.clone();
    fixture.transport.resolve = Arc::new(move |_| {
        signal.notify_one();
        let _ = wait.lock().unwrap().recv_timeout(Duration::from_secs(5));
        Ok(vec![PUBLIC.parse().unwrap()])
    });
    tokio::select! {
        _ = started.notified() => {}
        _ = fixture.send("https://peer.test/", get()) => panic!("lookup never started"),
    }
    assert_eq!(
        fixture.send("https://peer.test/", get()).await.unwrap_err(),
        Error::Busy
    );
    release.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !fixture.transport.active.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(fixture.log.dials.lock().unwrap().is_empty());
}

#[cfg(unix)]
async fn local_database() -> (crate::support::Cluster, sqlx::PgConnection, sqlx::PgPool) {
    use crate::{
        database::{connect, migrate},
        support::Cluster,
    };
    let cluster = Cluster::start(19);
    let mut admin = connect(&cluster.primary()).await.unwrap();
    sqlx::raw_sql(
        "CREATE ROLE fedis_migrator LOGIN;
        CREATE ROLE fedis_runtime LOGIN;
        CREATE ROLE fedis_operator NOLOGIN;
        CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    migrate(&cluster.primary().username("fedis_migrator"), "local.test")
        .await
        .unwrap();
    let pool = sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime"))
        .await
        .unwrap();
    (cluster, admin, pool)
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn remote_identity() {
    let _guard = TEST_SIGNER.lock().await;
    use discovery::{Error::Invalid, resolve};
    use serde_json::json;
    let (_cluster, mut admin, pool) = local_database().await;
    let signer = Signer::fixture();
    let fixture = Fixture::start().await;
    let transport = &fixture.transport;
    let put = |target: &str, media, doc| {
        fixture
            .log
            .documents
            .lock()
            .unwrap()
            .insert(target.to_owned(), (media, doc));
    };
    let lookup = || resolve(&pool, transport, "alias@next.test", &signer);
    let alias = "/.well-known/webfinger?resource=acct%3Aalias%40next.test";
    let canonical = "/.well-known/webfinger?resource=acct%3Ajo%40peer.test";
    let record = |id: &str| {
        json!({"subject":"acct:jo@peer.test","links":[
            {"rel":"self","type":"text/html","href":"https://peer.test/profile"},
            {"rel":"self","type":"application/ld+json; profile=\"https://www.w3.org/ns/activitystreams\"","href":id},
            {"rel":"self","type":"application/json","href":"https://peer.test/wrong"}
        ]})
    };
    let pem = String::from_utf8(
        openssl::rsa::Rsa::generate(2048)
            .unwrap()
            .public_key_to_pem()
            .unwrap(),
    )
    .unwrap();
    let actor = |id: &str| {
        json!({"id":id,"type":["Person","Other"],"preferredUsername":"Jo",
      "inbox":"https://peer.test/inbox/jo","endpoints":{"sharedInbox":"https://peer.test/inbox"},
      "publicKey":{"id":format!("{id}#key"),"owner":id,"publicKeyPem":pem}})
    };
    let first = "https://peer.test/users/jo";
    let second = "https://peer.test/actor?id=92";
    let jrd = "application/jrd+json";
    let ap = "application/activity+json";
    assert_eq!(
        resolve(&pool, transport, "jo@local.test", &signer).await,
        Err(Invalid)
    );
    assert!(fixture.log.requests.lock().unwrap().is_empty());
    put(alias, jrd, record(first));
    put(canonical, jrd, record(second));
    assert_eq!(lookup().await, Err(Invalid));
    put(canonical, jrd, record(first));
    for field in [
        "/inbox",
        "/publicKey/owner",
        "/publicKey/id",
        "/publicKey/publicKeyPem",
        "/preferredUsername",
        "/id",
        "/endpoints/sharedInbox",
    ] {
        let mut doc = actor(first);
        *doc.pointer_mut(field).unwrap() = json!("https://next.test/evil");
        put("/users/jo", ap, doc);
        assert_eq!(lookup().await, Err(Invalid), "{field}");
    }
    for suffix in ["/other-key", "/main-key/extra", "/main-key?x"] {
        let mut doc = actor(first);
        doc["publicKey"]["id"] = json!(format!("{first}{suffix}"));
        put("/users/jo", ap, doc);
        assert_eq!(lookup().await, Err(Invalid), "{suffix}");
    }
    let mut missing = actor(first);
    missing.as_object_mut().unwrap().remove("inbox");
    put("/users/jo", ap, missing);
    assert_eq!(lookup().await, Err(Invalid));
    put("/users/jo", ap, actor(first));
    let old = lookup().await.unwrap();
    assert_eq!(lookup().await.unwrap(), old);
    let mut withheld = actor(first);
    withheld["suspended"] = json!(true);
    put("/users/jo", ap, withheld);
    assert_eq!(lookup().await, Err(Invalid));
    // A validated origin refresh and staff reversal may arrive in either order.
    let restriction = async |db: &mut sqlx::PgConnection| {
        sqlx::query_scalar::<_, i64>(
            "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
            VALUES($1,1,'suspend','') RETURNING id",
        )
        .bind(old)
        .fetch_one(db)
        .await
        .unwrap()
    };
    let reverse = async |db: &mut sqlx::PgConnection, decision: i64| {
        sqlx::query(
            "UPDATE fedis.account_decisions SET reversed_by=1,reversed_at=now() WHERE id=$1",
        )
        .bind(decision)
        .execute(db)
        .await
        .unwrap();
    };
    let hidden = async |db: &mut sqlx::PgConnection| {
        sqlx::query_as::<_, (bool, bool)>(
            "SELECT suspended,origin_suspended FROM fedis.accounts WHERE id=$1",
        )
        .bind(old)
        .fetch_one(db)
        .await
        .unwrap()
    };
    let one = restriction(&mut admin).await;
    reverse(&mut admin, one).await;
    assert_eq!(hidden(&mut admin).await, (true, true));
    let two = restriction(&mut admin).await;
    put("/users/jo", ap, actor(first));
    assert_eq!(lookup().await, Err(Invalid));
    assert_eq!(hidden(&mut admin).await, (true, false));
    reverse(&mut admin, two).await;
    assert_eq!(hidden(&mut admin).await, (false, false));
    assert_eq!(lookup().await.unwrap(), old);
    sqlx::query(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                     source_text,content_html,audience)
                 VALUES(65536,$1,'https://peer.test/post','https://peer.test/post',
                        now(),now(),'private','private','direct')",
    )
    .bind(old)
    .execute(&mut admin)
    .await
    .unwrap();
    sqlx::query("INSERT INTO fedis.post_recipients VALUES (65536,$1,true)")
        .bind(old)
        .execute(&mut admin)
        .await
        .unwrap();
    incoming::owner(&mut admin).await.unwrap();
    let executor = crate::search::Executor::new(pool.clone());
    let resolver = crate::search::Resolver {
        transport,
        signer: &signer,
        executor: &executor,
    };
    let digest = &[b'b'; 32];
    let search = |term| resolver.search(digest, term, true);
    let count = || fixture.log.requests.lock().unwrap().len();
    let before = count();
    assert!(
        resolver
            .search(digest, first, false)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        resolver
            .search(&[0; 32], first, true)
            .await
            .unwrap()
            .is_none()
    );
    for term in [
        "jo@pe",
        "jo@local.test",
        "https://127.0.0.1/",
        "http://peer.test/",
    ] {
        assert!(search(term).await.unwrap().is_none());
    }
    assert_eq!(count(), before);
    assert!(search("https://peer.test/missing").await.unwrap().is_none());
    assert!(transport.active.lock().unwrap().is_empty());
    for term in ["@JO@peer.test", first] {
        let hit = search(term).await.unwrap().unwrap();
        let account = &hit["account"];
        assert_eq!(account["id"], old.to_string());
        for field in ["avatar", "header", "note", "created_at"] {
            assert!(account[field].is_string(), "{field}");
        }
        assert!(account.get("source").is_none());
    }
    // The page of a profile or post leads to its document on the same server.
    let page = "https://peer.test/@jo";
    put("/@jo", ap, actor(first));
    assert_eq!(
        search(page).await.unwrap().unwrap()["account"]["id"],
        old.to_string()
    );
    let post = "https://peer.test/post";
    for (named, there) in [
        ("https://other.test/post", post),
        ("https://peer.test/@jo/1", post),
        (post, "https://peer.test/another"),
    ] {
        put("/@jo/1", ap, json!({"type":"Note","id":named}));
        put("/post", ap, json!({"type":"Note","id":there}));
        let before = count();
        assert!(search("https://peer.test/@jo/1").await.unwrap().is_none());
        assert!(count() - before <= 2, "{named}");
    }
    put("/@jo/1", ap, json!({"type":"Note","id":post}));
    put(
        "/post",
        ap,
        json!({"type":"Note","id":post,"content":"untrusted"}),
    );
    assert!(search(post).await.unwrap().is_none());
    sqlx::query("UPDATE fedis.posts SET audience='unlisted' WHERE id=65536")
        .execute(&mut admin)
        .await
        .unwrap();
    for address in [post, "https://peer.test/@jo/1"] {
        assert_eq!(
            search(address).await.unwrap().unwrap()["status"]["content"],
            "private"
        );
    }
    sqlx::raw_sql(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                      source_text,content_html,audience)
         SELECT 65537,id,'https://local.test/quoted','https://local.test/quoted',
                now(),now(),'quoted','quoted','public' FROM fedis.accounts WHERE username='alice';
         INSERT INTO fedis.post_quotes VALUES
            (65536,'https://local.test/quoted',65537,'https://local.test/auth','accepted')",
    )
    .execute(&mut admin)
    .await
    .unwrap();
    assert_eq!(
        search(post).await.unwrap().unwrap()["status"]["quote"]["quoted_status"]["content"],
        "quoted"
    );
    for severity in [Severity::Silence, Severity::Suspend] {
        transport
            .policy
            .write()
            .unwrap()
            .set(
                "local.test",
                Some(Restrictions {
                    severity,
                    ..Default::default()
                }),
            )
            .unwrap();
        assert!(search(post).await.unwrap().is_none());
    }
    transport
        .policy
        .write()
        .unwrap()
        .set("local.test", None)
        .unwrap();
    assert!(search(post).await.unwrap().is_some());
    transport
        .policy
        .write()
        .unwrap()
        .set(
            "peer.test",
            Some(Restrictions {
                severity: Severity::Suspend,
                ..Default::default()
            }),
        )
        .unwrap();
    let before = count();
    assert!(search(post).await.unwrap().is_none());
    assert_eq!(count(), before);
    transport
        .policy
        .write()
        .unwrap()
        .set("peer.test", None)
        .unwrap();
    sqlx::query(
        "INSERT INTO fedis.mutes(muter,muted) SELECT id,$1 FROM fedis.accounts WHERE username='alice'",
    )
    .bind(old)
    .execute(&mut admin)
    .await
    .unwrap();
    // Whoever knows the address still gets there.
    assert!(search(post).await.unwrap().is_some());
    assert!(search(first).await.unwrap().is_some());
    sqlx::query("UPDATE fedis.posts SET audience='direct' WHERE id=65536")
        .execute(&mut admin)
        .await
        .unwrap();
    put(alias, jrd, record(second));
    put(canonical, jrd, record(second));
    let mut new_doc = actor(second);
    new_doc["type"] = json!("Person");
    put("/actor?id=92", ap, new_doc);
    let new = lookup().await.unwrap();
    assert_ne!(old, new);
    let rows: Vec<(i64, Option<String>, String, bool)> = sqlx::query_as(
        "SELECT a.account_id,a.handle,i.actor_uri,g.account_id IS NOT NULL
         FROM fedis.remote_actors a JOIN fedis.account_ids i ON i.id=a.account_id
         LEFT JOIN fedis.post_recipients g ON g.account_id=a.account_id ORDER BY a.handle NULLS FIRST",
    )
    .fetch_all(&mut admin)
    .await
    .unwrap();
    assert_eq!(
        rows,
        vec![
            (old, None, first.into(), true),
            (new, Some("jo@peer.test".into()), second.into(), false)
        ]
    );
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Docker with postgres:19 and Mastodon v5.0.4"]
async fn mastodon_signatures() {
    let _guard = TEST_SIGNER.lock().await;
    use serde_json::json;
    use std::process::{Command, Stdio};

    let (_cluster, _, pool) = local_database().await;
    let local = "https://local.test/actor";
    let mut db = pool.acquire().await.unwrap();
    let signer = Signer::load(&mut db, local, &[42; 32])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        Signer::load(&mut db, local, &[43; 32]).await.err(),
        Some("local actor unavailable")
    );
    let doc = crate::actors::document(&mut db, local, &[42; 32])
        .await
        .unwrap()
        .unwrap();
    let mut fixture = Fixture::start().await;
    let body = Bytes::from(
        json!({
            "id":"https://local.test/activity/1", "actor":local,
            "type":"Follow", "object":"https://peer.test/users/jo"
        })
        .to_string(),
    );
    let post = || Request::Post {
        signer: signer.clone(),
        body: body.clone(),
    };
    fixture
        .transport
        .policy
        .write()
        .unwrap()
        .set(
            "next.test",
            Some(Restrictions {
                severity: Severity::Suspend,
                ..Default::default()
            }),
        )
        .unwrap();
    for target in ["https://next.test/inbox", "https://private.test/inbox"] {
        assert_eq!(
            fixture.send(target, post()).await.unwrap_err(),
            Error::Denied
        );
    }
    assert!(fixture.log.dials.lock().unwrap().is_empty());
    for (peer, format) in [
        ("peer.test", SignatureFormat::Cavage),
        ("peer.test:8443", SignatureFormat::Rfc9421),
    ] {
        let origin = format!("https://{peer}");
        fixture
            .transport
            .set_signature_format(&url(&origin), format);
        fixture
            .send(
                &format!("{origin}/users/jo?x=%2F+y"),
                Request::SignedGet {
                    signer: signer.clone(),
                },
            )
            .await
            .unwrap();
        let inbox = format!("{origin}/lost?user=jo");
        assert_eq!(fixture.send(&inbox, post()).await.unwrap_err(), Error::Http);
        tokio::time::sleep(Duration::from_millis(1050)).await;
        fixture.send(&inbox, post()).await.unwrap();
        let requests = std::mem::take(&mut *fixture.log.requests.lock().unwrap());
        assert_eq!(requests.len(), 3);
        assert_eq!(requests[0].method(), Method::GET);
        assert_eq!(requests[0].uri(), "/users/jo?x=%2F+y");
        assert_eq!(requests[0].headers()["accept"], discovery::ACCEPT);
        for req in &requests[1..] {
            assert_eq!(req.method(), Method::POST);
            assert_eq!(req.body(), &body);
        }
        for req in requests.iter() {
            assert_eq!(req.headers()["host"], peer);
            assert_eq!(
                req.headers().contains_key("signature-input"),
                format == SignatureFormat::Rfc9421
            );
        }
        assert_ne!(
            requests[1].headers()["signature"],
            requests[2].headers()["signature"]
        );
        let mut peer = Command::new("docker")
            .args([
                "run",
                "--rm",
                "--network",
                "none",
                "-i",
                "--entrypoint",
                "ruby",
                "ghcr.io/mastodon/mastodon:v5.0.4",
                "-e",
                include_str!("../../docs/experiments/mastodon-signatures.rb"),
            ])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = peer.stdin.take().unwrap();
        for req in requests.iter() {
            let headers = req
                .headers()
                .iter()
                .map(|(k, v)| (k.as_str(), v.to_str().unwrap()))
                .collect::<std::collections::BTreeMap<_, _>>();
            let capture = json!({
                "key":doc["publicKey"], "verb":req.method().as_str().to_lowercase(),
                "target":req.uri().to_string(), "headers":headers,
                "body":std::str::from_utf8(req.body()).unwrap()
            });
            writeln!(input, "{capture}").unwrap();
        }
        drop(input);
        assert!(peer.wait().unwrap().success());
    }
}

#[cfg(unix)]
mod incoming;

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn signed_delivery() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (cluster, mut admin, _) = local_database().await;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(cluster.primary().username("fedis_runtime"))
        .await?;
    let fixture = Fixture::start().await;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES
            (70000,'https://local.test/users/alice'), (70001,'https://peer.test/bob');
         INSERT INTO fedis.accounts(id,kind,username) VALUES
            (70000,'local','alice'), (70001,'remote','bob');
         INSERT INTO fedis.users(email,state) VALUES ('alice@local.test','active');
         INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT 70000,id,'manager' FROM fedis.users;
         INSERT INTO fedis.remote_actors(account_id,key_id,public_pem,inbox,shared_inbox)
            VALUES(70001,'key','pem','https://peer.test/bob/inbox','https://peer.test/stall');
         INSERT INTO fedis.local_follows(follower,followed,active) VALUES(70001,70000,true);",
    )
    .execute(&mut admin)
    .await?;
    async fn publish(admin: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
        sqlx::raw_sql(
        "SELECT fedis.record_post_event(fedis.insert_text_post(70000,100,'test','test','',false,
            NULL,'followers','{}','{}'));"
    ).execute(&mut *admin).await?;
        sqlx::query(
            "SELECT fedis.expand_create(job_id,generation) FROM fedis.claim_jobs('expand',1)",
        )
        .execute(admin)
        .await?;
        Ok(())
    }
    publish(&mut admin).await?;
    let deliver = || deliver_one(&pool, "local.test", &fixture.transport, &[42; 32]);
    // Lose the worker once the peer has recorded the POST.
    tokio::select! {
        result=deliver()=>panic!("unexpected completion {result:?}"),
        _=fixture.log.stalled.notified()=>{
            // A stalled peer must leave the sole runtime connection available.
            let _db=timeout(Duration::from_secs(1), pool.acquire()).await.unwrap()?;
        }
    }
    let old: (i64, i64) = sqlx::query_as(
        "UPDATE fedis.jobs SET lease_until=clock_timestamp()-interval '1 second'
        WHERE kind='deliver' RETURNING id,generation",
    )
    .fetch_one(&mut admin)
    .await?;
    fixture
        .log
        .documents
        .lock()
        .unwrap()
        .insert("/stall".into(), ("application/json", serde_json::json!({})));
    assert_eq!(deliver().await?, Some(true));
    assert!(
        !sqlx::query_scalar::<_, bool>("SELECT fedis.finish_delivery($1,$2,'temporary')")
            .bind(old.0)
            .bind(old.1)
            .fetch_one(&pool)
            .await?
    );
    let status: (String, i32) = sqlx::query_as("SELECT outcome,attempts FROM fedis.deliveries")
        .fetch_one(&mut admin)
        .await?;
    assert_eq!(status, ("sent".into(), 2));
    {
        let requests = fixture.log.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].body(), requests[1].body());
        let doc: serde_json::Value = serde_json::from_slice(requests[0].body()).unwrap();
        assert!(doc["id"].as_str().unwrap().ends_with("/activity"));
        assert!(doc.get("bcc").is_none());
        assert!(
            requests
                .iter()
                .all(|r| r.headers().contains_key("signature"))
        );
    }
    for change in [
        "UPDATE fedis.posts SET version=2 WHERE version=1",
        "UPDATE fedis.remote_actors SET shared_inbox='https://peer.test/changed'",
        "UPDATE fedis.local_follows SET active=false",
    ] {
        publish(&mut admin).await?;
        sqlx::query(change).execute(&mut admin).await?;
        assert_eq!(deliver().await?, Some(true));
        assert_eq!(fixture.log.requests.lock().unwrap().len(), 2);
    }
    sqlx::query("DELETE FROM fedis.local_follows")
        .execute(&mut admin)
        .await?;
    let request = serde_json::json!({"type":"Follow","id":"https://peer.test/bob#1",
        "actor":"https://peer.test/bob","object":"https://local.test/users/alice"});
    let receipt: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.inbox(sender,key_id,target,body)
        VALUES('https://peer.test/bob','key','https://local.test/inbox',$1) RETURNING id",
    )
    .bind(request.to_string().as_bytes())
    .fetch_one(&mut admin)
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.record_follow($1)")
            .bind(receipt)
            .fetch_one(&pool)
            .await?
    );
    assert_eq!(deliver().await?, Some(true));
    let requests = fixture.log.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let reply = &requests[2];
    assert_eq!(reply.uri().path(), "/bob/inbox");
    assert!(reply.headers().contains_key("signature"));
    let doc: serde_json::Value = serde_json::from_slice(reply.body()).unwrap();
    assert_eq!(doc["type"], "Accept");
    assert_eq!(doc["object"], request);
    Ok(())
}

#[cfg(unix)]
pub(crate) mod pair;

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn signed_report() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    incoming::owner(&mut admin).await?;
    let fixture = Fixture::start().await;
    fixture.log.documents.lock().unwrap().insert(
        "/bob/inbox".into(),
        ("application/json", serde_json::json!({})),
    );
    sqlx::raw_sql(
        "SELECT fedis.cache_actor('https://peer.test/bob','bob','peer.test',
        'key','pem','https://peer.test/bob/inbox',NULL);
        SELECT * FROM fedis.submit_report(repeat('b',32)::bytea,
        (SELECT account_id FROM fedis.remote_actors),'{}','comment','other','{}',true,NULL)",
    )
    .execute(&mut admin)
    .await?;
    assert_eq!(
        deliver_one(&pool, "local.test", &fixture.transport, &[42; 32]).await?,
        Some(true)
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT outcome FROM fedis.deliveries WHERE flag")
            .fetch_one(&mut admin)
            .await?,
        "sent"
    );
    let requests = fixture.log.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(
        request.headers()["signature"]
            .to_str()
            .unwrap()
            .contains("https://local.test/actor#")
    );
    let doc: serde_json::Value = serde_json::from_slice(request.body()).unwrap();
    assert_eq!(doc["type"], "Flag");
    assert_eq!(doc["actor"], "https://local.test/actor");
    assert_eq!(doc["object"], serde_json::json!(["https://peer.test/bob"]));
    Ok(())
}

/// A report from the web client waits for a slow server longer than its bearer
/// lasts, but not longer than the person stays signed in and allowed.
#[cfg(unix)]
#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn browser_report() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    incoming::owner(&mut admin).await?;
    let fixture = Fixture::start().await;
    sqlx::raw_sql(
        "SELECT fedis.cache_actor('https://peer.test/bob','bob','peer.test',
            'key','pem','https://peer.test/stall',NULL);
         INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
             content_html,audience)
         SELECT 70000,account_id,uri,uri,now(),now(),'for followers','followers'
         FROM fedis.remote_actors CROSS JOIN (VALUES ('https://peer.test/post')) AS data(uri)",
    )
    .execute(&mut admin)
    .await?;
    const FOLLOW: &str = "SELECT fedis.local_relationship(repeat('f',32)::bytea,
        (SELECT account_id FROM fedis.remote_actors),'follow',NULL,NULL);
        UPDATE fedis.local_follows SET active=true";
    // A new sign-in, whose bearer is `f`, sends each report.
    const OPEN: &str = "INSERT INTO fedis.browser_grants(digest,user_id,idle_until,ends_at)
        SELECT repeat('w',32)::bytea,id,now()+interval '30 days',now()+interval '400 days'
        FROM fedis.users ON CONFLICT DO NOTHING";
    const BEARER: &str = "SELECT * FROM fedis.open_browser(repeat('w',32)::bytea,NULL,$1)";
    let submit = async |admin: &mut sqlx::PgConnection, bearer: [u8; 32]| {
        let answer: (i32, String) = sqlx::query_as(
            "SELECT * FROM fedis.submit_report($1,(SELECT account_id FROM fedis.remote_actors),
             '{70000}','comment','other','{}',true,NULL)",
        )
        .bind(bearer.as_slice())
        .fetch_one(admin)
        .await
        .unwrap();
        assert_eq!(answer.0, 200);
        assert!(answer.1.contains("\"forwarded\": true"), "{}", answer.1);
    };
    let flags = || {
        let requests = fixture.log.requests.lock().unwrap();
        requests
            .iter()
            .map(|r| serde_json::from_slice::<serde_json::Value>(r.body()).unwrap())
            .filter(|doc| doc["type"] == "Flag")
            .collect::<Vec<_>>()
    };
    let deliver = || deliver_one(&pool, "local.test", &fixture.transport, &[42; 32]);

    sqlx::raw_sql(OPEN).execute(&mut admin).await?;
    sqlx::query(BEARER)
        .bind([b'f'; 32].as_slice())
        .execute(&mut admin)
        .await?;
    // The follow itself is not on its way any more.
    sqlx::raw_sql(FOLLOW).execute(&mut admin).await?;
    sqlx::raw_sql("UPDATE fedis.deliveries SET outcome='sent'")
        .execute(&mut admin)
        .await?;
    submit(&mut admin, [b'f'; 32]).await;
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT digest IS NULL AND grant_id IS NOT NULL FROM fedis.report_flags"
        )
        .fetch_one(&mut admin)
        .await?
    );
    // The other server does not answer until the hour is over. The next bearer
    // of the browser clears the old one away.
    tokio::select! {
        result = deliver() => panic!("unexpected completion {result:?}"),
        _ = fixture.log.stalled.notified() => {}
    }
    sqlx::raw_sql(
        "UPDATE fedis.jobs SET lease_until=clock_timestamp()-interval '1 second'
            WHERE kind='deliver';
         UPDATE fedis.issued_tokens SET expires_at=clock_timestamp() WHERE expires_at IS NOT NULL",
    )
    .execute(&mut admin)
    .await?;
    sqlx::query(BEARER)
        .bind([b'g'; 32].as_slice())
        .execute(&mut admin)
        .await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM fedis.issued_tokens WHERE token_digest=repeat('f',32)::bytea"
        )
        .fetch_one(&mut admin)
        .await?,
        0
    );
    fixture
        .log
        .documents
        .lock()
        .unwrap()
        .insert("/stall".into(), ("application/json", serde_json::json!({})));
    assert_eq!(deliver().await?, Some(true));
    let sent = flags();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0], sent[1]);
    assert_eq!(
        sent[1]["object"],
        serde_json::json!(["https://peer.test/bob", "https://peer.test/post"])
    );
    assert!(!sent[1].to_string().contains("alice"));

    let block = "SELECT fedis.local_relationship(repeat('f',32)::bytea,
        (SELECT account_id FROM fedis.remote_actors),'block',NULL,NULL)";
    for (bearer, change, arrives) in [
        (b'f', "SELECT 1", true),
        (
            b'f',
            "SELECT fedis.sign_out(NULL,repeat('w',32)::bytea)",
            false,
        ),
        (
            b'f',
            "UPDATE fedis.browser_grants SET idle_until=clock_timestamp()",
            false,
        ),
        (
            b'f',
            "UPDATE fedis.users SET state='disabled'; UPDATE fedis.users SET state='active'",
            false,
        ),
        (
            b'f',
            "INSERT INTO fedis.membership_permissions
                SELECT id,'submit_reports',false FROM fedis.account_memberships",
            false,
        ),
        // Whoever cannot read the post any more does not pass it on.
        (
            b'f',
            "INSERT INTO fedis.membership_permissions
                SELECT id,'read_followers_only',false FROM fedis.account_memberships",
            false,
        ),
        (b'f', "DELETE FROM fedis.local_follows", false),
        // Blocking somebody after the report withdraws nothing.
        (b'f', block, true),
        (
            b'f',
            "INSERT INTO fedis.local_blocks SELECT r.account_id,m.account_id
                FROM fedis.account_memberships m CROSS JOIN fedis.remote_actors r",
            false,
        ),
        // An app has no browser. Its report still ends with its token.
        (b'b', "SELECT 1", true),
        (
            b'b',
            "DELETE FROM fedis.issued_tokens WHERE grant_id IS NULL",
            false,
        ),
    ] {
        sqlx::raw_sql(
            "DELETE FROM fedis.membership_permissions; DELETE FROM fedis.local_blocks;
             DELETE FROM fedis.browser_grants",
        )
        .execute(&mut admin)
        .await?;
        sqlx::raw_sql(OPEN).execute(&mut admin).await?;
        sqlx::query(BEARER)
            .bind([b'f'; 32].as_slice())
            .execute(&mut admin)
            .await?;
        sqlx::raw_sql(FOLLOW).execute(&mut admin).await?;
        if bearer == b'b' {
            // Changed rights have ended the token of the app.
            sqlx::raw_sql(
                "INSERT INTO fedis.issued_tokens(token_digest,code_digest,membership_id,
                     application_id,grant_generation,callback,scopes)
                 SELECT repeat('b',32)::bytea,repeat('c',32)::bytea,m.id,a.id,a.grant_generation,
                     a.callbacks[1],a.scopes
                 FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0
                 ON CONFLICT DO NOTHING",
            )
            .execute(&mut admin)
            .await?;
        }
        let before = flags().len();
        submit(&mut admin, [bearer; 32]).await;
        sqlx::raw_sql(change).execute(&mut admin).await?;
        while deliver().await? == Some(true) {}
        assert_eq!(flags().len() - before, usize::from(arrives), "{change}");
    }
    Ok(())
}

#[cfg(unix)]
async fn domain_admin(db: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "SELECT fedis.set_staff(user_id,id,ARRAY['manage_domain','manage_domain'],ARRAY['peer.test','cdn.peer.test'])
            FROM fedis.account_memberships;
         UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:write:domain_blocks'];
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
             grant_generation,callback,scopes)
         SELECT repeat('d',32)::bytea,repeat('e',32)::bytea,m.id,a.id,a.grant_generation,
             a.callbacks[1],ARRAY['admin:write:domain_blocks']
         FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.id>0;"
    ).execute(db).await?;
    Ok(())
}

#[cfg(unix)]
async fn change_domain(
    pool: &sqlx::PgPool,
    domain: &str,
    item: Option<i64>,
    patch: Option<&str>,
) -> i64 {
    let (code, id): (i32, Option<String>) = sqlx::query_as(
        "SELECT code,payload::jsonb->>'id' FROM fedis.change_domain(repeat('d',32)::bytea,$1,$2,$3::text::jsonb,NULL)")
        .bind(item).bind(domain).bind(patch).fetch_one(pool).await.unwrap();
    assert_eq!(code, 200);
    id.map(|id| id.parse().unwrap()).unwrap_or_default()
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn domain_delivery_and_cleanup() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    incoming::owner(&mut admin).await?;
    domain_admin(&mut admin).await?;
    let mut fixture = Fixture::start().await;
    sqlx::raw_sql(
        "SELECT fedis.cache_actor('https://peer.test/bob','bob','peer.test',
        'key','pem','https://peer.test/bob/inbox',NULL);
        INSERT INTO fedis.remote_cache(source,state,expires,bytes,actor_host,file_host)
        SELECT int4send(i),'missing',now()+interval '1 day',0,
            'author.example',CASE WHEN i=90 THEN 'notpeer.test' ELSE 'cdn.peer.test' END
            FROM generate_series(1,90) i;",
    )
    .execute(&mut admin)
    .await?;
    let queue_flag = async |db: &mut sqlx::PgConnection, note: &str| {
        let code: i32 = sqlx::query_scalar(
            "SELECT code FROM fedis.submit_report(repeat('b',32)::bytea,
             (SELECT account_id FROM fedis.remote_actors),'{}',$1,'other','{}',true,NULL)",
        )
        .bind(note)
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(code, 200);
    };
    let delivered = async |fixture: &Fixture| {
        let before = fixture.log.requests.lock().unwrap().len();
        assert_eq!(
            deliver_one(&pool, "local.test", &fixture.transport, &[42; 32])
                .await
                .unwrap(),
            Some(true)
        );
        let requests = fixture.log.requests.lock().unwrap();
        assert_eq!(requests.len(), before + 1);
        assert_eq!(requests.last().unwrap().uri().path(), "/bob/inbox");
    };
    queue_flag(&mut admin, "before the rule").await;
    delivered(&fixture).await;
    let parent = change_domain(&pool, "peer.test", None, Some(r#"{"severity":"noop"}"#)).await;
    queue_flag(&mut admin, "no limit").await;
    delivered(&fixture).await;
    change_domain(
        &pool,
        "peer.test",
        Some(parent),
        Some(r#"{"severity":"silence"}"#),
    )
    .await;
    queue_flag(&mut admin, "limited").await;
    delivered(&fixture).await;

    let child = change_domain(
        &pool,
        "cdn.peer.test",
        None,
        Some(r#"{"severity":"noop","reject_media":true}"#),
    )
    .await;
    queue_flag(&mut admin, "pending at suspension").await;
    fixture.log.requests.lock().unwrap().clear();
    fixture.log.dials.lock().unwrap().clear();
    let (release, wait) = std::sync::mpsc::channel();
    let wait = Mutex::new(wait);
    let started = Arc::new(Notify::new());
    let signal = started.clone();
    let resolver = fixture.transport.resolve.clone();
    fixture.transport.resolve = Arc::new(move |_| {
        signal.notify_one();
        wait.lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        Ok(vec![PUBLIC.parse().unwrap()])
    });
    let block = async {
        timeout(Duration::from_secs(10), started.notified())
            .await
            .unwrap();
        change_domain(
            &pool,
            "peer.test",
            Some(parent),
            Some(r#"{"severity":"suspend"}"#),
        )
        .await;
        release.send(()).unwrap();
    };
    let (sent, ()) = tokio::join!(
        deliver_one(&pool, "local.test", &fixture.transport, &[42; 32]),
        block
    );
    assert_eq!(sent?, Some(true));
    assert!(fixture.log.requests.lock().unwrap().is_empty());
    assert!(fixture.log.dials.lock().unwrap().is_empty());
    assert_eq!(
        sqlx::query_scalar::<_, String>(
            "SELECT outcome FROM fedis.deliveries WHERE flag ORDER BY id DESC LIMIT 1"
        )
        .fetch_one(&mut admin)
        .await?,
        "permanent"
    );
    assert!(
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT fedis.cache_origin_actor('https://peer.test/bob','bob','peer.test',
        'key','changed','https://peer.test/bob/inbox',NULL,false)"
        )
        .fetch_one(&pool)
        .await?
        .is_none()
    );
    change_domain(&pool, "peer.test", Some(parent), None).await;
    fixture.transport.resolve = resolver;
    queue_flag(&mut admin, "after lifting").await;
    delivered(&fixture).await;
    change_domain(
        &pool,
        "cdn.peer.test",
        Some(child),
        Some(r#"{"severity":"silence"}"#),
    )
    .await;
    let batch = async || {
        let job = crate::jobs::claim(&pool, "local.test", "domain_cleanup", 1)
            .await
            .unwrap()
            .pop()
            .unwrap();
        assert!(
            job.finish(&pool, "local.test", async |tx| crate::jobs::process_batch(
                "domain_cleanup",
                &job,
                tx
            )
            .await)
                .await
                .unwrap()
        );
    };
    // Two stale jobs cannot touch the cache. A current one must resume.
    for expected in [90_i64, 90, 26] {
        batch().await;
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.remote_cache")
                .fetch_one(&mut admin)
                .await?,
            expected
        );
    }
    batch().await;
    assert_eq!(
        sqlx::query_scalar::<_, String>("SELECT file_host FROM fedis.remote_cache")
            .fetch_one(&mut admin)
            .await?,
        "notpeer.test"
    );
    assert!(
        crate::jobs::claim(&pool, "local.test", "domain_cleanup", 1)
            .await?
            .is_empty()
    );
    Ok(())
}

// Child process for tests/serve/feed_load.rs. Keep the loopback route and
// disposable trust root confined to a unit test build.
#[tokio::test]
#[ignore = "launched by the remote burst test"]
async fn delivery_role() {
    use std::env;
    let Ok(role) = env::var("BURST_ROLE") else {
        return;
    };
    let port: u16 = env::var("BURST_DB").unwrap().parse().unwrap();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .connect(&format!(
            "postgres://fedis_runtime:synthetic-secret@127.0.0.1:{port}/postgres"
        ))
        .await
        .unwrap();
    let domain = "one.test";
    if role != "worker" {
        let listener = TcpListener::bind("127.0.0.1:8080").await.unwrap();
        tokio::spawn(crate::serve(
            listener,
            pool.clone(),
            domain.into(),
            std::future::pending(),
        ));
    }
    if role == "http" {
        std::future::pending::<()>().await;
    }
    let key = zeroize::Zeroizing::new([1; 32]);
    Signer::load(
        &mut pool.acquire().await.unwrap(),
        "https://one.test/users/bob",
        &key,
    )
    .await
    .unwrap()
    .unwrap();
    let sink: u16 = env::var("BURST_SINK").unwrap().parse().unwrap();
    let mut transport = Transport::with_resolver(Arc::new(|_| Ok(vec![PUBLIC.parse().unwrap()])));
    let mut roots = RootCertStore::empty();
    roots
        .add(
            std::fs::read(env::var_os("BURST_CERT").unwrap())
                .unwrap()
                .into(),
        )
        .unwrap();
    transport.tls = connector(roots);
    transport.route = Some(Arc::new(move |_| SocketAddr::from(([127, 0, 0, 1], sink))));
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    std::fs::write(env::var_os("BURST_READY").unwrap(), []).unwrap();
    crate::jobs::run_federation_worker(pool, domain.into(), shutdown, transport, key)
        .await
        .unwrap();
}

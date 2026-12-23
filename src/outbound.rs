//! Shared HTTPS transport for federation. One new, pinned connection per hop.

mod delivery;
pub use delivery::deliver_one;
pub(crate) use delivery::retry_after;
pub mod discovery;

use crate::actors::Signer;
use crate::domain_policy::{Operation, Policy};
use axum::{
    body::Bytes,
    http::{self, HeaderValue, Method, Response, header},
};
use flate2::bufread::GzDecoder;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::{net::TcpStream, task::spawn_blocking, time::timeout};
use tokio_rustls::{
    TlsConnector,
    rustls::{ClientConfig, RootCertStore, pki_types::ServerName},
};
use url::{Origin, Position, Url};

const MAX_ACTIVE: usize = 16;
const MAX_BODY: usize = 1024 * 1024;
const MAX_HEADERS: usize = 32 * 1024;
const MAX_URL: usize = 8192;
const MAX_REDIRECTS: usize = 3;

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    Denied,
    InvalidRequest,
    Signing,
    Busy,
    Timeout,
    Resolution,
    Connection,
    Tls,
    Http,
    Redirect,
    Encoding,
    TooLarge,
}

/// Only an unsigned read with an Accept header can follow a redirect.
/// Signed requests carry headers for exactly one target. The transport
/// supplies Host (the URL authority), encoding negotiation and framing.
pub enum Request {
    Get { accept: HeaderValue },
    SignedGet { signer: Signer },
    Post { signer: Signer, body: Bytes },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SignatureFormat {
    Cavage,
    Rfc9421,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum SlotKind {
    Regular,
    SenderKey,
}

type Reservation = (String, u16, SlotKind);
type Active = Arc<Mutex<HashSet<Reservation>>>;
type Resolver = dyn Fn(&str) -> io::Result<Vec<IpAddr>> + Send + Sync;

struct Slot {
    active: Active,
    reservation: Reservation,
}

impl Slot {
    fn reserve(active: &Active, host: &str, port: u16, kind: SlotKind) -> Result<Self, Error> {
        let reservation = (host.to_owned(), port, kind);
        let mut slots = active.lock().unwrap();
        if slots.len() >= MAX_ACTIVE || !slots.insert(reservation.clone()) {
            return Err(Error::Busy);
        }
        Ok(Self {
            active: active.clone(),
            reservation,
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.active.lock().unwrap().remove(&self.reservation);
    }
}

/// Share admission across workers. An origin can hold one regular slot
/// and one sender key lookup, both counted against MAX_ACTIVE.
#[derive(Clone)]
pub struct Transport {
    database: Option<sqlx::PgPool>,
    active: Active,
    slot_kind: SlotKind,
    pub(crate) policy: Arc<RwLock<Policy>>,
    resolve: Arc<Resolver>,
    formats: HashMap<Origin, SignatureFormat>,
    tls: TlsConnector,
    deadline: Duration,
    response_limit: usize,
    #[cfg(test)]
    route: Option<Arc<dyn Fn(SocketAddr) -> SocketAddr + Send + Sync>>,
}

impl Transport {
    #[cfg(test)]
    pub(crate) fn with_resolver(resolve: Arc<Resolver>) -> Self {
        Self {
            resolve,
            ..Self::new(Default::default())
        }
    }

    pub fn new(policy: Arc<RwLock<Policy>>) -> Self {
        Self {
            active: Active::default(),
            slot_kind: SlotKind::Regular,
            database: None,
            policy,
            // Absolute names avoid local search domains.
            resolve: Arc::new(|host| {
                Ok((format!("{host}."), 0)
                    .to_socket_addrs()?
                    .map(|a| a.ip())
                    .collect())
            }),
            formats: HashMap::new(),
            tls: connector(RootCertStore::from_iter(
                webpki_roots::TLS_SERVER_ROOTS.iter().cloned(),
            )),
            deadline: Duration::from_secs(10),
            response_limit: MAX_BODY,
            #[cfg(test)]
            route: None,
        }
    }

    /// Keep connection slots and local restrictions shared, including when
    /// a caller provides its own transport to a database-backed operation.
    pub(crate) fn for_instance(&self, pool: &sqlx::PgPool) -> Self {
        Self {
            database: Some(pool.clone()),
            ..self.clone()
        }
    }

    pub(crate) async fn check(
        &self,
        actor: &Url,
        url: &Url,
        operation: Operation,
    ) -> Result<(), Error> {
        if let Some(pool) = &self.database {
            let allowed: bool = sqlx::query_scalar("SELECT fedis.permit_origins($1,$2,$3)")
                .bind(actor.as_str())
                .bind(url.as_str())
                .bind(match operation {
                    Operation::Federation => "federation",
                    Operation::Media => "media",
                    Operation::Report => "report",
                })
                .fetch_one(pool)
                .await
                .map_err(|_| Error::Busy)?;
            if !allowed {
                return Err(Error::Denied);
            }
        }
        self.policy
            .try_read()
            .map_err(|_| Error::Busy)?
            .check(actor, url, operation)
            .map_err(|_| Error::Denied)?;
        Ok(())
    }

    /// Pin the supported format for a destination origin before sharing the transport.
    pub fn set_signature_format(&mut self, peer: &Url, format: SignatureFormat) {
        self.formats.insert(peer.origin(), format);
    }

    pub(crate) fn permits_actor(&self, actor: &Url) -> bool {
        self.policy
            .try_read()
            .is_ok_and(|policy| policy.check(actor, actor, Operation::Federation).is_ok())
    }

    /// Public profile data must come from the verified actor origin.
    /// No redirects, cookies, user token or local signing credentials.
    pub(crate) async fn public_profile(
        &self,
        actor: &Url,
        name: &str,
    ) -> Option<serde_json::Value> {
        let mut url = actor.join("/api/v1/accounts/lookup").ok()?;
        url.query_pairs_mut().append_pair("acct", name);
        // The app opens the profile and outbox concurrently. Wait for the
        // existing per-origin slot within the caller's profile deadline.
        loop {
            match self.public_json(actor, &url).await {
                Err(Error::Busy) => tokio::time::sleep(Duration::from_millis(75)).await,
                result => return result.ok(),
            }
        }
    }

    pub(crate) async fn public_json(
        &self,
        actor: &Url,
        url: &Url,
    ) -> Result<serde_json::Value, Error> {
        if actor.origin() != url.origin() {
            return Err(Error::Denied);
        }
        let response = timeout(
            self.deadline,
            self.attempt(
                actor,
                Operation::Federation,
                url,
                &Request::Get {
                    accept: HeaderValue::from_static("application/json"),
                },
                SignatureFormat::Cavage,
                &|| async { Ok(()) },
            ),
        )
        .await
        .map_err(|_| Error::Timeout)??;
        let mut types = response.headers().get_all(header::CONTENT_TYPE).iter();
        let mime = types
            .next()
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.parse::<mime::Mime>().ok())
            .ok_or(Error::InvalidRequest)?;
        if response.status() != 200
            || mime.essence_str() != "application/json"
            || types.next().is_some()
        {
            return Err(Error::InvalidRequest);
        }
        self.check(actor, url, Operation::Federation).await?;
        serde_json::from_slice(response.body()).map_err(|_| Error::InvalidRequest)
    }

    // Mastodon headers can exceed the normal 1 MiB response limit.
    // Keep the larger allowance confined to screened profile images.
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(crate) async fn profile_image(
        &self,
        actor: &Url,
        src: &Url,
    ) -> Result<Response<Bytes>, Error> {
        Self {
            response_limit: 2 * MAX_BODY,
            ..self.clone()
        }
        .send(
            actor,
            Operation::Media,
            src,
            Request::Get {
                accept: HeaderValue::from_static("image/png, image/jpeg"),
            },
        )
        .await
    }

    pub async fn send(
        &self,
        actor: &Url,
        operation: Operation,
        destination: &Url,
        request: Request,
    ) -> Result<Response<Bytes>, Error> {
        self.send_checked(actor, operation, destination, request, || async { Ok(()) })
            .await
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(crate) fn permits_media(&self, actor: &Url, source: &Url) -> bool {
        self.policy
            .try_read()
            .is_ok_and(|policy| policy.check(actor, source, Operation::Media).is_ok())
    }

    pub(crate) async fn send_checked<F: Future<Output = Result<(), Error>>>(
        &self,
        actor: &Url,
        operation: Operation,
        destination: &Url,
        request: Request,
        authorize: impl Fn() -> F,
    ) -> Result<Response<Bytes>, Error> {
        if destination.as_str().len() > MAX_URL || actor.as_str().len() > MAX_URL {
            return Err(Error::InvalidRequest);
        }
        timeout(self.deadline, async {
            let mut url = destination.clone();
            for hop in 0..=MAX_REDIRECTS {
                let configured = self.formats.get(&url.origin()).copied();
                let format = configured.unwrap_or(SignatureFormat::Cavage);
                let mut response = self
                    .attempt(actor, operation, &url, &request, format, &authorize)
                    .await?;
                // One signed negotiation attempt for unknown peers, inside the
                // original deadline. Ambiguous delivery failures go to the caller.
                if configured.is_none()
                    && !matches!(request, Request::Get { .. })
                    && matches!(response.status().as_u16(), 400 | 401)
                {
                    response = self
                        .attempt(
                            actor,
                            operation,
                            &url,
                            &request,
                            SignatureFormat::Rfc9421,
                            &authorize,
                        )
                        .await?;
                }
                if !response.status().is_redirection() {
                    if !matches!(request, Request::Post { .. }) {
                        self.check(actor, &url, operation).await?;
                    }
                    return Ok(response);
                }
                // Cache access must remain tied to the exact screened media source.
                if operation == Operation::Media
                    || hop == MAX_REDIRECTS
                    || !matches!(request, Request::Get { .. })
                    || !matches!(response.status().as_u16(), 301 | 302 | 303 | 307 | 308)
                {
                    return Err(Error::Redirect);
                }
                let mut locations = response.headers().get_all(header::LOCATION).iter();
                let (Some(location), None) = (locations.next(), locations.next()) else {
                    return Err(Error::Redirect);
                };
                url = url
                    .join(location.to_str().map_err(|_| Error::Redirect)?)
                    .map_err(|_| Error::Redirect)?;
            }
            Err(Error::Redirect)
        })
        .await
        .map_err(|_| Error::Timeout)?
    }

    /// Screen an endpoint without contacting the provider. Sending must
    /// independently resolve and pin a fresh public address.
    pub(crate) async fn screen_push(&self, url: &Url) -> Result<(), Error> {
        if !self.permits_actor(url) || url.fragment().is_some() || url.as_str().len() > MAX_URL {
            return Err(Error::Denied);
        }
        let host = url.domain().ok_or(Error::Denied)?.trim_end_matches('.');
        let port = url.port().unwrap_or(443);
        if port == 0 {
            return Err(Error::Denied);
        }
        ServerName::try_from(host.to_owned()).map_err(|_| Error::Denied)?;
        let slot = Slot::reserve(&self.active, host, port, self.slot_kind)?;
        timeout(self.deadline, self.resolve_public(slot))
            .await
            .map_err(|_| Error::Timeout)??;
        Ok(())
    }

    async fn resolve_public(&self, slot: Slot) -> Result<(Slot, IpAddr), Error> {
        // Keep the reservation in blocking work, even if its caller times out.
        let resolve = self.resolve.clone();
        let (slot, addresses) = spawn_blocking(move || {
            let answers = resolve(&slot.reservation.0);
            (slot, answers)
        })
        .await
        .map_err(|_| Error::Resolution)?;
        let addresses = addresses.map_err(|_| Error::Resolution)?;
        let first = *addresses.first().ok_or(Error::Resolution)?;
        if !addresses.into_iter().all(public) {
            return Err(Error::Denied);
        }

        Ok((slot, first))
    }

    async fn attempt<F: Future<Output = Result<(), Error>>>(
        &self,
        actor: &Url,
        operation: Operation,
        url: &Url,
        request: &Request,
        format: SignatureFormat,
        authorize: &impl Fn() -> F,
    ) -> Result<Response<Bytes>, Error> {
        let outgoing = build(request, url, format, operation);
        self.exchange(actor, operation, url, outgoing, async || {
            authorize().await?;
            Ok(None)
        })
        .await
    }

    pub(crate) async fn push(
        &self,
        url: &Url,
        authorization: HeaderValue,
        body: Bytes,
        authorize: impl AsyncFnOnce() -> Result<Option<i32>, Error>,
    ) -> Result<Response<Bytes>, Error> {
        if url.fragment().is_some() || url.as_str().len() > MAX_URL {
            return Err(Error::Denied);
        }
        let outgoing = http::Request::post(&url[Position::BeforePath..Position::AfterQuery])
            .header(
                header::HOST,
                &url[Position::BeforeHost..Position::AfterPort],
            )
            .header(header::AUTHORIZATION, authorization)
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_ENCODING, "aes128gcm")
            .body(Full::new(body))
            .map_err(|_| Error::InvalidRequest)?;
        timeout(
            self.deadline,
            self.exchange(
                url,
                Operation::Federation,
                url,
                async { Ok(outgoing) },
                authorize,
            ),
        )
        .await
        .map_err(|_| Error::Timeout)?
    }

    async fn exchange(
        &self,
        actor: &Url,
        operation: Operation,
        url: &Url,
        outgoing: impl Future<Output = Result<http::Request<Full<Bytes>>, Error>>,
        authorize: impl AsyncFnOnce() -> Result<Option<i32>, Error>,
    ) -> Result<Response<Bytes>, Error> {
        self.check(actor, url, operation).await?;
        let host = url.domain().ok_or(Error::Denied)?.trim_end_matches('.');
        let port = url.port().unwrap_or(443);
        if port == 0 || url.as_str().len() > MAX_URL {
            return Err(Error::InvalidRequest);
        }
        let name = ServerName::try_from(host.to_owned()).map_err(|_| Error::Denied)?;
        let slot = Slot::reserve(&self.active, host, port, self.slot_kind)?;
        let mut outgoing = outgoing.await?;
        let (slot, first) = self.resolve_public(slot).await?;
        self.check(actor, url, operation).await?;
        let address = SocketAddr::new(first, port);
        #[cfg(test)]
        let address = self.route.as_ref().map_or(address, |route| route(address));
        let stream = TcpStream::connect(address)
            .await
            .map_err(|_| Error::Connection)?;
        let tls = self
            .tls
            .connect(name, stream)
            .await
            .map_err(|_| Error::Tls)?;
        let (mut client, connection) = http1::Builder::new()
            .max_buf_size(MAX_HEADERS)
            .handshake(TokioIo::new(tls))
            .await
            .map_err(|_| Error::Http)?;
        self.check(actor, url, operation).await?;
        // The final database authorization checks the route and policy in
        // one snapshot. Do not wait for another connection after it.
        if let Some(ttl) = authorize().await? {
            outgoing.headers_mut().insert("ttl", ttl.into());
        }
        self.policy
            .try_read()
            .map_err(|_| Error::Busy)?
            .check(actor, url, operation)
            .map_err(|_| Error::Denied)?;
        let exchange = async {
            let response = client
                .send_request(outgoing)
                .await
                .map_err(|_| Error::Http)?;
            receive(response, self.response_limit).await
        };
        // Drive the connection inline. Cancellation drops the socket as well.
        tokio::pin!(exchange);
        let mut response = tokio::select! {
            response = &mut exchange => response?,
            _ = connection => exchange.await?,
        };
        if !response.status().is_redirection() {
            decode(&mut response, slot, self.response_limit).await?;
        }
        Ok(response)
    }
}

fn connector(roots: RootCertStore) -> TlsConnector {
    TlsConnector::from(Arc::new(
        ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    ))
}

// Conservatively exclude IANA special-purpose networks, including translation
// and transition prefixes, and the Azure platform virtual address.
fn public(address: IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [168, 63, 129, 16]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 31, 196, _]
                | [192, 52, 193, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [192, 175, 48, _]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            matches!(segments[0], 0x2000..=0x3fff)
                && !matches!(
                    segments,
                    [0x2001, 0..=0x1ff | 0xdb8, ..]
                        | [0x2002, ..]
                        | [0x2620, 0x4f, 0x8000, ..]
                        | [0x3fff, 0..=0xfff, ..]
                )
        }
    }
}

async fn build(
    request: &Request,
    url: &Url,
    format: SignatureFormat,
    operation: Operation,
) -> Result<http::Request<Full<Bytes>>, Error> {
    let (method, body) = match request {
        Request::Post { body, .. } => (Method::POST, body.clone()),
        _ => (Method::GET, Bytes::new()),
    };
    if body.len() > MAX_BODY {
        return Err(Error::TooLarge);
    }
    let mut builder = http::Request::builder()
        .method(method)
        .uri(&url[Position::BeforePath..Position::AfterQuery])
        .header(
            header::HOST,
            &url[Position::BeforeHost..Position::AfterPort],
        )
        .header(
            header::USER_AGENT,
            concat!("Fedis/", env!("CARGO_PKG_VERSION")),
        )
        .header(header::ACCEPT_ENCODING, "gzip");
    let signer = match request {
        Request::Get { accept } => {
            if accept.len() > MAX_HEADERS {
                return Err(Error::TooLarge);
            }
            return builder
                .header(header::ACCEPT, accept)
                .body(Full::new(body))
                .map_err(|_| Error::InvalidRequest);
        }
        Request::SignedGet { signer } => {
            builder = builder.header(
                header::ACCEPT,
                if operation == Operation::Media {
                    "*/*"
                } else {
                    discovery::ACCEPT
                },
            );
            signer
        }
        Request::Post { signer, .. } => {
            builder = builder.header(header::CONTENT_TYPE, "application/activity+json");
            builder = match format {
                SignatureFormat::Cavage => {
                    builder.header("digest", actpub_httpsig::sha256_digest_header(&body))
                }
                SignatureFormat::Rfc9421 => builder.header(
                    "content-digest",
                    actpub_httpsig::content_digest_header(&body),
                ),
            };
            signer
        }
    };
    let outgoing = builder
        .header(
            header::DATE,
            httpdate::fmt_http_date(std::time::SystemTime::now()),
        )
        .body(Full::new(body))
        .map_err(|_| Error::InvalidRequest)?;
    signer
        .sign(outgoing, format)
        .await
        .map_err(|_| Error::Signing)
}

async fn receive(
    response: Response<hyper::body::Incoming>,
    limit: usize,
) -> Result<Response<Bytes>, Error> {
    let (parts, mut body) = response.into_parts();
    let mut bytes = Vec::new();
    if !parts.status.is_redirection() {
        while let Some(frame) = body.frame().await {
            if let Ok(chunk) = frame.map_err(|_| Error::Http)?.into_data() {
                if chunk.len() > limit - bytes.len() {
                    return Err(Error::TooLarge);
                }
                bytes.extend_from_slice(&chunk);
            }
        }
    }
    Ok(Response::from_parts(parts, bytes.into()))
}

async fn decode(response: &mut Response<Bytes>, slot: Slot, limit: usize) -> Result<(), Error> {
    let mut encodings = response.headers().get_all(header::CONTENT_ENCODING).iter();
    let Some(encoding) = encodings.next() else {
        return Ok(());
    };
    if encodings.next().is_some() {
        return Err(Error::Encoding);
    }
    if encoding.as_bytes().eq_ignore_ascii_case(b"identity") {
        return Ok(());
    }
    if !encoding.as_bytes().eq_ignore_ascii_case(b"gzip") {
        return Err(Error::Encoding);
    }
    let compressed = std::mem::take(response.body_mut());
    *response.body_mut() = spawn_blocking(move || {
        let _slot = slot;
        let mut decoder = GzDecoder::new(compressed.as_ref());
        let mut output = Vec::new();
        decoder
            .by_ref()
            .take(limit as u64 + 1)
            .read_to_end(&mut output)
            .map_err(|_| Error::Encoding)?;
        if output.len() > limit {
            return Err(Error::TooLarge);
        }
        if !decoder.into_inner().is_empty() {
            return Err(Error::Encoding);
        }
        Ok(Bytes::from(output))
    })
    .await
    .map_err(|_| Error::Encoding)??;
    response.headers_mut().remove(header::CONTENT_ENCODING);
    response.headers_mut().remove(header::CONTENT_LENGTH);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests;

/// Serialize after private recipient IDs have been captured. Strip blind
/// addressing even inside embedded objects and arrays.
pub fn wire_payload(mut activity: serde_json::Value) -> Result<Vec<u8>, serde_json::Error> {
    fn strip(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Object(fields) => {
                fields.remove("bto");
                fields.remove("bcc");
                fields.values_mut().for_each(strip);
            }
            serde_json::Value::Array(items) => items.iter_mut().for_each(strip),
            _ => {}
        }
    }
    strip(&mut activity);
    serde_json::to_vec(&activity)
}

#[test]
fn blind_addresses_stay_local() {
    use serde_json::json;
    let payload = wire_payload(json!({"to":"public","bto":"alice","bcc":["bob"],
        "object":[{"bcc":"alice","bto":["bob"],"cc":["visible"]}]}))
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&payload).unwrap(),
        json!({"to":"public","object":[{"cc":["visible"]}]})
    );
}

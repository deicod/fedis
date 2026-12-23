//! A page of images through the real handlers, a TLS origin and PostgreSQL.
use super::*;
use crate::{
    media::{Storage, Store},
    profiles, uploads,
    uploads::files::DECODES,
};
use axum::{
    Extension, Router,
    http::HeaderMap,
    routing::{get, post},
};
use futures_util::future::join_all;
use std::{net::SocketAddr, os::unix::fs::PermissionsExt, time::Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const KEEP: &str = "private, max-age=300";
const PUBLIC: &str = "https://www.w3.org/ns/activitystreams#Public";

struct Site {
    addr: SocketAddr,
    admin: sqlx::PgConnection,
    pool: sqlx::PgPool,
    log: Arc<Log>,
    store: Arc<Store>,
    instance: crate::Instance,
    uploads: uploads::Service,
    _running: tokio::sync::watch::Sender<()>,
    _files: tempfile::TempDir,
    _cluster: crate::support::Cluster,
}

struct Reply {
    code: u16,
    headers: HeaderMap,
    body: Bytes,
}

impl Reply {
    fn tag(&self) -> &str {
        self.headers["etag"].to_str().unwrap()
    }
}

async fn site() -> Result<Site, sqlx::Error> {
    let (cluster, mut admin, pool) = local_database().await;
    owner(&mut admin).await?;
    domain_admin(&mut admin).await?;
    sqlx::query(
        "UPDATE fedis.user_tokens SET token_digest=sha256(repeat('b',64)::bytea)
            WHERE token_digest=repeat('b',32)::bytea",
    )
    .execute(&mut admin)
    .await?;
    let Fixture { transport, log } = Fixture::start().await;
    let domain = "local.test".to_owned();
    let (_, federation) = crate::incoming::build(
        pool.clone(),
        domain.clone(),
        [1; 32].into(),
        true,
        transport,
    );
    let files = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let store = Arc::new(Store::open(files.path()).unwrap());
    let mut instance = preview_instance(pool.clone(), domain);
    // Uploads stop as soon as the sender is gone.
    let (running, shutdown) = tokio::sync::watch::channel(());
    instance.shutdown = shutdown;
    let uploads = uploads::Service::new(Some(store.clone()));
    let app = Router::new()
        .route(
            "/media/{id}/{version}/{variant}",
            get(uploads::files::serve),
        )
        .route("/api/v1/accounts/{id}/images/{kind}", get(profiles::image))
        .route("/api/v2/media", post(uploads::create))
        .layer(Extension(federation))
        .layer(Extension(uploads.clone()))
        .with_state(instance.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Ok(Site {
        addr,
        admin,
        pool,
        log,
        store,
        instance,
        uploads,
        _running: running,
        _files: files,
        _cluster: cluster,
    })
}

impl Site {
    /// Return the profile image path of a new remote author.
    async fn author(&self, name: &str, picture: &str) -> Result<(String, i64), sqlx::Error> {
        let actor = format!("https://peer.test/users/{name}");
        let id = sqlx::query_scalar(
            "SELECT fedis.cache_actor($1,$2,'peer.test',$1 || '#key','pem',$1 || '/inbox',NULL)",
        )
        .bind(&actor)
        .bind(name)
        .fetch_one(&self.pool)
        .await?;
        self.picture(&actor, name, picture).await;
        Ok((actor, id))
    }

    async fn picture(&self, actor: &str, name: &str, picture: &str) {
        let card = json!({"uri":actor,"username":name,"acct":name,"url":actor,
            "avatar":picture,"header":picture,"created_at":"2020-05-01T00:00:00.000Z",
            "followers_count":1,"following_count":1,"statuses_count":1});
        let entry = (url(actor), &card);
        profiles::seed(&self.instance, "https://peer.test", std::iter::once(entry)).await;
    }

    async fn deliver(&mut self, actor: &str, doc: serde_json::Value) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
            VALUES($1,$1||'#key','https://local.test/inbox',$2) RETURNING id",
        )
        .bind(actor)
        .bind(doc.to_string().into_bytes())
        .fetch_one(&mut self.admin)
        .await
    }

    async fn note(
        &mut self,
        actor: &str,
        name: &str,
        files: &[String],
    ) -> Result<i64, sqlx::Error> {
        let work = self.deliver(actor, note(actor, name, files)).await?;
        sqlx::query_scalar("SELECT fedis.import_note($1)")
            .bind(work)
            .fetch_one(&self.pool)
            .await
    }

    async fn read(&self, path: &str, headers: &[(&str, &str)]) -> Reply {
        read(self.addr, path, headers).await
    }

    fn fetched(&self) -> usize {
        self.log.requests.lock().unwrap().len()
    }
}

fn note(actor: &str, name: &str, files: &[String]) -> serde_json::Value {
    let id = format!("https://peer.test/notes/{name}");
    let docs: Vec<_> = files
        .iter()
        .map(|file| json!({"type":"Document","url":format!("https://peer.test/{file}")}))
        .collect();
    json!({"type":"Create","actor":actor,"id":format!("{id}/create"),
        "object":{"type":"Note","attributedTo":actor,"id":id,"published":"2026-01-01T00:00:00Z",
        "content":"hello","to":[PUBLIC],"attachment":docs}})
}

async fn read(addr: SocketAddr, path: &str, headers: &[(&str, &str)]) -> Reply {
    let stream = TcpStream::connect(addr).await.unwrap();
    let (mut client, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
    tokio::spawn(connection);
    let mut request = http::Request::builder()
        .uri(path)
        .header("host", "local.test");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let response = client
        .send_request(request.body(Full::new(Bytes::new())).unwrap())
        .await
        .unwrap();
    let (parts, body) = response.into_parts();
    let reply = Reply {
        code: parts.status.as_u16(),
        headers: parts.headers,
        body: body.collect().await.unwrap().to_bytes(),
    };
    let kept = matches!(reply.code, 200 | 304);
    if kept {
        assert_eq!(reply.headers["cache-control"], KEEP, "{path}");
    } else {
        let policy = reply.headers["cache-control"].to_str().unwrap();
        assert!(policy.ends_with("no-store"), "{path}: {policy}");
    }
    reply
}

/// Read every image at once. Return the replies and the time until the last.
async fn page(site: &Site, paths: &[String], tags: Option<&[Reply]>) -> (Vec<Reply>, Duration) {
    let start = Instant::now();
    let replies = join_all(paths.iter().enumerate().map(|(n, path)| async move {
        let tag = tags.map(|replies| replies[n].tag());
        let headers: Vec<_> = tag.iter().map(|tag| ("if-none-match", *tag)).collect();
        site.read(path, &headers).await
    }))
    .await;
    (replies, start.elapsed())
}

fn weight(replies: &[Reply]) -> usize {
    replies.iter().map(|reply| reply.body.len()).sum()
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19 and cargo build --locked"]
async fn page_of_images() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let mut site = site().await?;
    let mut paths = Vec::new();
    for n in 0..20 {
        let name = format!("author{n}");
        let (actor, id) = site
            .author(&name, &format!("https://next.test/photo/avatar{n}"))
            .await?;
        paths.push(format!("/api/v1/accounts/{id}/images/avatar"));
        if n % 4 == 0 {
            let files: Vec<_> = (n..n + 4).map(|n| format!("photo/{n}")).collect();
            let post = site.note(&actor, &name, &files).await?;
            paths.extend((1..=4).map(|n| format!("/media/r{post}-{n}/1/preview")));
        }
    }
    assert_eq!(paths.len(), 40);

    // Four uploads hold every upload slot from before the first read.
    let mut uploads = Vec::new();
    for _ in 0..4 {
        let mut socket = TcpStream::connect(site.addr).await.unwrap();
        let head = "--b\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a\"\r\n\r\n";
        let tail = "photo\r\n--b--\r\n";
        socket
            .write_all(
                format!(
                    "POST /api/v2/media HTTP/1.1\r\nHost: local.test\r\nConnection: close\r\n\
                    Authorization: Bearer {}\r\nContent-Type: multipart/form-data; boundary=b\r\n\
                    Content-Length: {}\r\n\r\n{head}",
                    "b".repeat(64),
                    head.len() + tail.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        uploads.push((socket, tail));
    }
    timeout(Duration::from_secs(5), async {
        while sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.media_reservations")
            .fetch_one(&mut site.admin)
            .await
            .unwrap()
            < 4
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let decoded = || DECODES.load(Ordering::Relaxed);
    let before = decoded();
    let (cold, elapsed) = page(&site, &paths, None).await;
    assert!(cold.iter().all(|reply| reply.code == 200));
    assert!(
        cold.iter()
            .all(|r| r.headers["content-type"] == "image/jpeg")
    );
    assert!(cold.iter().all(|r| r.body.starts_with(b"\xff\xd8")));
    assert_eq!((site.fetched(), decoded() - before), (40, 40));
    println!("cold: {} bytes in {elapsed:?}", weight(&cold));

    // The second visitor costs no request to the origin and no decode.
    let (warm, elapsed) = page(&site, &paths, None).await;
    assert_eq!((site.fetched(), decoded() - before), (40, 40));
    for (a, b) in cold.iter().zip(&warm) {
        assert_eq!((b.code, &b.body, b.tag()), (200, &a.body, a.tag()));
    }
    println!("warm: {} bytes in {elapsed:?}", weight(&warm));
    // A browser asks again after five minutes and gets no bytes.
    let (again, _) = page(&site, &paths, Some(&warm)).await;
    assert!(again.iter().all(|reply| reply.code == 304));
    assert_eq!((weight(&again), site.fetched()), (0, 40));

    // More unread downloads than there are places. Sockets cannot buffer them.
    let size = 16 << 20;
    let large = site
        .store
        .write(Storage::Cache, vec![7; size].as_slice(), size as u64)
        .unwrap();
    let full = paths.iter().find(|path| path.ends_with("-1/1/preview"));
    let full = full.unwrap().replace("preview", "full");
    let tag = site.read(&full, &[]).await.tag().to_owned();
    let changed = sqlx::query(
        "UPDATE fedis.remote_cache SET full_key=$1,bytes=preview_size+$2
        WHERE encode(sha256(full_key::bytea),'hex')=trim(both '\"' from $3)",
    )
    .bind(large.key.as_str())
    .bind(size as i64)
    .bind(tag)
    .execute(&mut site.admin)
    .await?;
    assert_eq!(changed.rows_affected(), 1);
    let mut stuck = Vec::new();
    for _ in 0..20 {
        let mut socket = TcpStream::connect(site.addr).await.unwrap();
        socket
            .write_all(format!("GET {full} HTTP/1.1\r\nHost: local.test\r\n\r\n").as_bytes())
            .await
            .unwrap();
        stuck.push(socket);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (crowded, elapsed) = page(&site, &paths, None).await;
    assert!(crowded.iter().all(|reply| reply.code == 200));
    assert_eq!(weight(&crowded), weight(&cold));
    println!("behind 20 stuck readers: {elapsed:?}");
    drop(stuck);

    // Uploads were never refused or cut by the page.
    for (mut socket, tail) in uploads {
        socket.write_all(tail.as_bytes()).await.unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 202 "), "{response}");
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19 and cargo build --locked"]
async fn two_pages_of_photos() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let mut site = site().await?;
    let mut pages = Vec::new();
    for page in 0..2 {
        let mut paths = Vec::new();
        for n in 0..5 {
            let name = format!("author{page}{n}");
            let (actor, _) = site.author(&name, "https://next.test/photo/avatar").await?;
            let files: Vec<_> = (0..4).map(|i| format!("photo/large{page}{n}{i}")).collect();
            let post = site.note(&actor, &name, &files).await?;
            paths.extend((1..=4).map(|n| format!("/media/r{post}-{n}/1/preview")));
        }
        pages.push(paths);
    }
    let mut cold = Vec::new();
    for paths in &pages {
        let (replies, elapsed) = page(&site, paths, None).await;
        assert!(replies.iter().all(|reply| reply.code == 200));
        println!("{} bytes in {elapsed:?}", weight(&replies));
        cold.push(replies);
    }
    assert_eq!(site.fetched(), 40);
    let kept: i64 = sqlx::query_scalar(
        "SELECT sum(bytes)::bigint FROM fedis.remote_cache WHERE full_type='image/jpeg'",
    )
    .fetch_one(&mut site.admin)
    .await?;
    println!("{kept} bytes in the cache");
    // Neither previews nor full files of both pages cost another request.
    for (paths, cold) in pages.iter().zip(&cold) {
        let (warm, _) = page(&site, paths, None).await;
        for (a, b) in cold.iter().zip(&warm) {
            assert_eq!((b.code, &b.body, b.tag()), (200, &a.body, a.tag()));
        }
        let full: Vec<_> = paths
            .iter()
            .map(|path| path.replace("preview", "full"))
            .collect();
        let (full, _) = page(&site, &full, None).await;
        for reply in &full {
            assert_eq!(
                (reply.code, &reply.headers["content-type"]),
                (200, &header::HeaderValue::from_static("image/jpeg"))
            );
        }
    }
    assert_eq!(site.fetched(), 40);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19 and cargo build --locked"]
async fn current_rules_for_kept_images() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let mut site = site().await?;
    let (actor, id) = site.author("bob", "https://peer.test/pause").await?;
    let bearer = format!("Bearer {}", "b".repeat(64));
    let alice = [("authorization", bearer.as_str())];
    let avatar = format!("/api/v1/accounts/{id}/images/avatar");
    let decoded = || DECODES.load(Ordering::Relaxed);
    let before = decoded();

    // The first reader leaves during the fetch. The others share its result.
    let addr = site.addr;
    let path = avatar.clone();
    let first = tokio::spawn(async move { read(addr, &path, &[]).await.code });
    timeout(Duration::from_secs(10), site.log.stalled.notified())
        .await
        .unwrap();
    first.abort();
    let others = join_all((0..10).map(|_| site.read(&avatar, &[])));
    let (others, ()) = tokio::join!(others, async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        site.log.resume.notify_one();
    });
    assert!(others.iter().all(|reply| reply.code == 200));
    assert_eq!((site.fetched(), decoded() - before), (1, 1));

    // Someone who loses access during a fetch leaves the lease to others.
    let paused = site.note(&actor, "paused", &["pause".into()]).await?;
    let photo = format!("/media/r{paused}-1/1/preview");
    let (path, token) = (photo.clone(), bearer.clone());
    let blocked =
        tokio::spawn(async move { read(addr, &path, &[("authorization", &token)]).await.code });
    timeout(Duration::from_secs(10), site.log.stalled.notified())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO fedis.local_blocks SELECT id,$1 FROM fedis.accounts WHERE kind='local'",
    )
    .bind(id)
    .execute(&mut site.admin)
    .await?;
    let start = Instant::now();
    let (stranger, ()) = tokio::join!(site.read(&photo, &[]), async {
        site.log.resume.notify_one();
        timeout(Duration::from_secs(10), site.log.stalled.notified())
            .await
            .unwrap();
        site.log.resume.notify_one();
    });
    assert_eq!((blocked.await.unwrap(), stranger.code), (404, 200));
    assert!(start.elapsed() < Duration::from_secs(20));

    // A block hides cached copies from this account only.
    assert_eq!(site.read(&avatar, &alice).await.code, 404);
    assert_eq!(site.read(&photo, &alice).await.code, 404);
    assert_eq!(site.read(&avatar, &[]).await.code, 200);
    sqlx::query("DELETE FROM fedis.local_blocks")
        .execute(&mut site.admin)
        .await?;
    assert_eq!(site.read(&avatar, &alice).await.code, 200);
    assert_eq!(site.read(&photo, &alice).await.code, 200);

    // A domain rule applies before its cleanup removes the cached files.
    let held = site.fetched();
    let rule = change_domain(
        &site.pool,
        "peer.test",
        None,
        Some(r#"{"severity":"noop","reject_media":true}"#),
    )
    .await;
    let stale = stranger.tag().to_owned();
    for path in [&avatar, &photo] {
        assert_eq!(site.read(path, &[]).await.code, 404);
        let known = [("if-none-match", stale.as_str())];
        assert_eq!(site.read(path, &known).await.code, 404);
    }
    change_domain(&site.pool, "peer.test", Some(rule), None).await;
    assert_eq!(site.read(&avatar, &[]).await.code, 200);
    assert_eq!(site.read(&photo, &[]).await.code, 200);
    assert_eq!(site.fetched(), held);

    // Cache pressure can take a file away while its reader waits for a place.
    let places = site.uploads.reads.active.clone();
    let held = places.acquire_many_owned(16).await.unwrap();
    let before = site.fetched();
    let (reply, ()) = tokio::join!(read(addr, &photo, &[]), async {
        tokio::time::sleep(Duration::from_millis(500)).await;
        sqlx::query("DELETE FROM fedis.remote_cache WHERE full_key IS NOT NULL")
            .execute(&mut site.admin)
            .await
            .unwrap();
        drop(held);
        timeout(Duration::from_secs(10), site.log.stalled.notified())
            .await
            .unwrap();
        site.log.resume.notify_one();
    });
    assert_eq!((reply.code, site.fetched()), (200, before + 1));

    // A new avatar and an edited post answer with the new picture.
    let old = site.read(&avatar, &[]).await;
    sqlx::query(
        "UPDATE fedis.remote_profiles SET details=jsonb_set(details,'{avatar}',to_jsonb($1::text))",
    )
    .bind("https://next.test/photo/new")
    .execute(&mut site.admin)
    .await?;
    let new = site.read(&avatar, &[("if-none-match", old.tag())]).await;
    assert_eq!(new.code, 200);
    assert_ne!((new.tag(), &new.body), (old.tag(), &old.body));
    let mut edit = note(&actor, "paused", &["photo/edited".into()]);
    edit["type"] = json!("Update");
    edit["id"] = json!("https://peer.test/notes/paused/edit");
    edit["object"]["updated"] = json!("2026-01-02T00:00:00Z");
    let work = site.deliver(&actor, edit).await?;
    let applied: String = sqlx::query_scalar(
        "SELECT action FROM fedis.update_note($1,NULL,NULL) AS r(action,uri,version)",
    )
    .bind(work)
    .fetch_one(&site.pool)
    .await?;
    assert_eq!(applied, "applied");
    let edited = site
        .read(&photo.replace("/1/preview", "/2/preview"), &[])
        .await;
    assert_eq!(edited.code, 200);
    assert_ne!(edited.body, stranger.body);

    // After a deletion no version is left, not even for a matching ETag.
    let mut gone = json!({"type":"Delete","actor":actor,"id":"https://peer.test/gone"});
    gone["object"] = json!("https://peer.test/notes/paused");
    let work = site.deliver(&actor, gone).await?;
    sqlx::query("SELECT fedis.delete_note($1)")
        .bind(work)
        .execute(&site.pool)
        .await?;
    for (path, reply) in [
        (photo.clone(), &stranger),
        (photo.replace("/1/preview", "/2/preview"), &edited),
    ] {
        assert_eq!(site.read(&path, &[]).await.code, 404);
        let known = [("if-none-match", reply.tag())];
        assert_eq!(site.read(&path, &known).await.code, 404);
    }
    Ok(())
}

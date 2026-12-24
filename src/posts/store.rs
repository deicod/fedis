use super::Audience;
use sqlx::{Postgres, Transaction};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, PartialEq, Eq)]
pub(super) struct PostId(i64);

impl serde::Serialize for PostId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0.to_string())
    }
}

pub(super) struct TextPost<'a> {
    pub author_id: i64,
    pub source: &'a str,
    pub warning: &'a str,
    pub sensitive: bool,
    pub language: Option<&'a str>,
    pub audience: Audience,
    /// Resolved account ID and whether the recipient was visibly mentioned.
    pub recipients: &'a [(i64, bool)],
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Error {
    Invalid,
    Exhausted,
    Database,
}

fn render(source: &str) -> Result<String, Error> {
    if source.trim().is_empty() {
        return Err(Error::Invalid);
    }
    let mut html = String::from("<p>");
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '&' => html.push_str("&amp;"),
            '<' => html.push_str("&lt;"),
            '>' => html.push_str("&gt;"),
            '"' => html.push_str("&quot;"),
            '\'' => html.push_str("&#39;"),
            '\r' => {
                chars.next_if_eq(&'\n');
                html.push_str("<br>")
            }
            '\n' => html.push_str("<br>"),
            _ => html.push(c),
        }
    }
    html.push_str("</p>");
    Ok(html)
}

/// Caller must roll back the publish transaction on any failure.
pub(super) async fn insert(
    tx: &mut Transaction<'_, Postgres>,
    post: &TextPost<'_>,
    now: SystemTime,
) -> Result<PostId, Error> {
    let ms = now
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Invalid)?
        .as_millis();
    if !(1..1 << 47).contains(&ms) {
        return Err(Error::Invalid);
    }
    let audience = match post.audience {
        Audience::Public => "public",
        Audience::Unlisted => "unlisted",
        Audience::Followers => "followers",
        Audience::Direct => "direct",
        Audience::Limited => return Err(Error::Invalid),
    };
    let (accounts, mentions): (Vec<_>, Vec<_>) = post.recipients.iter().copied().unzip();
    sqlx::query_scalar::<_, Option<i64>>(
        "SELECT fedis.insert_text_post($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
    )
    .bind(post.author_id)
    .bind(ms as i64)
    .bind(post.source)
    .bind(render(post.source)?)
    .bind(post.warning)
    .bind(post.sensitive)
    .bind(post.language)
    .bind(audience)
    .bind(accounts)
    .bind(mentions)
    .fetch_one(&mut **tx)
    .await
    .map_err(|_| Error::Database)?
    .map(PostId)
    .ok_or(Error::Exhausted)
}

/// Record the current version in the same transaction as the post mutation.
pub(super) async fn record_event(
    tx: &mut Transaction<'_, Postgres>,
    post: &PostId,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar("SELECT fedis.record_post_event($1)")
        .bind(post.0)
        .fetch_one(&mut **tx)
        .await
}

#[test]
fn plain_text_only() {
    assert_eq!(render(" \n\t\u{2003}"), Err(Error::Invalid));
    assert_eq!(
        render("<script>'\"&\r\n\n\r☃").unwrap(),
        "<p>&lt;script&gt;&#39;&quot;&amp;<br><br><br>☃</p>"
    );
    assert_eq!(
        serde_json::to_value(PostId(i64::MAX)).unwrap(),
        i64::MAX.to_string()
    );
}

#[cfg(all(test, unix))]
use crate::support;

#[cfg(all(test, unix))]
async fn post_database() -> (support::Cluster, sqlx::PgConnection) {
    use crate::database::{connect, migrate};
    let cluster = support::Cluster::start(19);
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
    let options = cluster.primary().username("fedis_migrator");
    migrate(&options, "one.test").await.unwrap();
    let mut db = connect(&options).await.unwrap();
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES
        (65536,'https://one.test/users/alice'),(65537,'https://peer.test/users/alice');
        INSERT INTO fedis.accounts(id,kind,username) VALUES
        (65536,'local','renamed'),(65537,'remote','alice');",
    )
    .execute(&mut db)
    .await
    .unwrap();
    (cluster, db)
}

#[cfg(all(test, unix))]
#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn local_posts() {
    use sqlx::{Connection, Row};
    use std::time::Duration;
    let (_cluster, mut db) = post_database().await;
    let mut post = TextPost {
        author_id: 65536,
        source: " <b> & @bob\r\n☃ ",
        warning: "<warning>",
        sensitive: true,
        language: Some("en"),
        audience: Audience::Followers,
        recipients: &[(65537, false)],
    };
    let now = UNIX_EPOCH + Duration::from_millis(1767225600000);
    let mut tx = db.begin().await.unwrap();
    let first = insert(&mut tx, &post, now).await.unwrap();
    assert_eq!(first, PostId(115816896921600001));
    let row = sqlx::query(
        "SELECT *, published_at=received_at AND extract(epoch FROM published_at)=1767225600 AS times
         FROM fedis.posts JOIN fedis.post_recipients ON id=post_id",
    ).fetch_one(&mut *tx).await.unwrap();
    let uri = "https://one.test/users/alice/statuses/115816896921600001";
    for (field, expected) in [
        ("source_text", post.source),
        ("content_html", "<p> &lt;b&gt; &amp; @bob<br>☃ </p>"),
        ("spoiler_text", post.warning),
        ("language", "en"),
        ("audience", "followers"),
        ("object_uri", uri),
        ("url", "https://one.test/@alice/115816896921600001"),
    ] {
        assert_eq!(row.get::<String, _>(field), expected);
    }
    assert!(row.get::<bool, _>("times") && row.get::<bool, _>("sensitive"));
    assert_eq!(row.get::<i64, _>("account_id"), 65537);
    assert!(!row.get::<bool, _>("mentioned"));
    let actor = "https://one.test/users/alice";
    for (object, owner, expected) in [
        (uri, actor, Some(first.0)),
        (&*uri.replace("one", "peer"), actor, None),
        (uri, "https://peer.test/users/alice", None),
    ] {
        assert_eq!(
            sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.post_by_author($1,$2)")
                .bind(object)
                .bind(owner)
                .fetch_one(&mut *tx)
                .await
                .unwrap(),
            expected
        );
    }
    post.recipients = &[];
    sqlx::query("SELECT setval('fedis.status_suffix',65537,false)")
        .execute(&mut *tx)
        .await
        .unwrap();
    for suffix in 2..=16 {
        assert_eq!(
            insert(&mut tx, &post, now).await.unwrap(),
            PostId(first.0 + suffix - 1)
        );
    }
    sqlx::query("SELECT setval('fedis.status_suffix',1,false)")
        .execute(&mut *tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = db.begin().await.unwrap();
    assert_eq!(insert(&mut tx, &post, now).await, Err(Error::Exhausted));
    tx.rollback().await.unwrap();
    for (author, recipients) in [
        (65537, &[][..]),
        (65536, &[(65537, true), (65537, false)][..]),
    ] {
        let mut tx = db.begin().await.unwrap();
        post.author_id = author;
        post.recipients = recipients;
        assert_eq!(insert(&mut tx, &post, now).await, Err(Error::Database));
        tx.rollback().await.unwrap();
    }
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.posts")
            .fetch_one(&mut db)
            .await
            .unwrap(),
        16
    );
}

#[cfg(all(test, unix))]
#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn transactional_enqueue() {
    use crate::jobs::enqueue;
    use sqlx::Connection;

    let (_cluster, mut db) = post_database().await;
    let post = TextPost {
        author_id: 65536,
        source: "first version",
        warning: "",
        sensitive: false,
        language: None,
        audience: Audience::Followers,
        recipients: &[],
    };
    let mut tx = db.begin().await.unwrap();
    let first = insert(&mut tx, &post, SystemTime::now()).await.unwrap();
    let event = record_event(&mut tx, &first).await.unwrap();
    enqueue(&mut tx, "home", event).await.unwrap();
    enqueue(&mut tx, "home", event).await.unwrap();
    enqueue(&mut tx, "notifications", event).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    let second = insert(&mut tx, &post, SystemTime::now()).await.unwrap();
    let other = record_event(&mut tx, &second).await.unwrap();
    enqueue(&mut tx, "home", other).await.unwrap();
    tx.rollback().await.unwrap();

    let mut tx = db.begin().await.unwrap();
    let second = insert(&mut tx, &post, SystemTime::now()).await.unwrap();
    let other = record_event(&mut tx, &second).await.unwrap();
    let error = enqueue(&mut tx, "", other).await.unwrap_err();
    assert!(error.as_database_error().unwrap().is_check_violation());
    tx.rollback().await.unwrap();

    assert_eq!(
        sqlx::query_as::<_, (i64, i64, i64)>("SELECT id, post_id, version FROM fedis.post_events")
            .fetch_all(&mut db)
            .await
            .unwrap(),
        [(event, first.0, 1)]
    );
    assert_eq!(
        sqlx::query_as::<_, (String, i64, bool)>(
            "SELECT kind, work_id, generation = 0 AND lease_until IS NULL AND run_at <= clock_timestamp()
             FROM fedis.jobs ORDER BY kind"
        ).fetch_all(&mut db).await.unwrap(),
        [("home".into(), event, true), ("notifications".into(), event, true)]
    );
}

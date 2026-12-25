//! Private and direct posts with recipients on other servers
use super::{distribution::*, *};
use axum::{
    Extension,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

pub(super) const ALICE: &str = "https://local.test/users/alice";
pub(super) const ALEX: &str = "https://local.test/users/alex";
pub(super) const CAROL: &str = "https://peer.test/users/carol";
pub(super) const DAN: &str = "https://gone.test/users/dan";

/// Alice, Alex and the remote people Bob, Carol and Dan
pub(super) async fn people(
    admin: &mut PgConnection,
    pool: &PgPool,
) -> Result<[i64; 5], sqlx::Error> {
    owner(admin).await?;
    let mut ids = vec![
        sqlx::query_scalar("SELECT id FROM fedis.accounts")
            .fetch_one(&mut *admin)
            .await?,
    ];
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES(65536,'https://local.test/users/alex');
         INSERT INTO fedis.accounts(id,kind,username) VALUES(65536,'local','alex');",
    )
    .execute(admin)
    .await?;
    ids.push(65536);
    for (actor, name, host) in [
        (ACTOR, "bob", "peer.test"),
        (CAROL, "carol", "peer.test"),
        (DAN, "dan", "gone.test"),
    ] {
        ids.push(
            sqlx::query_scalar(
                "SELECT fedis.cache_actor($1,$2,$3,$1 || '#key','pem',$1 || '/inbox','https://' || $3 || '/inbox')",
            )
            .bind(actor)
            .bind(name)
            .bind(host)
            .fetch_one(pool)
            .await?,
        );
    }
    Ok(ids.try_into().unwrap())
}

pub(super) async fn publish(
    pool: &PgPool,
    text: &str,
    audience: &str,
    recipients: &[i64],
    parent: Option<i64>,
) -> Result<i64, String> {
    sqlx::query_scalar("SELECT fedis.publish(repeat('b',32)::bytea,$1,$1,'',false,NULL,$2,$3,$4)")
        .bind(text)
        .bind(audience)
        .bind(recipients)
        .bind(parent)
        .fetch_one(pool)
        .await
        .map_err(|e| e.as_database_error().unwrap().code().unwrap().into_owned())
}

async fn edit(pool: &PgPool, post: i64, text: &str) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT fedis.edit_status($1,repeat('b',32)::bytea,$2)")
        .bind(post)
        .bind(text)
        .execute(pool)
        .await?;
    Ok(())
}

/// Everything the workers would send now, ordered by inbox
pub(super) async fn sent(pool: &PgPool) -> Result<Vec<(String, Value)>, sqlx::Error> {
    drain(pool, "expand").await?;
    let mut all = vec![];
    while let Some(one) = take(pool).await? {
        all.push(one);
    }
    all.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(all)
}

fn inboxes(all: &[(String, Value)]) -> Vec<&str> {
    all.iter()
        .map(|(inbox, _)| inbox.strip_suffix("/inbox").unwrap())
        .collect()
}

/// Which of these signers may read the Note
async fn readers(pool: &PgPool, post: i64) -> Result<Vec<&'static str>, sqlx::Error> {
    let mut able = vec![];
    for signer in ["", ACTOR, CAROL, DAN] {
        let note: Option<String> = sqlx::query_scalar(
            "SELECT fedis.read_note($1 || '/statuses/' || $2::text,nullif($3,''))",
        )
        .bind(ALICE)
        .bind(post)
        .bind(signer)
        .fetch_one(pool)
        .await?;
        if note.is_some() {
            able.push(signer);
        }
    }
    Ok(able)
}

pub(super) async fn names(pool: &PgPool, post: i64) -> Result<Vec<String>, sqlx::Error> {
    let status: String =
        sqlx::query_scalar("SELECT payload FROM fedis.status_lookup($1,repeat('b',32)::bytea)")
            .bind(post)
            .fetch_one(pool)
            .await?;
    let status: Value = serde_json::from_str(&status).unwrap();
    let list = status["mentions"].as_array().unwrap();
    Ok(list
        .iter()
        .map(|one| one["acct"].as_str().unwrap().to_owned())
        .collect())
}

pub(super) fn tags(people: &[(&str, &str)]) -> Value {
    people
        .iter()
        .map(|(actor, name)| json!({"type":"Mention","href":actor,"name":name}))
        .collect()
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn direct_posts_to_remote_people() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    let [_, alex, bob, carol, dan] = people(&mut admin, &pool).await?;

    // IDs and names lead to the same Note. Everybody in it is visible, and each
    // server hears about it at the inbox of its own people only.
    for (text, ids) in [
        ("hello", &[bob, dan, alex][..]),
        ("@Bob@peer.test, (@dan@gone.test) @alex and @alice", &[]),
    ] {
        let post = publish(&pool, text, "direct", ids, None).await.unwrap();
        // A retry with the same key stays with the first result.
        assert_eq!(publish(&pool, text, "direct", ids, None).await, Ok(post));
        assert_eq!(readers(&pool, post).await?, [ACTOR, DAN]);
        let mut expected = vec!["alex", "bob@peer.test", "dan@gone.test"];
        if ids.is_empty() {
            expected.insert(1, "alice");
        }
        assert_eq!(names(&pool, post).await?, expected);
        let all = sent(&pool).await?;
        assert_eq!(inboxes(&all), [DAN, ACTOR]);
        assert_eq!(all[0].1, all[1].1);
        let create = &all[0].1;
        let note = &create["object"];
        assert_eq!(create["type"], "Create");
        for layer in [create, note] {
            assert_eq!(layer["to"], json!([ALEX, ACTOR, DAN]));
            assert_eq!(layer["cc"], json!([]));
        }
        assert_eq!(
            note["tag"],
            tags(&[
                (ALEX, "@alex@local.test"),
                (ACTOR, "@bob@peer.test"),
                (DAN, "@dan@gone.test")
            ])
        );

        // An edit reaches the same people, whether it still names them or not.
        // Adding a name grants nothing.
        edit(&pool, post, "@carol@peer.test instead of @dan@gone.test").await?;
        assert_eq!(readers(&pool, post).await?, [ACTOR, DAN]);
        let all = sent(&pool).await?;
        assert_eq!(inboxes(&all), [DAN, ACTOR]);
        assert_eq!(all[0].1["type"], "Update");
        assert_eq!(all[0].1["to"], note["to"]);
        assert_eq!(all[0].1["object"]["tag"], note["tag"]);
        expected.retain(|name| *name != "alice");
        assert_eq!(names(&pool, post).await?, expected);

        sqlx::query("SELECT fedis.delete_status($1,repeat('b',32)::bytea)")
            .bind(post)
            .execute(&pool)
            .await?;
        assert!(readers(&pool, post).await?.is_empty());
        let all = sent(&pool).await?;
        assert_eq!(inboxes(&all), [DAN, ACTOR]);
        assert!(all.iter().all(|(_, doc)| doc["type"] == "Delete"));
        assert!(!all[0].1.to_string().contains("instead"));
    }

    // One name without an account holds back the whole post.
    for text in [
        "nobody",
        "@alice",
        "@bob@peer.test and @missing",
        "@bob@peer.test and @missing@peer.test",
        "@bob@peer.test and @bob@peer",
        "@bob@peer.test and @bob.smith",
        "@bob@peer.test and @bob@peer.test/",
        "@bob@peer.test meets us @7pm",
    ] {
        assert_eq!(
            publish(&pool, text, "direct", &[], None).await,
            Err("FD003".into()),
            "{text}"
        );
    }
    let crowd: Vec<_> = (0..17).map(|n| format!("@f{n}")).collect();
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids SELECT 70000+n,'https://local.test/users/f'||n FROM generate_series(0,16) n;
         INSERT INTO fedis.accounts(id,kind,username) SELECT 70000+n,'local','f'||n FROM generate_series(0,16) n;",
    )
    .execute(&mut admin)
    .await?;
    assert_eq!(
        publish(&pool, &crowd.join(" "), "direct", &[], None).await,
        Err("FD003".into())
    );
    assert!(
        publish(&pool, &crowd[1..].join(" "), "direct", &[], None)
            .await
            .is_ok()
    );
    // IDs win over names. Mail and page addresses are not names.
    let text = "@carol@peer.test @missing mail@peer.test https://peer.test/@carol";
    let post = publish(&pool, text, "direct", &[bob], None).await.unwrap();
    assert_eq!(readers(&pool, post).await?, [ACTOR]);
    let text = "@bob@peer.test mail@peer.test https://peer.test/@carol";
    let post = publish(&pool, text, "direct", &[], None).await.unwrap();
    assert_eq!(readers(&pool, post).await?, [ACTOR]);
    let count = async |admin: &mut PgConnection| {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM fedis.posts WHERE deleted_at IS NULL")
            .fetch_one(admin)
            .await
    };
    assert_eq!(count(&mut admin).await?, 3);
    sent(&pool).await?;

    // Blocks in both directions, a suspended person and a suspended server
    // refuse a new post and stop the delivery of an accepted one.
    for (n, (mark, undo)) in [
        (
            "INSERT INTO fedis.local_blocks(blocker,blocked) SELECT id,$1 FROM fedis.accounts WHERE username='alice'",
            "DELETE FROM fedis.local_blocks WHERE blocked=$1",
        ),
        (
            "INSERT INTO fedis.local_blocks(blocker,blocked) SELECT $1,id FROM fedis.accounts WHERE username='alice'",
            "DELETE FROM fedis.local_blocks WHERE blocker=$1",
        ),
        (
            "UPDATE fedis.accounts SET suspended=true WHERE id=$1",
            "UPDATE fedis.accounts SET suspended=false WHERE id=$1",
        ),
        (
            "INSERT INTO fedis.domain_rules(domain,severity,created_by,reject_media,reject_reports,
              obfuscate,private_comment,public_comment)
             SELECT 'peer.test','suspend',user_id,false,false,false,'','' FROM fedis.account_memberships WHERE $1>0",
            "DELETE FROM fedis.domain_rules WHERE $1>0",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!("@bob@peer.test @dan@gone.test case {n}");
        let post = publish(&pool, &text, "direct", &[], None).await.unwrap();
        sqlx::query(mark).bind(bob).execute(&mut admin).await?;
        for (text, ids) in [("@bob@peer.test", &[][..]), ("by ID", &[dan, bob])] {
            for audience in ["direct", "followers"] {
                if ids.is_empty() && audience == "followers" {
                    continue;
                }
                assert_eq!(
                    publish(&pool, text, audience, ids, None).await,
                    Err("22023".into()),
                    "{mark}"
                );
            }
        }
        // The key still leads to the post, but Bob no longer gets it.
        assert_eq!(publish(&pool, &text, "direct", &[], None).await, Ok(post));
        assert_eq!(readers(&pool, post).await?, [DAN], "{mark}");
        assert_eq!(inboxes(&sent(&pool).await?), [DAN], "{mark}");
        assert_eq!(names(&pool, post).await?, ["dan@gone.test"], "{mark}");
        edit(&pool, post, "without Bob").await?;
        let all = sent(&pool).await?;
        assert_eq!(inboxes(&all), [DAN], "{mark}");
        // Dan's server may drop an edit whose addresses differ.
        assert_eq!(all[0].1["to"], json!([ACTOR, DAN]), "{mark}");
        sqlx::query(undo).bind(bob).execute(&mut admin).await?;
    }

    // Somebody else takes over Carol's handle. She stays a recipient.
    let post = publish(&pool, "@carol@peer.test", "direct", &[], None)
        .await
        .unwrap();
    sqlx::query("UPDATE fedis.remote_actors SET handle=NULL WHERE account_id=$1")
        .bind(carol)
        .execute(&mut admin)
        .await?;
    edit(&pool, post, "hello again").await?;
    let all = sent(&pool).await?;
    assert_eq!(inboxes(&all), [CAROL]);
    assert_eq!(all[0].1["to"], json!([CAROL]));
    assert_eq!(names(&pool, post).await?, ["carol@peer.test"]);
    assert_eq!(
        all[0].1["object"]["tag"],
        tags(&[(CAROL, "@carol@peer.test")])
    );
    for ids in [&[carol][..], &[]] {
        assert!(
            publish(&pool, "@carol@peer.test new", "direct", ids, None)
                .await
                .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn private_posts_to_remote_people() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    let [alice, alex, bob, carol, dan] = people(&mut admin, &pool).await?;
    let follow = "INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,true)";
    sqlx::query(follow)
        .bind(carol)
        .bind(alice)
        .execute(&mut admin)
        .await?;
    let followers = json!([format!("{ALICE}/followers")]);

    // Bob and Dan are silent recipients until the text names them. Only their own
    // server hears of them. Carol follows, and her name changes nothing.
    let text = "@carol@peer.test @alex";
    let post = publish(&pool, text, "followers", &[bob, alex, dan], None)
        .await
        .unwrap();
    assert_eq!(readers(&pool, post).await?, [ACTOR, CAROL, DAN]);
    let mut versions = vec![];
    for (text, visible, tagged) in [
        ("", vec!["alex"], vec![]),
        (
            "@bob@peer.test",
            vec!["bob@peer.test"],
            vec![(ACTOR, "@bob@peer.test")],
        ),
        ("nobody", vec![], vec![]),
    ] {
        if !text.is_empty() {
            edit(&pool, post, text).await?;
        }
        assert_eq!(names(&pool, post).await?, visible);
        let all = sent(&pool).await?;
        assert_eq!(inboxes(&all), [DAN, "https://peer.test", ACTOR]);
        assert_eq!(all[1].1, all[2].1);
        for (signer, doc, copies) in [
            (DAN, &all[0].1, json!([DAN])),
            (ACTOR, &all[1].1, json!([ACTOR])),
            (CAROL, &all[1].1, json!([ACTOR])),
        ] {
            let note = &doc["object"];
            for layer in [doc, note] {
                assert_eq!(layer["to"], followers);
                assert_eq!(layer["cc"], copies);
            }
            if tagged.is_empty() {
                assert!(note.get("tag").is_none());
            } else {
                assert_eq!(note["tag"], tags(&tagged));
            }
            // A signed read confirms exactly what was sent.
            let read: String = sqlx::query_scalar("SELECT fedis.read_note($1,$2)")
                .bind(note["id"].as_str().unwrap())
                .bind(signer)
                .fetch_one(&pool)
                .await?;
            assert_eq!(serde_json::from_str::<Value>(&read).unwrap(), *note);
        }
        versions.push(all[0].1["type"].clone());
    }
    assert_eq!(versions, ["Create", "Update", "Update"]);

    // Without the follow Carol loses the post, and Bob keeps it.
    let named = publish(&pool, "@carol@peer.test again", "followers", &[], None)
        .await
        .unwrap();
    assert_eq!(readers(&pool, named).await?, [CAROL]);
    assert_eq!(names(&pool, named).await?, Vec::<String>::new());
    sqlx::query("DELETE FROM fedis.local_follows")
        .execute(&mut admin)
        .await?;
    assert!(readers(&pool, named).await?.is_empty());
    assert!(sent(&pool).await?.is_empty());
    assert_eq!(readers(&pool, post).await?, [ACTOR, DAN]);
    // A name in a public post still grants nothing beyond that post.
    let open = publish(&pool, "@dan@gone.test", "public", &[], None)
        .await
        .unwrap();
    assert_eq!(readers(&pool, open).await?.len(), 4);
    assert_eq!(inboxes(&sent(&pool).await?), [DAN]);
    for audience in ["public", "unlisted"] {
        assert_eq!(
            publish(&pool, "open", audience, &[dan], None).await,
            Err("22023".into())
        );
    }
    // An account without a verified handle is not known well enough.
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES(65600,'https://peer.test/users/x');
         INSERT INTO fedis.accounts(id,kind,username) VALUES(65600,'remote','x');",
    )
    .execute(&mut admin)
    .await?;
    for stranger in [65600, 999] {
        assert_eq!(
            publish(&pool, "who", "followers", &[stranger], None).await,
            Err("22023".into())
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn private_threads_across_servers() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    let [_, _, bob, carol, dan] = people(&mut admin, &pool).await?;
    let receive = async |admin: &mut PgConnection, n: i64, to: Value, parent: Option<String>| {
        let id = format!("{ACTOR}/statuses/{n}");
        let doc = json!({"id":format!("{id}/activity"),"type":"Create","actor":ACTOR,"to":to,
            "object":{"type":"Note","attributedTo":ACTOR,"id":id,"to":to,"content":"<p>Hello</p>",
                "sensitive":false,"inReplyTo":parent}});
        let work: i64 = sqlx::query_scalar(
            "INSERT INTO fedis.inbox(sender,key_id,target,body)
             VALUES($1,'key','https://local.test/users/alice/inbox',$2) RETURNING id",
        )
        .bind(ACTOR)
        .bind(doc.to_string().into_bytes())
        .fetch_one(admin)
        .await?;
        sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.import_note($1)")
            .bind(work)
            .fetch_one(&pool)
            .await
            .map(|id| id.unwrap())
    };
    let parent = async |text: &str, audience, ids: &[i64], to| {
        publish(&pool, text, audience, ids, Some(to)).await.unwrap();
        let all = sent(&pool).await?;
        let of = &all.first().unwrap().1["object"]["inReplyTo"];
        assert!(all.iter().all(|(_, doc)| doc["object"]["inReplyTo"] == *of));
        Ok::<_, sqlx::Error>(of.as_str().map(str::to_owned))
    };

    // Alice writes to Bob and Carol. Whoever has a post may learn that it was
    // answered, nobody else.
    let root = publish(&pool, "root", "direct", &[bob, carol], None)
        .await
        .unwrap();
    let uri = format!("{ALICE}/statuses/{root}");
    sent(&pool).await?;
    assert_eq!(
        parent("1", "direct", &[bob], root).await?,
        Some(uri.clone())
    );
    assert_eq!(
        parent("2", "direct", &[bob, carol], root).await?,
        Some(uri.clone())
    );
    assert_eq!(parent("3", "direct", &[bob, dan], root).await?, None);
    assert_eq!(parent("4", "followers", &[bob], root).await?, None);

    // Bob answers both. Only his Note says that Carol has it as well.
    let answer = receive(&mut admin, 1, json!([ALICE, CAROL]), Some(uri)).await?;
    let single = receive(&mut admin, 2, json!([ALICE]), None).await?;
    let link = |n| Some(format!("{ACTOR}/statuses/{n}"));
    assert_eq!(parent("5", "direct", &[bob, carol], answer).await?, link(1));
    assert_eq!(parent("6", "direct", &[bob, dan], answer).await?, None);
    assert_eq!(parent("7", "direct", &[bob], single).await?, link(2));
    assert_eq!(parent("8", "direct", &[bob, carol], single).await?, None);
    let kept = async |admin: &mut PgConnection| {
        sqlx::query_as::<_, (String, Option<Vec<String>>)>(
            "SELECT uri,addressees FROM fedis.incoming_notes ORDER BY uri",
        )
        .fetch_all(admin)
        .await
    };
    assert_eq!(
        kept(&mut admin).await?,
        [
            (link(1).unwrap(), Some(vec![ALICE.into(), CAROL.into()])),
            (link(2).unwrap(), Some(vec![ALICE.into()])),
        ]
    );

    // Deleting the Note forgets whom it named. The addresses of public Notes
    // are never kept.
    let gone = json!({"id":format!("{ACTOR}/statuses/1#delete"),"type":"Delete","actor":ACTOR,
        "object":format!("{ACTOR}/statuses/1")});
    let work: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.inbox(sender,key_id,target,body)
         VALUES($1,'key','https://local.test/users/alice/inbox',$2) RETURNING id",
    )
    .bind(ACTOR)
    .bind(gone.to_string().into_bytes())
    .fetch_one(&mut admin)
    .await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.delete_note($1)")
            .bind(work)
            .fetch_one(&pool)
            .await?
    );
    let public = "https://www.w3.org/ns/activitystreams#Public";
    receive(&mut admin, 3, json!([public, ALICE]), None).await?;
    let kept = kept(&mut admin).await?;
    assert_eq!(kept.iter().filter(|(_, list)| list.is_some()).count(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn private_mention_of_a_new_person() -> Result<(), sqlx::Error> {
    let _guard = TEST_SIGNER.lock().await;
    let (_cluster, mut admin, pool) = local_database().await;
    let [_, _, bob, _, _] = people(&mut admin, &pool).await?;
    // Changing a permission revokes the token.
    const RENEW: &str = "DELETE FROM fedis.user_tokens;
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
            grant_generation,callback,scopes)
        SELECT sha256(repeat('b',64)::bytea),repeat('c',32)::bytea,m.id,a.id,a.grant_generation,
            a.callbacks[1],a.scopes FROM fedis.account_memberships m JOIN fedis.oauth_applications a ON a.client_id='app'";
    sqlx::raw_sql(RENEW).execute(&mut admin).await?;
    let mut fixture = Fixture::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let route = fixture.transport.route.take().unwrap();
    let counter = calls.clone();
    fixture.transport.route = Some(Arc::new(move |address| {
        counter.fetch_add(1, Ordering::SeqCst);
        route(address)
    }));
    let pem = String::from_utf8(
        openssl::rsa::Rsa::generate(2048)
            .unwrap()
            .public_key_to_pem()
            .unwrap(),
    )
    .unwrap();
    let new = "https://peer.test/users/new";
    let documents = [
        (
            "/.well-known/webfinger?resource=acct%3Anew%40peer.test".to_owned(),
            (
                "application/jrd+json",
                json!({"subject":"acct:new@peer.test","links":[{"rel":"self","type":"application/activity+json","href":new}]}),
            ),
        ),
        (
            "/users/new".to_owned(),
            (
                "application/activity+json",
                json!({"@context":"https://www.w3.org/ns/activitystreams","id":new,"type":"Person",
                    "preferredUsername":"new","inbox":format!("{new}/inbox"),
                    "publicKey":{"id":format!("{new}#key"),"owner":new,"publicKeyPem":pem}}),
            ),
        ),
    ];
    let (_, service) = crate::incoming::build(
        pool.clone(),
        "local.test".into(),
        [42; 32].into(),
        true,
        fixture.transport.clone(),
    );
    let instance = preview_instance(pool.clone(), "local.test".into());
    let send = async |text: &str, retry: &str, federated: bool| {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("authorization", format!("Bearer {}", "b".repeat(64))),
            ("content-type", "application/json".into()),
            ("idempotency-key", retry.into()),
        ] {
            headers.insert(name, value.parse().unwrap());
        }
        let result: Result<Response, Response> = crate::statuses::create(
            Extension(crate::statuses::ComposerLimits::new(false)),
            Extension(federated.then(|| service.clone()).flatten()),
            State(instance.clone()),
            headers,
            json!({"status":text,"visibility":"direct"})
                .to_string()
                .into(),
        )
        .await;
        let response = result.into_response();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice::<Value>(&body).unwrap())
    };
    const REFUSED: StatusCode = StatusCode::UNPROCESSABLE_ENTITY;

    // Without an answer nothing is published and nobody hears about it.
    let text = "@bob@peer.test meet @new@peer.test";
    for (text, federated, asked) in [
        (text, false, false),
        (text, true, true),
        // Nobody is asked if the text can never work.
        ("@new@peer.test and @missing", true, false),
        ("@new@peer.test and @bob.smith", true, false),
        ("@new@peer", true, false),
        ("nobody", true, false),
    ] {
        calls.store(0, Ordering::SeqCst);
        let (status, body) = send(text, "first", federated).await;
        assert_eq!(status, REFUSED);
        assert_eq!(
            body["error"],
            "A private mention must name people this server can find. Nothing was sent."
        );
        assert_eq!(calls.load(Ordering::SeqCst) > 0, asked, "{text}");
    }
    let posts: i64 = sqlx::query_scalar("SELECT count(*) FROM fedis.posts")
        .fetch_one(&mut admin)
        .await?;
    assert_eq!(posts, 0);

    fixture.log.documents.lock().unwrap().extend(documents);
    // Permissions come before any request to another server.
    sqlx::query(
        "INSERT INTO fedis.membership_permissions SELECT id,'send_direct',false FROM fedis.account_memberships",
    )
    .execute(&mut admin)
    .await?;
    sqlx::raw_sql(RENEW).execute(&mut admin).await?;
    calls.store(0, Ordering::SeqCst);
    assert_eq!(send(text, "first", true).await.0, StatusCode::FORBIDDEN);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    sqlx::query("DELETE FROM fedis.membership_permissions")
        .execute(&mut admin)
        .await?;
    sqlx::raw_sql(RENEW).execute(&mut admin).await?;

    let (status, post) = send(text, "first", true).await;
    assert_eq!(status, StatusCode::OK, "{post}");
    let found: Vec<_> = post["mentions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["acct"].as_str().unwrap())
        .collect();
    assert_eq!(found, ["bob@peer.test", "new@peer.test"]);
    // From now on both are known. The retry asks nobody.
    calls.store(0, Ordering::SeqCst);
    assert_eq!(send(text, "first", true).await, (StatusCode::OK, post));
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    // A server that is down holds up neither the answer nor other recipients.
    let (status, late) = send("@dan@gone.test @bob@peer.test", "second", true).await;
    assert_eq!(status, StatusCode::OK, "{late}");
    drain(&pool, "expand").await?;
    fixture.log.requests.lock().unwrap().clear();
    while deliver_one(&pool, "local.test", &fixture.transport, &[42; 32])
        .await?
        .is_some()
    {}
    let mut paths: Vec<_> = fixture
        .log
        .requests
        .lock()
        .unwrap()
        .iter()
        .map(|request| request.uri().path().to_owned())
        .collect();
    paths.sort();
    assert_eq!(
        paths,
        ["/users/bob/inbox", "/users/bob/inbox", "/users/new/inbox"]
    );
    let waiting: Vec<(String, String)> = sqlx::query_as(
        "SELECT inbox,outcome FROM fedis.deliveries WHERE inbox NOT LIKE 'https://peer.test/%'",
    )
    .fetch_all(&mut admin)
    .await?;
    assert_eq!(waiting, [(format!("{DAN}/inbox"), "pending".into())]);
    let direct: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM fedis.post_recipients WHERE account_id=$1 AND granted AND mentioned",
    )
    .bind(bob)
    .fetch_one(&mut admin)
    .await?;
    assert_eq!(direct, 2);
    Ok(())
}

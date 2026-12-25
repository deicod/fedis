//! The people named in posts from other servers
use super::{private_mentions::*, *};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};

const PUBLIC: &str = "https://www.w3.org/ns/activitystreams#Public";
const FOLLOWERS: &str = "https://peer.test/users/bob/followers";
/// Somebody Fedis has never heard of
const ERIN: &str = "https://third.test/users/erin";
const BLOCK: &str = "INSERT INTO fedis.local_blocks(blocker,blocked) VALUES($1,$2)";

/// The usual people. Posts can also reach Alex.
async fn cast(admin: &mut PgConnection, pool: &PgPool) -> Result<[i64; 5], sqlx::Error> {
    let ids = people(admin, pool).await?;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_memberships(user_id,account_id,role)
         SELECT user_id,65536,'owner' FROM fedis.account_memberships",
    )
    .execute(admin)
    .await?;
    Ok(ids)
}

/// The Create of a Note by Bob
fn create(n: usize, to: &[&str], cc: &[&str], tag: Value) -> Value {
    let id = format!("{ACTOR}/statuses/{n}");
    json!({"id":format!("{id}/activity"),"type":"Create","actor":ACTOR,"to":to,"cc":cc,
        "object":{"type":"Note","attributedTo":ACTOR,"id":id,"to":to,"cc":cc,"sensitive":false,
            "published":"2026-01-01T00:00:00Z","content":"<p>Hello</p>","tag":tag}})
}

/// The Update of that Note on a later day
fn update(create: &Value, day: usize, to: &[&str], cc: &[&str], tag: Value) -> Value {
    let mut doc = create.clone();
    let id = doc["object"]["id"].as_str().unwrap();
    doc["id"] = format!("{id}#updates/{day}").into();
    doc["type"] = "Update".into();
    let note = &mut doc["object"];
    note["updated"] = format!("2026-01-{day:02}T00:00:00Z").into();
    note["content"] = format!("<p>Day {day}</p>").into();
    note["tag"] = tag;
    for (field, value) in [("to", to), ("cc", cc)] {
        doc[field] = json!(value);
        doc["object"][field] = json!(value);
    }
    doc
}

async fn store(admin: &mut PgConnection, doc: &Value) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO fedis.inbox(sender,key_id,target,body)
         VALUES($1,'key','https://local.test/inbox',$2) RETURNING id",
    )
    .bind(doc["actor"].as_str().unwrap())
    .bind(doc.to_string().into_bytes())
    .fetch_one(admin)
    .await
}

async fn import(admin: &mut PgConnection, pool: &PgPool, doc: &Value) -> Result<i64, sqlx::Error> {
    let work = store(admin, doc).await?;
    sqlx::query_scalar::<_, Option<i64>>("SELECT fedis.import_note($1)")
        .bind(work)
        .fetch_one(pool)
        .await
        .map(|post| post.expect("the Note is valid"))
}

/// Whether the Update counted
async fn apply(admin: &mut PgConnection, pool: &PgPool, doc: &Value) -> Result<bool, sqlx::Error> {
    let work = store(admin, doc).await?;
    let action: Option<String> =
        sqlx::query_scalar("SELECT action FROM fedis.update_note($1,NULL,NULL)")
            .bind(work)
            .fetch_optional(pool)
            .await?;
    Ok(action.as_deref() == Some("applied"))
}

/// What Alice gets
async fn read(pool: &PgPool, post: i64) -> Result<Option<Value>, sqlx::Error> {
    let status: Option<String> =
        sqlx::query_scalar("SELECT payload FROM fedis.status_lookup($1,repeat('b',32)::bytea)")
            .bind(post)
            .fetch_optional(pool)
            .await?
            .flatten();
    Ok(status.map(|status| serde_json::from_str(&status).unwrap()))
}

/// Access, alerts and search terms of all posts
async fn effects(admin: &mut PgConnection) -> Result<Vec<(i64, i64, bool, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT post_id,account_id,mentioned,granted FROM fedis.post_recipients ORDER BY 1,2",
    )
    .fetch_all(admin)
    .await
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn people_named_elsewhere() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    let [alice, alex, bob, _, dan] = cast(&mut admin, &pool).await?;
    let everybody = tags(&[
        (ERIN, "@erin@third.test"),
        (DAN, "@dan@gone.test"),
        (ALICE, "@alice@local.test"),
        (ALEX, "@alex@local.test"),
    ]);
    let known = ["alex", "alice", "dan@gone.test"];
    let named = [ERIN, DAN, ALICE, ALEX];
    let mut posts = vec![];
    for (n, (to, cc)) in [
        (&[PUBLIC][..], &[&[FOLLOWERS], &named[..]].concat()[..]),
        (&[FOLLOWERS], &[&[PUBLIC], &named[..]].concat()),
        (&[FOLLOWERS], &named),
        (&named, &[]),
    ]
    .into_iter()
    .enumerate()
    {
        let doc = create(n, to, cc, everybody.clone());
        let post = import(&mut admin, &pool, &doc).await?;
        assert_eq!(names(&pool, post).await?, known);
        posts.push((post, doc));
    }
    let status = read(&pool, posts[3].0).await?.unwrap();
    assert_eq!(
        status["mentions"],
        json!([
            {"id":alex.to_string(),"username":"alex","acct":"alex","url":"https://local.test/@alex"},
            {"id":alice.to_string(),"username":"alice","acct":"alice","url":"https://local.test/@alice"},
            {"id":dan.to_string(),"username":"dan","acct":"dan@gone.test","url":DAN},
        ])
    );

    // Erin appears once somebody here has met her. Her handle must be confirmed.
    let erin: i64 = sqlx::query_scalar(
        "SELECT fedis.cache_actor($1,'erin','third.test','key3','pem',$1 || '/inbox',NULL)",
    )
    .bind(ERIN)
    .fetch_one(&pool)
    .await?;
    let handle = "UPDATE fedis.remote_actors SET handle=$2 WHERE account_id=$1";
    for (text, found) in [(None, 3), (Some("erin@third.test"), 4)] {
        sqlx::query(handle)
            .bind(erin)
            .bind(text)
            .execute(&mut admin)
            .await?;
        assert_eq!(names(&pool, posts[0].0).await?.len(), found);
    }

    // Blocks with the author or the reader and suspension hide a name.
    let post = posts[0].0;
    for (one, other, left) in [
        (bob, alex, 3),
        (alex, bob, 3),
        (alice, alex, 3),
        (alex, alice, 3),
        (alice, dan, 3),
        (dan, alex, 4),
    ] {
        sqlx::query(BLOCK)
            .bind(one)
            .bind(other)
            .execute(&mut admin)
            .await?;
        assert_eq!(
            names(&pool, post).await?.len(),
            left,
            "{one} blocks {other}"
        );
        sqlx::query("DELETE FROM fedis.local_blocks")
            .execute(&mut admin)
            .await?;
    }
    for (rule, left) in [
        (
            "UPDATE fedis.accounts SET suspended=NOT suspended WHERE username='alex'",
            ["alice", "dan@gone.test", "erin@third.test"],
        ),
        (
            "UPDATE fedis.accounts SET suspended=NOT suspended WHERE username='dan'",
            ["alex", "alice", "erin@third.test"],
        ),
    ] {
        sqlx::query(rule).execute(&mut admin).await?;
        assert_eq!(names(&pool, post).await?, left);
        sqlx::query(rule).execute(&mut admin).await?;
    }
    sqlx::query(
        "INSERT INTO fedis.domain_rules(domain,severity,created_by,reject_media,reject_reports,
          obfuscate,private_comment,public_comment)
         SELECT 'gone.test','suspend',id,false,false,false,'','' FROM fedis.users",
    )
    .execute(&mut admin)
    .await?;
    assert_eq!(
        names(&pool, post).await?,
        ["alex", "alice", "erin@third.test"]
    );
    sqlx::query("DELETE FROM fedis.domain_rules")
        .execute(&mut admin)
        .await?;

    // Deleting a Note forgets its names.
    let id = &posts[3].1["object"]["id"];
    let gone = json!({"id":format!("{}#delete",id.as_str().unwrap()),"type":"Delete","actor":ACTOR,"object":id});
    let work = store(&mut admin, &gone).await?;
    assert!(
        sqlx::query_scalar::<_, bool>("SELECT fedis.delete_note($1)")
            .bind(work)
            .fetch_one(&pool)
            .await?
    );
    assert_eq!(read(&pool, posts[3].0).await?, None);
    let kept: Vec<bool> =
        sqlx::query_scalar("SELECT named IS NOT NULL FROM fedis.incoming_notes ORDER BY uri")
            .fetch_all(&mut admin)
            .await?;
    assert_eq!(kept, [true, true, true, false]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn forged_names_in_remote_posts() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    let [alice, alex, _, _, _] = cast(&mut admin, &pool).await?;
    let long = format!("https://peer.test/{}", "x".repeat(2048));

    // A tag tells nobody and opens nothing, whatever it claims.
    let doc = create(1, &[ALEX], &[], tags(&[(ALICE, "@alice@local.test")]));
    let secret = import(&mut admin, &pool, &doc).await?;
    assert_eq!(read(&pool, secret).await?, None);
    let doc = create(2, &[PUBLIC], &[], tags(&[(ALICE, "@alice@local.test")]));
    let open = import(&mut admin, &pool, &doc).await?;
    assert_eq!(names(&pool, open).await?, ["alice"]);
    assert_eq!(effects(&mut admin).await?, [(secret, alex, true, true)]);
    assert_ne!(alice, alex);
    let alerts: Vec<(String, i64)> = sqlx::query_as(
        "SELECT kind,x.account_id FROM fedis.jobs j JOIN fedis.post_recipients x ON x.mention_event=j.work_id
         WHERE kind='mention'",
    )
    .fetch_all(&mut admin)
    .await?;
    assert_eq!(alerts, [("mention".into(), alex)]);

    // The link decides who is meant, never the name beside it.
    let mention = |href: Value| json!({"type":"Mention","href":href,"name":"@alice@local.test"});
    for (n, (tag, expected)) in [
        (mention(ALEX.into()), &["alex"][..]),
        (
            json!([mention(ALEX.into()), mention(ALEX.into())]),
            &["alex"],
        ),
        (
            json!({"type":["Link","Mention"],"href":CAROL}),
            &["carol@peer.test"],
        ),
        (json!({"type":"Hashtag","href":ALEX,"name":"@alex"}), &[]),
        (json!({"type":{"Mention":1},"href":ALEX}), &[]),
        (json!({"type":"Mention","name":"@alex@local.test"}), &[]),
        (
            json!([
                null,
                7,
                "Mention",
                ["Mention"],
                mention(Value::Null),
                mention(7.into()),
                mention(json!([ALEX])),
                mention(json!({"id":ALEX})),
                mention("".into()),
                mention("https://local.test/users/nobody".into()),
                mention("https://LOCAL.test/users/alex".into()),
                mention("https://local.test/users/alex?x".into()),
                mention("http://local.test/users/alex".into()),
                mention("javascript:alert(1)".into()),
                mention(format!(" {ALEX}").into()),
                mention(format!("{ALEX}\n").into()),
                mention(long.into()),
                mention(CAROL.into())
            ]),
            &["carol@peer.test"],
        ),
        (json!("Mention"), &[]),
        (Value::Null, &[]),
    ]
    .into_iter()
    .enumerate()
    {
        let post = import(
            &mut admin,
            &pool,
            &create(10 + n, &[PUBLIC], &[], tag.clone()),
        )
        .await?;
        assert_eq!(names(&pool, post).await?, expected, "{tag}");
    }

    let longest: i32 = sqlx::query_scalar(
        "SELECT max(octet_length(one)) FROM fedis.incoming_notes,unnest(named) one",
    )
    .fetch_one(&mut admin)
    .await?;
    assert!(longest < 2048);

    // The first sixteen different people count.
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids SELECT 70000+n,'https://local.test/users/f'||n FROM generate_series(0,19) n;
         INSERT INTO fedis.accounts(id,kind,username) SELECT 70000+n,'local','f'||n FROM generate_series(0,19) n;",
    )
    .execute(&mut admin)
    .await?;
    let crowd: Value = (0..40)
        .map(|n| mention(format!("https://local.test/users/f{}", 19 - n / 2).into()))
        .collect();
    let post = import(&mut admin, &pool, &create(30, &[PUBLIC], &[], crowd)).await?;
    let first: Vec<_> = (4..20).map(|n| format!("f{n}")).collect();
    assert_eq!(names(&pool, post).await?, first);

    // Nobody else speaks for Bob's Note.
    let mut stranger = update(
        &create(2, &[PUBLIC], &[], json!([])),
        9,
        &[PUBLIC],
        &[],
        json!([]),
    );
    for (field, value) in [("actor", CAROL), ("attributedTo", CAROL)] {
        if field == "actor" {
            stranger["actor"] = value.into();
        } else {
            stranger["object"][field] = value.into();
        }
        assert!(!apply(&mut admin, &pool, &stranger).await?);
    }
    assert_eq!(names(&pool, open).await?, ["alice"]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires Docker with postgres:19"]
async fn edits_name_other_people() -> Result<(), sqlx::Error> {
    let (_cluster, mut admin, pool) = local_database().await;
    let [alice, _, bob, carol, dan] = cast(&mut admin, &pool).await?;
    let follow = "INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,$2,true)";
    sqlx::query(follow)
        .bind(alice)
        .bind(bob)
        .execute(&mut admin)
        .await?;
    let tag = |people: &[&str]| tags(&people.iter().map(|one| (*one, "@x")).collect::<Vec<_>>());
    let content =
        async |post| Ok::<_, sqlx::Error>(read(&pool, post).await?.unwrap()["content"].take());

    // The first list holds the audience, the second one whom the post names.
    for (n, (to, cc, own)) in [
        (vec![PUBLIC], vec![FOLLOWERS], "cc"),
        (vec![FOLLOWERS], vec![PUBLIC], "cc"),
        (vec![FOLLOWERS], vec![], "cc"),
        (vec![], vec![], "to"),
    ]
    .into_iter()
    .enumerate()
    {
        let address = |people: &[&'static str]| {
            let (mut to, mut cc) = (to.clone(), cc.clone());
            if own == "to" { &mut to } else { &mut cc }.extend(people);
            (to, cc)
        };
        let open = n < 2;
        let (first_to, first_cc) = address(&[ALICE, DAN]);
        let first = create(n, &first_to, &first_cc, tag(&[ALICE, DAN]));
        let post = import(&mut admin, &pool, &first).await?;
        assert_eq!(names(&pool, post).await?, ["alice", "dan@gone.test"]);
        let before = effects(&mut admin).await?;

        // Another person takes Dan's place. A new local name grants nothing.
        let (to, cc) = address(&[ALICE, CAROL, ALEX]);
        let second = update(&first, 2, &to, &cc, tag(&[ALICE, CAROL, ALEX]));
        assert!(apply(&mut admin, &pool, &second).await?);
        assert_eq!(content(post).await?, "<p>Day 2</p>");
        assert_eq!(
            names(&pool, post).await?,
            ["alex", "alice", "carol@peer.test"]
        );
        assert_eq!(effects(&mut admin).await?, before);

        // An answer tells the people of the current version what it answers.
        for (other, told) in [(carol, true), (dan, open)] {
            let text = format!("yes {post} {other}");
            publish(&pool, &text, "direct", &[bob, other], Some(post))
                .await
                .unwrap();
            let answer = sent(&pool).await?.remove(0).1;
            let parent = told.then(|| first["object"]["id"].clone());
            assert_eq!(answer["object"].get("inReplyTo"), parent.as_ref());
        }
        let before = effects(&mut admin).await?;

        // Everybody can read an open post, so its addresses are not kept.
        let unkept: bool =
            sqlx::query_scalar("SELECT addressees IS NULL FROM fedis.incoming_notes WHERE uri=$1")
                .bind(first["object"]["id"].as_str().unwrap())
                .fetch_one(&mut admin)
                .await?;
        assert_eq!(unkept, open);

        // The same text with other names is no new version.
        let mut quiet = update(&first, 3, &to, &cc, tag(&[ALICE]));
        quiet["object"]["content"] = "<p>Day 2</p>".into();
        assert!(!apply(&mut admin, &pool, &quiet).await?);
        assert_eq!(names(&pool, post).await?, ["alice"]);
        let version: i64 = sqlx::query_scalar("SELECT version FROM fedis.posts WHERE id=$1")
            .bind(post)
            .fetch_one(&mut admin)
            .await?;
        assert_eq!(version, 2);

        // Everybody reads an open post. A protected one must still address Alice
        // before she sees its new text.
        let (to, cc) = address(&[CAROL]);
        let without = update(&first, 4, &to, &cc, tag(&[CAROL]));
        assert_eq!(apply(&mut admin, &pool, &without).await?, open);
        let (text, left) = if open {
            ("<p>Day 4</p>", "carol@peer.test")
        } else {
            ("<p>Day 2</p>", "alice")
        };
        assert_eq!(content(post).await?, text);
        assert_eq!(names(&pool, post).await?, [left]);
        assert_eq!(effects(&mut admin).await?, before);

        // No edit changes the audience, and both layers have to agree.
        let audiences = [
            (vec![PUBLIC], vec![FOLLOWERS, ALICE]),
            (vec![FOLLOWERS], vec![PUBLIC, ALICE]),
            (vec![FOLLOWERS], vec![ALICE]),
            (vec![ALICE], vec![]),
        ];
        for (other, (to, cc)) in audiences.iter().enumerate() {
            let doc = update(&first, 10 + other, to, cc, tag(&[DAN]));
            assert_eq!(apply(&mut admin, &pool, &doc).await?, other == n);
        }
        let (to, cc) = address(&[ALICE]);
        let mut torn = update(&first, 20, &to, &cc, tag(&[DAN]));
        torn["cc"] = json!([DAN]);
        assert!(!apply(&mut admin, &pool, &torn).await?);
        assert_eq!(content(post).await?, format!("<p>Day {}</p>", 10 + n));
        assert_eq!(names(&pool, post).await?, ["dan@gone.test"]);
        assert_eq!(effects(&mut admin).await?, before);
    }

    // The Create can arrive once more after an edit that kept the text.
    let first = create(8, &[ALICE], &[], tag(&[ALICE]));
    let post = import(&mut admin, &pool, &first).await?;
    let mut quiet = update(&first, 2, &[ALICE, CAROL], &[], tag(&[ALICE, CAROL]));
    quiet["object"]["content"] = first["object"]["content"].clone();
    apply(&mut admin, &pool, &quiet).await?;
    assert_eq!(import(&mut admin, &pool, &first).await?, post);
    assert_eq!(names(&pool, post).await?, ["alice", "carol@peer.test"]);
    publish(&pool, "to both", "direct", &[bob, carol], Some(post))
        .await
        .unwrap();
    let answer = sent(&pool).await?.remove(0).1;
    assert_eq!(answer["object"]["inReplyTo"], first["object"]["id"]);

    // A post from before this version names nobody until its next edit.
    let old = create(9, &[PUBLIC], &[], tag(&[DAN]));
    let post = import(&mut admin, &pool, &old).await?;
    sqlx::query("UPDATE fedis.incoming_notes SET named=NULL")
        .execute(&mut admin)
        .await?;
    assert!(names(&pool, post).await?.is_empty());
    let edit = update(&old, 2, &[PUBLIC], &[], tag(&[DAN]));
    assert!(apply(&mut admin, &pool, &edit).await?);
    assert_eq!(names(&pool, post).await?, ["dan@gone.test"]);
    Ok(())
}

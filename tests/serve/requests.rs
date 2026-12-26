//! Requests of people whose alerts wait, and the policy that decides who waits
use super::{
    inbox::{people, post, seed},
    mutes::{publish, settle, world},
    relationships::{act, link, scopes, sql},
    status_http::mutate,
    *,
};
use serde_json::{Value, json};

/// Decisions wait after `HOLD` until `RELEASE`.
const HOLD: &str =
    "CREATE OR REPLACE FUNCTION public.later() RETURNS trigger LANGUAGE plpgsql AS $$
     BEGIN NEW.run_at := now()+interval '1 day'; RETURN NEW; END $$;
     CREATE TRIGGER later BEFORE INSERT ON fedis.jobs FOR EACH ROW
     WHEN (NEW.kind='notification_decision') EXECUTE FUNCTION public.later()";
const RELEASE: &str = "DROP TRIGGER later ON fedis.jobs; UPDATE fedis.jobs SET run_at=now()";
const REQUESTS: &str = "/api/v1/notifications/requests";
const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";

fn policy(version: u8) -> String {
    format!("/api/v{version}/notifications/policy")
}

fn change(method: &str, version: u8, media: &str, body: &str, key: u8, status: u16) -> Value {
    let headers = format!("Authorization: Bearer {key:064x}\r\n");
    let answer = request_with_body(method, &policy(version), media, body, &headers);
    assert_eq!(&answer[9..12], status.to_string(), "{answer}");
    serde_json::from_str(answer.split_once("\r\n\r\n").unwrap().1).unwrap()
}

/// Set one rule for everybody who acts for this profile.
fn rule(name: &str, action: &str, key: u8) {
    let now = change(
        "PATCH",
        2,
        JSON,
        &json!({ name: action }).to_string(),
        key,
        200,
    );
    assert_eq!(now[name], action);
}

fn list(key: u8) -> Vec<Value> {
    let page = feed(REQUESTS, key, 200).1;
    page.as_array().unwrap().clone()
}

/// Who waits, with how many entries, the newest request first
fn waiting(key: u8) -> Vec<String> {
    let line = |request: &Value| {
        format!(
            "{} {}",
            request["account"]["username"].as_str().unwrap(),
            request["notifications_count"].as_str().unwrap()
        )
    };
    list(key).iter().map(line).collect()
}

fn first(key: u8) -> String {
    list(key)[0]["id"].as_str().unwrap().to_owned()
}

fn decide(id: &str, op: &str, key: u8) -> u16 {
    act(&format!("{REQUESTS}/{id}/{op}"), "", "", key).0
}

fn inbox(key: u8) -> Vec<String> {
    let page = feed("/api/v1/notifications", key, 200).1;
    let line = |alert: &Value| {
        format!(
            "{} {}",
            alert["account"]["username"].as_str().unwrap(),
            alert["type"].as_str().unwrap()
        )
    };
    page.as_array().unwrap().iter().map(line).collect()
}

/// Forget the alerts about the follows that every test begins with.
async fn without_follows(db: &mut sqlx::PgConnection) {
    settle(db).await;
    sql(db, "DELETE FROM fedis.notifications WHERE kind='follow'").await;
}

fn direct(key: u8, text: &str) -> String {
    let body = json!({"status": text, "visibility": "direct"}).to_string();
    let (code, post) = act("/api/v1/statuses", JSON, &body, key);
    assert_eq!(code, 200, "{post}");
    post["id"].as_str().unwrap().to_owned()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn policy_versions() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, ..) = world().await;
    let mut now = json!({
        "for_not_following":"accept", "for_not_followers":"accept", "for_new_accounts":"accept",
        "for_private_mentions":"filter", "for_limited_accounts":"filter", "for_bots":"accept",
        "summary":{"pending_requests_count":0,"pending_notifications_count":0}
    });
    let old = |now: &Value| {
        let mut flags = json!({"summary": now["summary"]});
        for rule in [
            "not_following",
            "not_followers",
            "new_accounts",
            "private_mentions",
            "bots",
        ] {
            flags[format!("filter_{rule}")] = json!(now[format!("for_{rule}")] != "accept");
        }
        flags
    };
    let mut check = |changed: Value, fields: Value| {
        for (key, value) in fields.as_object().unwrap() {
            now[key] = value.clone();
        }
        for (version, wanted) in [(2, now.clone()), (1, old(&now))] {
            assert_eq!(feed(&policy(version), 2, 200).1, wanted);
            if changed["for_bots"].is_null() == (version == 1) {
                assert_eq!(changed, wanted);
            }
        }
    };
    check(feed(&policy(2), 2, 200).1, json!({}));

    // JSON, forms and the address, with both methods. Unknown fields do not matter.
    let set = |method, version, media, body: &str| change(method, version, media, body, 2, 200);
    let body = r#"{"for_bots":"drop","for_not_following":"filter","x":1,"filter_bots":false}"#;
    check(
        set("PATCH", 2, JSON, body),
        json!({"for_bots":"drop","for_not_following":"filter"}),
    );
    check(
        set("PUT", 2, FORM, "for_limited_accounts=drop&for_bots=filter"),
        json!({"for_limited_accounts":"drop","for_bots":"filter"}),
    );
    check(set("PUT", 2, "", ""), json!({}));
    rule("for_not_followers", "drop", 2);
    // Version 1 has only yes and no, so what it names is never dropped.
    let body =
        r#"{"filter_not_followers":true,"filter_not_following":false,"for_new_accounts":"drop"}"#;
    check(
        set("PATCH", 1, JSON, body),
        json!({"for_not_followers":"filter","for_not_following":"accept"}),
    );
    check(
        set(
            "PUT",
            1,
            FORM,
            "filter_bots=0&filter_new_accounts=true&filter_private_mentions=FALSE",
        ),
        json!({"for_bots":"accept","for_new_accounts":"filter","for_private_mentions":"accept"}),
    );
    check(
        set("PATCH", 1, JSON, r#"{"filter_limited_accounts":false}"#),
        json!({}),
    );

    // Nothing of a request with a mistake counts.
    for (media, body, status) in [
        (
            JSON,
            r#"{"for_bots":"drop","for_new_accounts":"never"}"#,
            422,
        ),
        (JSON, r#"{"for_bots":true}"#, 422),
        (JSON, r#"{"for_bots":null}"#, 422),
        (FORM, "for_bots=", 422),
        (JSON, "[]", 400),
        (JSON, "{", 400),
        ("text/plain", "for_bots=drop", 415),
    ] {
        change("PATCH", 2, media, body, 2, status);
    }
    check(feed(&policy(1), 2, 200).1, json!({}));

    // Everybody who acts for a profile can read the policy, managers can change it.
    sql(
        &mut db,
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write']",
    )
    .await;
    for (scope, read, write) in [
        ("read:notifications", 200, 403),
        ("write:notifications", 403, 200),
        ("read:statuses write:statuses", 403, 403),
    ] {
        scopes(&mut db, 2, scope).await;
        for version in [1, 2] {
            feed(&policy(version), 2, read);
            change("PATCH", version, JSON, "{}", 2, write);
        }
        feed(REQUESTS, 2, read);
        feed(&format!("{REQUESTS}/merged"), 2, read);
        let write = if write == 200 { 404 } else { 403 };
        assert_eq!(
            [decide("1", "accept", 2), decide("1", "dismiss", 2)],
            [write; 2]
        );
    }
    for path in [&policy(1), &policy(2), REQUESTS] {
        feed(path, 0, 401);
        feed(path, 99, 401);
    }
    change("PATCH", 2, JSON, "{}", 99, 401);
    assert_eq!(decide("1", "accept", 99), 401);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn requests_and_decisions() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [_, bob, carol], [_, pat]) = world().await;
    without_follows(&mut db).await;
    // Bob follows nobody. Strangers can write to him, but only publicly.
    let hello = direct(3, "Hello @bob");
    publish(3, "Public @bob", "");
    settle(&mut db).await;
    assert_eq!(inbox(2), ["carol mention"]);
    let request = list(2).remove(0);
    let id = request["id"].as_str().unwrap();
    assert_eq!(
        feed(&format!("/api/v1/notifications/{id}"), 2, 200).1["filtered"],
        true
    );
    assert_eq!(
        request
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [
            "account",
            "created_at",
            "id",
            "last_status",
            "notifications_count",
            "updated_at"
        ]
    );
    assert_eq!(request["notifications_count"], "1");
    assert_eq!(request["account"]["id"], carol.to_string());
    assert_eq!(request["last_status"]["id"], hello.as_str());
    assert_eq!(request["created_at"], request["updated_at"]);
    assert_eq!(feed(&format!("{REQUESTS}/{id}"), 2, 200).1, request);
    let summary = || feed(&policy(2), 2, 200).1["summary"]["pending_notifications_count"].clone();
    assert_eq!(summary(), 1);

    // Only mentions and quotes count, but a decision covers whatever waits.
    rule("for_not_following", "filter", 2);
    let own = publish(2, "Mine", "&quote_approval_policy=public");
    settle(&mut db).await;
    mutate("POST", &format!("{own}/favourite"), 3, "", &[200]);
    mutate("POST", &format!("{own}/favourite"), 1, "", &[200]);
    settle(&mut db).await;
    let quote = publish(3, "Quote", &format!("&quoted_status_id={own}"));
    settle(&mut db).await;
    assert_eq!(waiting(2), ["carol 2"]);
    assert_eq!(first(2), id);
    let now = list(2).remove(0);
    assert_eq!(now["last_status"]["id"], quote.as_str());
    assert_eq!(now["created_at"], request["created_at"]);
    assert!(now["updated_at"].as_str() > now["created_at"].as_str());
    assert_eq!(summary(), 2);
    // Somebody else asks later and thus stands first.
    direct(1, "Me too @bob");
    settle(&mut db).await;
    assert_eq!(waiting(2), ["alice 1", "carol 2"]);
    let later = first(2);

    // A muted person waits unseen, and nobody decides about them meanwhile.
    act(&format!("/api/v1/accounts/{carol}/mute"), "", "", 2);
    assert_eq!(waiting(2), ["alice 1"]);
    assert_eq!(decide(id, "accept", 2), 404);
    feed(&format!("/api/v1/notifications/{id}"), 2, 404);
    act(&format!("/api/v1/accounts/{carol}/unmute"), "", "", 2);

    // IDs of others, of requests that are gone and of anything else
    for id in [id, &later] {
        feed(&format!("{REQUESTS}/{id}"), 1, 404);
        assert_eq!(decide(id, "accept", 1), 404);
    }
    let public = feed("/api/v1/notifications", 2, 200).1[0]["id"].clone();
    for id in ["0", "x", "99999999", "-1", public.as_str().unwrap()] {
        feed(&format!("{REQUESTS}/{id}"), 2, 404);
        assert_eq!(decide(id, "dismiss", 2), 404);
    }
    assert_eq!(waiting(2), ["alice 1", "carol 2"]);

    // Dismissing ends a request. The next entry begins another one.
    sql(&mut db, HOLD).await;
    assert_eq!(decide(&later, "dismiss", 2), 200);
    assert_eq!(decide(&later, "accept", 2), 404);
    assert_eq!(waiting(2), ["carol 2"]);
    // Nothing of that will arrive in the inbox.
    let merged = || feed(&format!("{REQUESTS}/merged"), 2, 200).1["merged"].clone();
    assert_eq!(merged(), true);
    sql(&mut db, RELEASE).await;
    settle(&mut db).await;
    assert_eq!(inbox(2), ["carol mention"]);
    direct(1, "Again @bob");
    settle(&mut db).await;
    assert_eq!(waiting(2), ["alice 1", "carol 2"]);
    assert_ne!(first(2), later);
    assert_eq!(decide(&later, "accept", 2), 404);

    // Accepting brings all of it to the inbox and lets this person through.
    assert_eq!(merged(), true);
    sql(&mut db, HOLD).await;
    assert_eq!(decide(id, "accept", 2), 200);
    assert_eq!(
        (merged(), waiting(2)),
        (json!(false), vec!["alice 1".into()])
    );
    sql(&mut db, RELEASE).await;
    settle(&mut db).await;
    assert_eq!(merged(), true);
    let all = [
        "carol quote",
        "carol favourite",
        "carol mention",
        "carol mention",
    ];
    assert_eq!(inbox(2), all);
    direct(3, "Hello again @bob");
    settle(&mut db).await;
    assert_eq!(inbox(2).len(), 5);
    assert_eq!(waiting(2), ["alice 1"]);

    // Several at once. What is gone does not matter.
    seed(
        &mut db,
        bob,
        &format!(
            "{}INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,post_id,filtered)
             VALUES(me(),{pat},'mention',990000,990000,true)",
            post(990_000, pat, "public")
        ),
    )
    .await;
    assert_eq!(waiting(2), ["pat 1", "alice 1"]);
    let ids: Vec<_> = list(2).iter().map(|r| r["id"].clone()).collect();
    let many = |op: &str, media: &str, body: &str| act(&format!("{REQUESTS}/{op}"), media, body, 2);
    assert_eq!(many("accept", "", ""), (200, json!({})));
    assert_eq!(many("accept", FORM, "id[]=1&id[]=x"), (200, json!({})));
    assert_eq!(waiting(2).len(), 2);
    let form = format!("id[]={}&id[]=1&id[]={0}", ids[0].as_str().unwrap());
    assert_eq!(many("dismiss", FORM, &form), (200, json!({})));
    assert_eq!(waiting(2), ["alice 1"]);
    let body = json!({"id": [ids[0], ids[1]]}).to_string();
    assert_eq!(many("accept", JSON, &body), (200, json!({})));
    let much = json!({"id": vec!["1"; 257]}).to_string();
    assert_eq!(many("accept", JSON, &much).0, 422);
    settle(&mut db).await;
    assert_eq!((waiting(2), inbox(2).len()), (vec![], 6));
}

/// Members of one profile do not all see the same.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn requests_of_a_team() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol], [_, pat]) = world().await;
    grant_editor(&mut db, bob, carol).await.unwrap();
    // One alert for each post: who wrote it and who may read it
    let mut script = people(900_000, 3, "far.test");
    for (n, author, audience) in [
        (1, pat, "direct"),
        (2, pat, "public"),
        (3, pat, "direct"),
        (4, 900_001, "direct"),
        (5, 900_002, "unlisted"),
        (6, alice, "public"),
    ] {
        let id = 700_000 + n;
        script += &post(id, author, audience);
        script += &format!(
            "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned,granted) VALUES({id},me(),true,true);
             INSERT INTO fedis.notifications(id,recipient_id,sender_id,kind,source_event_id,post_id,filtered)
             OVERRIDING SYSTEM VALUE VALUES({},me(),{author},'mention',{id},{id},true);",
            7000 + n
        );
    }
    script += "SELECT setval(pg_get_serial_sequence('fedis.notifications','id'),8000)";
    seed(&mut db, bob, &script).await;
    let ids = |key| -> Vec<String> {
        let id = |r: &Value| r["id"].as_str().unwrap().to_owned();
        list(key).iter().map(id).collect()
    };
    assert_eq!(waiting(2), ["alice 1", "p900002 1", "p900001 1", "pat 3"]);
    assert_eq!(ids(2), ["7006", "7005", "7004", "7001"]);
    // Neither the number nor the ID tells an editor about private mentions.
    assert_eq!(waiting(4), ["alice 1", "p900002 1", "pat 1"]);
    assert_eq!(ids(4), ["7006", "7005", "7002"]);
    let of_pat = &list(4)[2];
    assert_eq!(of_pat["last_status"]["id"], "700002");
    assert_eq!(of_pat["created_at"], of_pat["updated_at"]);
    assert_eq!(
        feed(&policy(2), 4, 200).1["summary"],
        json!({"pending_requests_count":3,"pending_notifications_count":3})
    );
    for id in ["7001", "7003", "7004"] {
        feed(&format!("{REQUESTS}/{id}"), 4, 404);
    }

    // Without the permission nothing changes, whatever the request.
    for id in ["7001", "7002", "7006", "1"] {
        assert_eq!(
            [decide(id, "accept", 4), decide(id, "dismiss", 4)],
            [403; 2]
        );
    }
    change("PATCH", 2, JSON, r#"{"for_bots":"drop"}"#, 4, 403);
    sql(
        &mut db,
        "SET session_replication_role=replica;
         INSERT INTO fedis.membership_permissions
         SELECT id,'manage_notifications',true FROM fedis.account_memberships WHERE role='editor';
         RESET session_replication_role",
    )
    .await;
    // With it a member decides only about what they may read completely.
    assert_eq!(decide("7002", "accept", 4), 403);
    assert_eq!(
        [decide("7001", "accept", 4), decide("7004", "dismiss", 4)],
        [404; 2]
    );
    let all = json!({"id":["7002","7005"]}).to_string();
    assert_eq!(act(&format!("{REQUESTS}/dismiss"), JSON, &all, 4).0, 403);
    assert_eq!(waiting(4).len(), 3);
    let hidden = json!({"id":["7004","7006"]}).to_string();
    assert_eq!(act(&format!("{REQUESTS}/dismiss"), JSON, &hidden, 4).0, 200);
    assert_eq!(decide("7005", "accept", 4), 200);
    settle(&mut db).await;
    assert_eq!(ids(2), ["7004", "7001"]);
    assert_eq!(ids(4), ["7002"]);
    for key in [2, 4] {
        assert_eq!(inbox(key), ["alice follow", "p900002 mention"]);
    }

    // Clearing the inbox is for one member, also what waits. A decision
    // still covers all of it.
    act("/api/v1/notifications/clear", "", "", 2);
    assert!(ids(2).is_empty());
    assert_eq!(ids(4), ["7002"]);
    seed(
        &mut db,
        bob,
        "INSERT INTO fedis.notifications(id,recipient_id,sender_id,kind,source_event_id,post_id,filtered)
         OVERRIDING SYSTEM VALUE SELECT 9001,me(),sender_id,'quote',700005,700002,true
         FROM fedis.notifications WHERE id=7001",
    )
    .await;
    assert_eq!(
        (ids(2), waiting(2)),
        (vec!["9001".into()], vec!["pat 1".into()])
    );
    assert_eq!(waiting(4), ["pat 2"]);
    assert_eq!(decide("9001", "dismiss", 2), 200);
    assert!(ids(4).is_empty());
    settle(&mut db).await;
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM fedis.notifications WHERE recipient_id=$1 AND filtered AND sender_id=$2",
    )
    .bind(bob)
    .bind(pat)
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(left, 0);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn request_pages() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [_, bob, _], _) = world().await;
    // 300 people with one to three posts each. Every seventh is suspended,
    // every fifth has only liked something, and one has written 150 times.
    seed(
        &mut db,
        bob,
        &format!(
            "{}UPDATE fedis.accounts SET suspended=true WHERE id BETWEEN 900000 AND 900299 AND id%7=0;
             INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,source_text,content_html)
             SELECT 700000+i,900000+i%300,'post'||i,'url',now(),now(),'public','word','word' FROM generate_series(0,799) i;
             INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,source_text,content_html)
             SELECT 710000+i,900001,'more'||i,'url',now(),now(),'public','word','word' FROM generate_series(1,150) i;
             INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,post_id,filtered)
             SELECT me(),author_id,CASE WHEN author_id%5=0 THEN 'favourite' ELSE 'mention' END,id,id,true
             FROM fedis.posts WHERE id BETWEEN 700000 AND 710150 ORDER BY id",
            people(900_000, 300, "far.test")
        ),
    )
    .await;
    // Worked out here instead of by the server
    let wanted: Vec<(String, u64)> = (0..300u64)
        .rev()
        .filter(|n| (900_000 + n) % 7 != 0 && n % 5 != 0)
        .map(|n| {
            let count = (0..800).filter(|i| i % 300 == n).count() as u64;
            (
                format!("p{}", 900_000 + n),
                if n == 1 { 100 } else { count },
            )
        })
        .collect();
    let seen = |page: &Value| -> Vec<(String, u64)> {
        let one = |r: &Value| {
            (
                r["account"]["username"].as_str().unwrap().to_owned(),
                r["notifications_count"].as_str().unwrap().parse().unwrap(),
            )
        };
        page.as_array().unwrap().iter().map(one).collect()
    };
    let (headers, page) = feed(REQUESTS, 2, 200);
    assert_eq!(seen(&page), wanted[..40]);
    assert!(headers.contains(r#"rel="next""#) && headers.contains(r#"rel="prev""#));
    assert_eq!(
        seen(&feed(&format!("{REQUESTS}?limit=999"), 2, 200).1),
        wanted[..80]
    );
    for limit in [7, 40, 80] {
        let mut path = format!("{REQUESTS}?limit={limit}");
        let mut listed = vec![];
        let mut oldest = String::new();
        loop {
            let (headers, page) = feed(&path, 2, 200);
            listed.extend(seen(&page));
            if let Some(last) = page.as_array().unwrap().last() {
                oldest = last["id"].as_str().unwrap().to_owned();
            }
            if page.as_array().unwrap().is_empty() {
                assert!(!headers.contains("link: "));
                break;
            }
            path = link(&headers, "next");
        }
        assert_eq!(listed, wanted);
        // Of more than 100 entries the latest count.
        let long = feed(&format!("{REQUESTS}/{oldest}"), 2, 200).1;
        assert_eq!(long["last_status"]["id"], "710150");
        // Back up from the oldest one
        let mut path = format!("{REQUESTS}?limit={limit}&min_id={oldest}");
        let mut back = vec![wanted.last().unwrap().clone()];
        loop {
            let (headers, page) = feed(&path, 2, 200);
            back.splice(0..0, seen(&page));
            if page.as_array().unwrap().is_empty() {
                assert!(!headers.contains("link: "));
                break;
            }
            path = link(&headers, "prev");
        }
        assert_eq!(back, wanted);
    }
    // Somebody has dismissed the latest 120 of these, one by one. The others wait.
    let long = "SELECT n.id FROM fedis.notifications n WHERE n.sender_id=900001 AND n.filtered";
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.notification_dismissals SELECT m.id,n.id FROM fedis.account_memberships m,
                ({long} ORDER BY n.id DESC LIMIT 120) n WHERE m.account_id={bob}"
        ),
    )
    .await;
    let last = |path: &str| seen(&feed(path, 2, 200).1).last().unwrap().clone();
    let oldest: i64 =
        sqlx::query_scalar("SELECT min(id) FROM fedis.notifications WHERE sender_id=900001")
            .fetch_one(&mut db)
            .await
            .unwrap();
    let near = format!("{REQUESTS}?max_id={}", oldest + 1);
    assert_eq!(last(&near), ("p900001".into(), 33));
    let one = feed(&format!("{REQUESTS}/{oldest}"), 2, 200).1;
    assert_eq!(one["last_status"]["id"], "710030");
    // Now nothing is left to see.
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.notification_dismissals SELECT m.id,n.id FROM fedis.account_memberships m,
                ({long}) n WHERE m.account_id={bob} ON CONFLICT DO NOTHING"
        ),
    )
    .await;
    feed(&format!("{REQUESTS}/{oldest}"), 2, 404);
    sql(&mut db, "DELETE FROM fedis.notification_dismissals").await;

    let since = feed(&format!("{REQUESTS}?limit=3"), 2, 200).1[2]["id"].clone();
    let path = format!("{REQUESTS}?since_id={}", since.as_str().unwrap());
    assert_eq!(seen(&feed(&path, 2, 200).1), wanted[..2]);
    // The summary covers 100 requests at most.
    let total: u64 = wanted[..100].iter().map(|(_, n)| n).sum();
    assert_eq!(
        feed(&policy(1), 2, 200).1["summary"],
        json!({"pending_requests_count":100,"pending_notifications_count":total})
    );
    for bad in ["max_id=x", "limit=-1"] {
        feed(&format!("{REQUESTS}?{bad}"), 2, 400);
    }
}

/// Somebody mentions somebody else in a public post.
async fn name(db: &mut sqlx::PgConnection, reader: i64, author: i64) {
    let id: i64 = sqlx::query_scalar("SELECT max(id)+1 FROM fedis.posts")
        .fetch_one(&mut *db)
        .await
        .unwrap();
    seed(db, reader, &post(id, author, "public")).await;
    let add = format!("SELECT fedis.add_alert({reader},{author},'mention',{id},{id})");
    sql(db, &add).await;
}

/// What the staff and other servers say about somebody
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn limited_people_and_bots() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol], [_, pat]) = world().await;
    publish(1, "First", "");
    without_follows(&mut db).await;
    name(&mut db, bob, carol).await;
    assert_eq!(
        (inbox(2), waiting(2)),
        (vec!["carol mention".into()], vec![])
    );
    let limit = format!(
        "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason) VALUES({carol},1,'silence','')"
    );
    sql(&mut db, &limit).await;
    // Neither somebody else who accepts her nor a dismissal lets her through.
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.notification_decisions
             VALUES(1,{alice},{carol},true,now()),(2,{bob},{carol},false,now())"
        ),
    )
    .await;
    // As before a limit hides what a stranger has sent so far. New entries wait.
    name(&mut db, bob, carol).await;
    assert_eq!((inbox(2), waiting(2)), (vec![], vec!["carol 1".into()]));
    rule("for_limited_accounts", "drop", 2);
    name(&mut db, bob, carol).await;
    assert_eq!(waiting(2), ["carol 1"]);
    rule("for_limited_accounts", "accept", 2);
    name(&mut db, bob, carol).await;
    assert_eq!(inbox(2), ["carol mention"; 2]);
    rule("for_limited_accounts", "filter", 2);
    assert!(inbox(2).is_empty());
    // Whoever was accepted stays heard.
    assert_eq!(decide(&first(2), "accept", 2), 200);
    settle(&mut db).await;
    assert_eq!((inbox(2).len(), waiting(2)), (3, vec![]));

    // A server says itself that an account is a bot.
    rule("for_bots", "filter", 2);
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.remote_profiles(subject,handle,details) VALUES({pat},'pat@peer.test','{{\"bot\":false}}')
             ON CONFLICT (subject) DO UPDATE SET details=excluded.details"
        ),
    )
    .await;
    name(&mut db, bob, pat).await;
    assert!(waiting(2).is_empty());
    sql(
        &mut db,
        "UPDATE fedis.remote_profiles SET details='{\"bot\":true}'",
    )
    .await;
    name(&mut db, bob, pat).await;
    assert_eq!(waiting(2), ["pat 1"]);
}

/// Whatever arrives while somebody decides is either part of that decision or
/// waits in a later request. Nothing gets lost in between.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn decisions_while_entries_arrive() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [_, bob, _], _) = world().await;
    without_follows(&mut db).await;
    const PEOPLE: i64 = 4;
    const EACH: i64 = 60;
    seed(
        &mut db,
        bob,
        &format!(
            "{}INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,source_text,content_html)
             SELECT 700000+i,900000+i%{PEOPLE},'post'||i,'url',now(),now(),'public','word','word'
             FROM generate_series(0,{PEOPLE}*{EACH}-1) i",
            people(900_000, PEOPLE, "far.test")
        ),
    )
    .await;
    rule("for_not_following", "filter", 2);
    let mut other = connect(&cluster.primary()).await.unwrap();
    let arrivals = tokio::spawn(async move {
        for n in 0..PEOPLE * EACH {
            let add = format!(
                "SELECT fedis.add_alert({bob},{},'mention',{1},{1})",
                900_000 + n % PEOPLE,
                700_000 + n
            );
            sql(&mut other, &add).await;
        }
    });
    // The odd ones are dismissed again and again, one of the even ones is accepted.
    let mut dismissed = 0;
    let mut accepted = false;
    while !arrivals.is_finished() || dismissed == 0 {
        for request in list(2) {
            let id = request["id"].as_str().unwrap();
            match request["account"]["username"].as_str().unwrap() {
                "p900001" | "p900003" => {
                    // Nobody else decides, so what was just listed is still there.
                    assert_eq!(decide(id, "dismiss", 2), 200);
                    dismissed += 1;
                }
                "p900002" if dismissed > 3 => {
                    assert_eq!(decide(id, "accept", 2), 200);
                    accepted = true;
                }
                _ => (),
            }
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    arrivals.await.unwrap();
    settle(&mut db).await;
    assert!(accepted && dismissed > 4, "{dismissed}");
    let mut left: Vec<(String, u64)> = vec![];
    for request in list(2) {
        let name = request["account"]["username"].as_str().unwrap().to_owned();
        let count = request["notifications_count"].as_str().unwrap();
        left.push((name, count.parse().unwrap()));
    }
    let of = async |db: &mut sqlx::PgConnection, person: i64| -> (i64, i64, i64) {
        sqlx::query_as(
            "SELECT count(*) FILTER (WHERE n.filtered),count(*) FILTER (WHERE NOT n.filtered),count(s.*)
             FROM fedis.posts p LEFT JOIN fedis.notifications n ON n.source_event_id=p.id AND n.kind='mention'
             LEFT JOIN fedis.notification_suppression s ON s.source_event_id=p.id AND s.kind='mention'
             WHERE p.author_id=$1",
        )
        .bind(person)
        .fetch_one(db)
        .await
        .unwrap()
    };
    // Everything of somebody nobody has decided about waits.
    assert_eq!(of(&mut db, 900_000).await, (EACH, 0, 0));
    assert_eq!(of(&mut db, 900_002).await, (0, EACH, 0));
    assert!(left.contains(&("p900000".into(), EACH as u64)));
    for person in [900_001, 900_003] {
        let (waits, arrived, gone) = of(&mut db, person).await;
        assert_eq!((waits + gone, arrived), (EACH, 0));
        let shown = left.iter().find(|(name, _)| *name == format!("p{person}"));
        assert_eq!(shown.map_or(0, |(_, n)| *n), waits as u64);
    }
}

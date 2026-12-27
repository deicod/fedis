//! Reports as staff see them: the entity of the reference, pages with filters
//! and corrections. Expected values without a comment come from Mastodon v5.0.4.
use super::{
    mutes::{publish, world},
    relationships::{act, link, scopes, sql},
    status_http::{mutate, read},
    *,
};
use serde_json::{Value, json};

const CASES: &str = "/api/v1/admin/reports";
const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";
/// The staff bearers: Carol reads and writes everywhere, Dora only some targets.
pub(super) const CAROL: u8 = 11;
pub(super) const DORA: u8 = 12;
const REFERENCE: [&str; 14] = [
    "id",
    "action_taken",
    "action_taken_at",
    "category",
    "comment",
    "forwarded",
    "created_at",
    "updated_at",
    "account",
    "target_account",
    "assigned_account",
    "action_taken_by_account",
    "statuses",
    "rules",
];
const FEDIS: [&str; 6] = [
    "revision",
    "assigned",
    "assigned_to_self",
    "target_id",
    "status_ids",
    "priority_signals",
];
pub(super) const ACCOUNT: [&str; 17] = [
    "id",
    "username",
    "domain",
    "created_at",
    "email",
    "ip",
    "confirmed",
    "suspended",
    "silenced",
    "sensitized",
    "disabled",
    "approved",
    "locale",
    "invite_request",
    "ips",
    "account",
    "role",
];

pub(super) async fn appoint(db: &mut sqlx::PgConnection, account: i64, grants: &[(&str, i64)]) {
    let list = |values: Vec<String>| format!("ARRAY['{}']", values.join("','"));
    let actions = list(grants.iter().map(|g| g.0.to_owned()).collect());
    let targets = list(
        grants
            .iter()
            .map(|g| match g.1 {
                0 => "instance".to_owned(),
                id => id.to_string(),
            })
            .collect(),
    );
    sql(
        db,
        &format!(
            "SELECT fedis.set_staff(user_id,id,{actions},{targets}) FROM fedis.account_memberships WHERE account_id={account}"
        ),
    )
    .await;
}

/// Alice (key 1) has posts, Bob (key 2) reports them, Carol administers the
/// instance and Dora holds the grants given here.
pub(super) async fn staff(
    grants: impl Fn([i64; 2]) -> Vec<(&'static str, i64)>,
) -> (Cluster, Server, sqlx::PgConnection, [i64; 4], [i64; 2]) {
    let (cluster, server, mut db, [alice, bob, carol], peers) = world().await;
    sql(
        &mut db,
        "SELECT fedis.provision_owner('dora@one.test','dora',sha256('dora'));
         UPDATE fedis.users SET state='active', handoff_digest=NULL, handoff_expires_at=NULL;
         UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:read','admin:write'] WHERE id>0",
    )
    .await;
    let dora: i64 = sqlx::query_scalar("SELECT id FROM fedis.accounts WHERE username='dora'")
        .fetch_one(&mut db)
        .await
        .unwrap();
    appoint(&mut db, carol, &[("instance_admin", 0)]).await;
    appoint(&mut db, dora, &grants([alice, peers[0]])).await;
    for (account, key) in [(carol, CAROL), (dora, DORA)] {
        grant(&mut db, account, key, "admin:read").await;
        scopes(&mut db, key, "admin:read admin:write").await;
    }
    (cluster, server, db, [alice, bob, carol, dora], peers)
}

fn report(body: Value) -> String {
    let (code, answer) = act("/api/v1/reports", JSON, &body.to_string(), 2);
    assert_eq!(code, 200, "{answer}");
    answer["id"].as_str().unwrap().to_owned()
}

fn show(id: &str, key: u8) -> Value {
    feed(&format!("{CASES}/{id}"), key, 200).1
}

fn put(id: &str, media: &str, body: &str, key: u8, more: &str) -> (u16, Value) {
    let headers = format!("Authorization: Bearer {key:064x}\r\n{more}");
    let answer = request_with_body("PUT", &format!("{CASES}/{id}"), media, body, &headers);
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    assert!(head.contains("cache-control: no-store"), "{head}");
    (
        head[9..12].parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

fn ids(page: &Value) -> Vec<i64> {
    let id = |case: &Value| case["id"].as_str().unwrap().parse().unwrap();
    page.as_array().unwrap().iter().map(id).collect()
}

pub(super) fn keys(entity: &Value) -> Vec<&str> {
    let mut keys: Vec<_> = entity
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort();
    keys
}

pub(super) fn sorted<'a>(names: &[&[&'a str]]) -> Vec<&'a str> {
    let mut names = names.concat();
    names.sort();
    names
}

pub(super) async fn count(db: &mut sqlx::PgConnection, filter: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM fedis.audit_events e WHERE {filter}"
    )))
    .fetch_one(db)
    .await
    .unwrap()
}

/// Who a server says an entity is, without anything that leads to a person
fn is_server(entity: &Value, name: &str, domain: Value) {
    assert_eq!(keys(entity), sorted(&[&ACCOUNT]), "{entity}");
    assert_eq!(entity["username"], name);
    assert_eq!(entity["domain"], domain);
    assert_eq!(entity["account"]["bot"], true);
    for field in ["email", "ip", "confirmed", "disabled", "approved", "role"] {
        assert_eq!(entity[field], Value::Null, "{field}");
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn case_entity() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol, dora], [sam, pat]) = staff(|[alice, _]| {
        ["read_report", "assign_report", "resolve_report"]
            .map(|action| (action, alice))
            .to_vec()
    })
    .await;
    sql(
        &mut db,
        &format!("INSERT INTO fedis.report_rules(id,revision,description) VALUES (7,3,'Be kind');
                  INSERT INTO fedis.local_follows(follower,followed,active) VALUES ({bob},{alice},true)"),
    )
    .await;
    let open = publish(1, "open", "");
    let post = |text: &str, audience: &str| {
        let body = format!("status={text}&visibility={audience}");
        let (code, post) = act("/api/v1/statuses", FORM, &body, 1);
        assert_eq!(code, 200, "{post}");
        post["id"].as_str().unwrap().to_owned()
    };
    let quiet = post("quiet", "unlisted");
    let followers = post("followersonly", "private");
    let direct = post("directsecret", &format!("direct&recipient_ids[]={bob}"));
    let gone = post("deletedsecret", "public");
    let named = [&open, &quiet, &followers, &direct, &gone];
    let id = report(json!({"account_id":alice.to_string(),"status_ids":named,
        "rule_ids":["7"],"comment":"hostile <b>"}));
    mutate("DELETE", &gone, 1, "", &[200]);

    // Every field of the reference and every one that Fedis had before
    let case = show(&id, CAROL);
    assert_eq!(keys(&case), sorted(&[&REFERENCE, &FEDIS]));
    assert_eq!(case["status_ids"], json!(named));
    // What a visitor sees, newest first. The rest needs a recorded look.
    assert_eq!(
        case["statuses"],
        json!([read(&quiet, 0, 200), read(&open, 0, 200)])
    );
    assert_eq!(
        case["rules"],
        json!([{"id":"7","text":"Be kind","hint":"","translations":{},"revision":3,"description":"Be kind"}])
    );
    for (field, value) in [
        ("category", json!("violation")),
        ("comment", json!("hostile <b>")),
        ("target_id", json!(alice.to_string())),
        ("revision", json!(1)),
        ("forwarded", json!(false)),
        ("action_taken", json!(false)),
        ("priority_signals", json!([])),
    ] {
        assert_eq!(case[field], value, "{field}");
    }
    for field in [
        "action_taken_at",
        "assigned_account",
        "action_taken_by_account",
    ] {
        assert_eq!(case[field], Value::Null, "{field}");
    }
    let created = case["created_at"].as_str().unwrap();
    assert!(created.len() == 24 && created.ends_with('Z'), "{created}");
    assert_eq!(case["updated_at"], case["created_at"]);
    is_server(&case["account"], "one.test", Value::Null);
    assert_eq!(case["account"]["id"], "-99");

    let target = &case["target_account"];
    assert_eq!(keys(target), sorted(&[&ACCOUNT]));
    assert_eq!(target["account"], read(&open, 0, 200)["account"]);
    for (field, value) in [
        ("id", json!(alice.to_string())),
        ("username", json!("alice")),
        ("domain", Value::Null),
        ("email", Value::Null),
        ("ip", Value::Null),
        ("ips", json!([])),
        ("confirmed", json!(true)),
        ("approved", json!(true)),
        ("disabled", json!(false)),
        ("suspended", json!(false)),
        ("silenced", json!(false)),
        ("sensitized", json!(false)),
    ] {
        assert_eq!(target[field], value, "{field}");
    }

    // Two reviewers see each other only as this server. Alice is on the
    // staff as well, which the case does not tell either.
    appoint(&mut db, alice, &[("read_audit", carol)]).await;
    let act = |command: &str, key: u8| act(&format!("{CASES}/{id}/{command}"), "", "", key);
    let taken = act("assign_to_self", CAROL).1;
    assert_eq!(taken["assigned_account"]["id"], carol.to_string());
    assert_eq!(taken["assigned_to_self"], true);
    assert_eq!(taken["statuses"], case["statuses"]);
    let closed = act("resolve", DORA).1;
    assert_eq!(keys(&closed), sorted(&[&REFERENCE, &FEDIS]));
    assert_eq!(closed["assigned_to_self"], false);
    assert_eq!(closed["action_taken_by_account"]["id"], dora.to_string());
    is_server(&closed["assigned_account"], "one.test", Value::Null);
    let seen = show(&id, CAROL);
    is_server(&seen["action_taken_by_account"], "one.test", Value::Null);
    assert_eq!(seen["action_taken_at"], closed["action_taken_at"]);
    assert!(seen["updated_at"].as_str() > seen["created_at"].as_str());
    assert_eq!(seen["target_account"]["role"]["id"], "-99");

    // Nobody reads in any answer who reported or what is restricted.
    for (case, colleague) in [(&seen, dora), (&closed, carol)] {
        let text = case.to_string();
        let colleague = colleague.to_string();
        let reporter = bob.to_string();
        for secret in [
            "bob",
            &reporter,
            &colleague,
            "@one.test\"",
            "followersonly",
            "directsecret",
            "deletedsecret",
            "membership",
            "reporter",
            "resolved_by",
        ] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        for name in ["carol", "dora"] {
            let own = [&case["assigned_account"], &case["action_taken_by_account"]]
                .iter()
                .any(|entity| entity["username"] == name);
            assert_eq!(text.contains(name), own, "{name}");
        }
    }

    // A suspended target keeps its case, but its posts are no longer public.
    sql(
        &mut db,
        &format!("UPDATE fedis.accounts SET suspended=true, display_name='Loud' WHERE id={alice}"),
    )
    .await;
    let suspended = show(&id, CAROL);
    assert_eq!(suspended["statuses"], json!([]));
    assert_eq!(suspended["status_ids"], json!(named));
    let target = &suspended["target_account"];
    assert_eq!(target["suspended"], true);
    assert_eq!(target["account"]["suspended"], true);
    assert_eq!(target["account"]["acct"], "alice");
    assert_eq!(target["account"]["display_name"], "");
    sql(
        &mut db,
        "UPDATE fedis.users SET state='disabled' WHERE email='alice@one.test'",
    )
    .await;
    assert_eq!(show(&id, CAROL)["target_account"]["disabled"], true);

    // A remote target. Its server has been told.
    let id = report(json!({"account_id":sam.to_string(),"forward":true}));
    let case = show(&id, CAROL);
    assert_eq!(case["forwarded"], true);
    let target = &case["target_account"];
    assert_eq!(target["domain"], "peer.test");
    assert_eq!(target["account"]["acct"], "sam@peer.test");
    for field in ["email", "ip", "confirmed", "disabled", "approved", "role"] {
        assert_eq!(target[field], Value::Null, "{field}");
    }

    // Another server signs with a person here. Only the server is named, by
    // the same number whoever signs.
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.reports(flag_uri,flag_sender,target,comment,category,rules) VALUES
             ('https://peer.test/f/1','https://peer.test/users/pat',{alice},'','other','[]'),
             ('https://peer.test/f/2','https://peer.test/actor',{alice},'','other','[]'),
             ('https://far.test/f/3','https://far.test/actor',{alice},'','other','[]')"
        ),
    )
    .await;
    let page = feed(&format!("{CASES}?target_account_id={alice}"), CAROL, 200).1;
    let accounts: Vec<_> = page
        .as_array()
        .unwrap()
        .iter()
        .map(|c| &c["account"])
        .collect();
    let [far, peer, person] = accounts[..] else {
        panic!("{page}")
    };
    is_server(far, "far.test", json!("far.test"));
    is_server(person, "peer.test", json!("peer.test"));
    assert_eq!(person, peer);
    assert_ne!(far["id"], peer["id"]);
    assert_eq!(peer["account"]["acct"], "peer.test@peer.test");
    assert!(!page.to_string().contains("/users/pat"));

    // The filter knows the server as well and never the person.
    let by = |account: &str| {
        ids(&feed(
            &format!("{CASES}?account_id={account}&resolved=1&unresolved=1"),
            CAROL,
            200,
        )
        .1)
    };
    assert_eq!(by(peer["id"].as_str().unwrap()).len(), 2);
    assert_eq!(by(far["id"].as_str().unwrap()).len(), 1);
    assert_eq!(by("-99").len(), 2);
    for nobody in [bob, pat, carol, 1] {
        assert_eq!(by(&nobody.to_string()), [0; 0]);
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn case_pages() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, _, dora], [sam, pat]) = staff(|[alice, sam]| {
        vec![
            ("read_report", sam),
            ("read_report", 99),
            ("assign_report", alice),
        ]
    })
    .await;
    // Like the cases behind the recorded answers: 4 is closed, 3 has another target.
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.reports(flag_uri,flag_sender,target,comment,category,rules,resolved_at)
             SELECT 'https://peer.test/f/'||n, 'https://peer.test/actor', CASE n WHEN 3 THEN {sam} ELSE {alice} END,
                 'case '||n, 'other', '[]', CASE n WHEN 4 THEN now() END FROM generate_series(1,5) n"
        ),
    )
    .await;
    let none: [i64; 0] = [];
    let mut pages = 0;
    for (query, expected, links) in [
        ("", &[5, 3, 2, 1][..], "min_id=5"),
        ("?resolved=true", &[4], "min_id=4&resolved=true"),
        ("?resolved=1", &[4], "min_id=4&resolved=1"),
        ("?resolved=maybe", &[4], "min_id=4&resolved=maybe"),
        ("?resolved=false", &[5, 3, 2, 1], "min_id=5&resolved=false"),
        ("?resolved=", &[5, 3, 2, 1], "min_id=5&resolved="),
        (
            "?unresolved=false",
            &[5, 3, 2, 1],
            "min_id=5&unresolved=false",
        ),
        (
            "?resolved=true&unresolved=true",
            &[5, 4, 3, 2, 1],
            "min_id=5&resolved=true&unresolved=true",
        ),
        (
            "?target_account_id=SAM",
            &[3],
            "min_id=3&target_account_id=SAM",
        ),
        ("?target_account_id=SAM&resolved=true", &none, ""),
        ("?target_account_id=abc", &none, ""),
        ("?account_id=", &none, ""),
        (
            "?by_target_domain=peer.test&foo=1",
            &[5, 3, 2, 1],
            "min_id=5",
        ),
        ("?limit=500", &[5, 3, 2, 1], "min_id=5"),
        ("?limit=2", &[5, 3], "max_id=3 min_id=5"),
        (
            "?limit=2&resolved=true&unresolved=true",
            &[5, 4],
            "max_id=4&resolved=true&unresolved=true min_id=5&resolved=true&unresolved=true",
        ),
        ("?limit=4", &[5, 3, 2, 1], "max_id=1 min_id=5"),
        ("?limit=2&max_id=3", &[2, 1], "max_id=1 min_id=2"),
        ("?limit=1&min_id=1", &[2], "max_id=2 min_id=2"),
        // The very first case is part of the oldest page.
        ("?limit=2&min_id=0", &[2, 1], "max_id=1 min_id=2"),
        ("?since_id=0", &[5, 3, 2, 1], "min_id=5"),
        ("?limit=1&since_id=1", &[5], "max_id=5 min_id=5"),
        ("?min_id=1&max_id=3", &[2], "min_id=2"),
        ("?max_id=1", &none, ""),
        ("?min_id=5", &none, ""),
        ("?min_id=5&max_id=3", &none, ""),
    ] {
        let query = query.replace("SAM", &sam.to_string());
        let (headers, page) = feed(&format!("{CASES}{query}"), CAROL, 200);
        assert_eq!(ids(&page), expected, "{query}");
        let mut found = vec![];
        for rel in ["next", "prev"] {
            if headers.contains(&format!("rel=\"{rel}\"")) {
                // Fedis always repeats the limit that it applied.
                let url = url::Url::parse("https://one.test")
                    .unwrap()
                    .join(&link(&headers, rel))
                    .unwrap();
                assert_eq!(url.path(), CASES);
                let (limit, mut pairs): (Vec<_>, Vec<_>) = url
                    .query()
                    .unwrap()
                    .split('&')
                    .map(|pair| pair.replace(&sam.to_string(), "SAM"))
                    .partition(|pair| pair.starts_with("limit="));
                let given = query
                    .split_once("limit=")
                    .map_or("100", |q| q.1.split('&').next().unwrap());
                assert_eq!(limit, [format!("limit={}", given.replace("500", "200"))]);
                pairs.sort();
                found.push(pairs.join("&"));
            }
        }
        assert_eq!(found.join(" "), links, "{query}");
        pages += 1;
    }
    // One event for each page, also for an empty one
    assert_eq!(
        count(
            &mut db,
            "action='list_reports' AND reason_code='inspection'"
        )
        .await,
        pages
    );
    let last: String = sqlx::query_scalar(
        "SELECT new_state::text FROM fedis.audit_events WHERE new_state->'cases'='[3]' AND actor_user_id=target_user_id",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&last).unwrap(),
        json!({"cases":[3],"closed":false,"account":null,"target":sam})
    );
    // A list shows the same as the case alone.
    let page = feed(&format!("{CASES}?target_account_id={sam}"), CAROL, 200).1;
    assert_eq!(page[0], show("3", CAROL));

    for query in [
        "limit=0",
        "limit=x",
        "limit=-2",
        "max_id=x",
        "max_id=0",
        "limit=2&limit=3",
        "resolved=1&resolved=0",
    ] {
        feed(&format!("{CASES}?{query}"), CAROL, 400);
    }
    let events = count(&mut db, "true").await;
    let head = request_with_body(
        "HEAD",
        CASES,
        JSON,
        "",
        &format!("Authorization: Bearer {CAROL:064x}\r\n"),
    );
    assert!(head.starts_with("HTTP/1.1 405 "), "{head}");

    // Neither a scope without an appointment nor the other way round
    grant(&mut db, alice, 21, "admin:read").await;
    grant(&mut db, dora, 22, "admin:write").await;
    grant(&mut db, dora, 23, "read").await;
    for (key, code) in [
        (0, 401),
        (99, 401),
        (1, 403),
        (21, 403),
        (22, 403),
        (23, 403),
    ] {
        feed(CASES, key, code);
    }
    assert_eq!(count(&mut db, "true").await, events);

    // Dora sees the case of her target and nothing of the others.
    let all = "resolved=1&unresolved=1";
    assert_eq!(ids(&feed(&format!("{CASES}?{all}"), DORA, 200).1), [3]);
    for query in [
        format!("target_account_id={alice}"),
        format!("target_account_id={pat}"),
        "min_id=3".into(),
    ] {
        let (headers, page) = feed(&format!("{CASES}?{all}&{query}"), DORA, 200);
        assert_eq!(page, json!([]), "{query}");
        assert!(!headers.contains("link: "));
    }
    // Right after the appointment has shrunk, and without any right to read
    let one = "SELECT fedis.set_staff(user_id,id,ARRAY['assign_report'],ARRAY['1']) FROM fedis.account_memberships WHERE account_id=";
    sql(&mut db, &format!("{one}{dora}")).await;
    feed(CASES, DORA, 401);
    grant(&mut db, dora, 24, "admin:read").await;
    feed(CASES, 24, 403);

    // Nothing leaves without its event.
    sql(
        &mut db,
        "REVOKE INSERT ON fedis.audit_events FROM fedis_migrator",
    )
    .await;
    feed(CASES, CAROL, 503);
    sql(
        &mut db,
        "GRANT INSERT ON fedis.audit_events TO fedis_migrator",
    )
    .await;

    // 30 cases with 20 posts each. The posts fill a page early, and the links
    // lead through all cases once in both directions.
    let open = publish(1, "open", "");
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.reports(flag_uri,flag_sender,target,comment,category,rules)
             SELECT 'https://peer.test/g/'||n,'https://peer.test/actor',{pat},'','other','[]' FROM generate_series(1,30) n;
             INSERT INTO fedis.report_posts SELECT id,CASE n WHEN 1 THEN {open} ELSE n END,1,true,'{{}}'
             FROM fedis.reports, generate_series(1,20) n WHERE target={pat}"
        ),
    )
    .await;
    let begin = format!("{CASES}?target_account_id={pat}");
    let (headers, first) = feed(&begin, CAROL, 200);
    assert_eq!(first.as_array().unwrap().len(), 20);
    assert_eq!(first[0]["statuses"][0]["id"], *open);
    let (_, rest) = feed(&link(&headers, "next"), CAROL, 200);
    let mut walked = ids(&first);
    walked.extend(ids(&rest));
    assert_eq!(walked, (6..36).rev().collect::<Vec<_>>());
    let (headers, oldest) = feed(&format!("{begin}&min_id=5"), CAROL, 200);
    assert_eq!(ids(&oldest), (6..26).rev().collect::<Vec<_>>());
    let (_, newest) = feed(&link(&headers, "prev"), CAROL, 200);
    assert_eq!(ids(&newest), (26..36).rev().collect::<Vec<_>>());
    // A long post counts as several, but the first case always fits.
    for (length, size) in [(60_000, 12), (3_000_000, 1)] {
        sql(
            &mut db,
            &format!("UPDATE fedis.posts SET content_html=repeat('x',{length}) WHERE id={open}"),
        )
        .await;
        assert_eq!(feed(&begin, CAROL, 200).1.as_array().unwrap().len(), size);
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn case_corrections() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, _, dora], [sam, _]) = staff(|[alice, sam]| {
        vec![
            ("assign_report", alice),
            ("resolve_report", alice),
            ("read_report", sam),
        ]
    })
    .await;
    sql(
        &mut db,
        "INSERT INTO fedis.report_rules(id,description,retired_at) VALUES (1,'One',NULL),(2,'Retired',now()),(3,'Three',NULL)",
    )
    .await;
    let id = report(json!({"account_id":alice.to_string(),"comment":"words"}));
    let state = |case: &Value| {
        let rules = case["rules"].as_array().unwrap().iter();
        (
            case["category"].as_str().unwrap().to_owned(),
            rules
                .map(|rule| rule["id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
                .join(","),
        )
    };
    let kept = |category: &str, rules: &str| Some((category.to_owned(), rules.to_owned()));
    for (body, expected) in [
        (json!({"category":"spam"}), kept("spam", "")),
        // A server error in the reference
        (json!({"category":"nope"}), None),
        (json!({"category":null}), None),
        (json!({"rule_ids":["1"]}), None),
        (
            json!({"category":"violation","rule_ids":[]}),
            kept("violation", ""),
        ),
        (
            json!({"category":"violation","rule_ids":["1"]}),
            kept("violation", "1"),
        ),
        (
            json!({"category":"violation","rule_ids":["2"]}),
            kept("violation", "2"),
        ),
        (json!({"rule_ids":["3","1"]}), kept("violation", "1,3")),
        (json!({"rule_ids":["1","1"]}), None),
        (json!({"rule_ids":["999"]}), None),
        (json!({"category":"spam"}), None),
        (json!({"category":"spam","rule_ids":[]}), kept("spam", "")),
        (json!({"category":"other","rule_ids":["1"]}), None),
        (json!({}), kept("spam", "")),
        // The reference ignores fields that it does not know.
        (json!({"comment":"x"}), None),
        (json!(["spam"]), None),
    ] {
        let before = show(&id, CAROL);
        let (code, answer) = put(&id, JSON, &body.to_string(), CAROL, "");
        let after = show(&id, CAROL);
        match expected {
            Some(expected) => {
                assert_eq!(code, 200, "{body} {answer}");
                assert_eq!(state(&answer), expected, "{body}");
                assert_eq!(answer, after);
                let changed = i64::from(state(&before) != expected);
                assert_eq!(
                    after["revision"],
                    before["revision"].as_i64().unwrap() + changed,
                    "{body}"
                );
            }
            None => {
                assert_eq!(code, 422, "{body} {answer}");
                assert_eq!(after, before);
            }
        }
    }
    // The same as a form, where an empty entry is an empty list
    for (body, expected) in [
        ("category=violation&rule_ids[]=1", kept("violation", "1")),
        ("rule_ids%5B%5D=", kept("violation", "")),
        ("category=legal", kept("legal", "")),
    ] {
        let (code, answer) = put(&id, FORM, body, CAROL, "");
        assert_eq!((code, Some(state(&answer))), (200, expected), "{body}");
    }
    for (media, body) in [
        ("text/plain", "category=spam"),
        (FORM, "category=spam&category=spam"),
        (FORM, "comment=x"),
        (JSON, ""),
    ] {
        assert_eq!(put(&id, media, body, CAROL, "").0, 422, "{media} {body}");
    }

    // A rule that the case already names keeps the words the reporter saw.
    put(
        &id,
        JSON,
        r#"{"category":"violation","rule_ids":["1"]}"#,
        CAROL,
        "",
    );
    sql(
        &mut db,
        "UPDATE fedis.report_rules SET description='New words', revision=revision+1",
    )
    .await;
    let rules = put(&id, JSON, r#"{"rule_ids":["1","3"]}"#, CAROL, "").1["rules"].clone();
    assert_eq!([&rules[0]["text"], &rules[1]["text"]], ["One", "New words"]);

    // A stale screen changes nothing. Closed cases can be corrected as well.
    let revision = show(&id, CAROL)["revision"].as_i64().unwrap();
    let header = |revision: i64| format!("X-Report-Revision: {revision}\r\n");
    let spam = r#"{"category":"spam","rule_ids":[]}"#;
    assert_eq!(put(&id, JSON, spam, CAROL, &header(revision - 1)).0, 409);
    assert_eq!(
        put(
            &id,
            JSON,
            r#"{"rule_ids":["999"]}"#,
            CAROL,
            &header(revision - 1)
        )
        .0,
        409
    );
    assert_eq!(
        put(&id, JSON, spam, CAROL, "X-Report-Revision: x\r\n").0,
        400
    );
    assert_eq!(show(&id, CAROL)["revision"], revision);
    assert_eq!(act(&format!("{CASES}/{id}/resolve"), "", "", CAROL).0, 200);
    let (code, closed) = put(&id, JSON, spam, CAROL, &header(revision + 1));
    assert_eq!((code, &closed["action_taken"]), (200, &json!(true)));
    let states: String = sqlx::query_scalar(
        "SELECT jsonb_build_array(old_state,new_state)::text FROM fedis.audit_events
         WHERE action='update_report' AND reason_code='case_review' AND case_id=$1::text::bigint ORDER BY id DESC LIMIT 1",
    )
    .bind(&id)
    .fetch_one(&mut db)
    .await
    .unwrap();
    let states: Value = serde_json::from_str(&states).unwrap();
    assert_eq!(
        [&states[0]["category"], &states[1]["category"]],
        ["violation", "spam"]
    );
    assert_eq!(
        [&states[0]["rules"], &states[1]["rules"]],
        [&json!([1, 3]), &json!([])]
    );
    assert_eq!(count(&mut db, "e::text LIKE '%words%'").await, 0);

    // Dora may change this case without reading it. She learns only its state.
    let short = [
        "action_taken",
        "action_taken_at",
        "assigned",
        "assigned_to_self",
        "id",
        "revision",
    ];
    feed(&format!("{CASES}/{id}"), DORA, 404);
    let (code, answer) = act(&format!("{CASES}/{id}/reopen"), "", "", DORA);
    assert_eq!((code, keys(&answer)), (200, short.to_vec()));
    let (code, answer) = put(&id, JSON, r#"{"category":"other"}"#, DORA, "");
    assert_eq!((code, keys(&answer)), (200, short.to_vec()));
    // Another case she may read, but not correct.
    let other = report(json!({"account_id":sam.to_string()}));
    show(&other, DORA);
    assert_eq!(put(&other, JSON, spam, DORA, "").0, 404);
    assert_eq!(put("999", JSON, spam, CAROL, "").0, 404);
    grant(&mut db, dora, 21, "admin:read").await;
    assert_eq!(put(&id, JSON, spam, 21, "").0, 403);
    assert_eq!(put(&id, JSON, spam, 99, "").0, 401);

    // Of two corrections of the same screen only one arrives.
    let revision = show(&id, CAROL)["revision"].as_i64().unwrap();
    let race = |category: &str| {
        let body = json!({ "category": category }).to_string();
        put(&id, JSON, &body, CAROL, &header(revision)).0
    };
    let mut codes = std::thread::scope(|s| {
        let first = s.spawn(|| race("spam"));
        [race("legal"), first.join().unwrap()]
    });
    codes.sort();
    assert_eq!(codes, [200, 409]);

    sql(
        &mut db,
        "REVOKE INSERT ON fedis.audit_events FROM fedis_migrator",
    )
    .await;
    assert_eq!(put(&id, JSON, r#"{"category":"other"}"#, CAROL, "").0, 503);
    sql(
        &mut db,
        "GRANT INSERT ON fedis.audit_events TO fedis_migrator",
    )
    .await;
    assert_ne!(show(&id, CAROL)["category"], "other");
}

/// A decision counts for the state of the case that its maker has read, and only once.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn decided_cases() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, bob, ..], _) = staff(|[alice, _]| {
        vec![
            ("moderate_account", alice),
            ("moderate_post", alice),
            ("warn", alice),
        ]
    })
    .await;
    let send = |path: &str, body: &Value, key: u8, revision: &str| {
        let more = match revision {
            "" => String::new(),
            revision => format!("X-Report-Revision: {revision}\r\n"),
        };
        let headers = format!("Authorization: Bearer {key:064x}\r\n{more}");
        let answer = request_with_body(
            "POST",
            &format!("/api/v1/admin{path}/action"),
            JSON,
            &body.to_string(),
            &headers,
        );
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        (
            head[9..12].parse::<u16>().unwrap(),
            serde_json::from_str::<Value>(body).unwrap(),
        )
    };
    let made = "SELECT (SELECT count(*) FROM fedis.account_decisions)+(SELECT count(*) FROM fedis.login_freezes)
        +(SELECT count(*) FROM fedis.post_decisions)";
    let taken = async |db: &mut sqlx::PgConnection| -> (i64, i64) {
        let decisions = sqlx::query_scalar(made).fetch_one(&mut *db).await.unwrap();
        (
            decisions,
            count(db, "action IN ('account_action','post_action')").await,
        )
    };
    let person: i64 =
        sqlx::query_scalar("SELECT user_id FROM fedis.account_memberships WHERE account_id=$1")
            .bind(alice)
            .fetch_one(&mut db)
            .await
            .unwrap();
    let [post, second] = ["reported", "in a race"].map(|text| publish(1, text, ""));
    let case = report(json!({"account_id":alice.to_string(),"status_ids":[post]}));
    let other = report(json!({"account_id":bob.to_string()}));
    let profile = format!("/accounts/{alice}");
    let [status, second] = [post, second].map(|post| format!("/statuses/{post}"));

    let mut revision = 1;
    let freeze = json!({"type":"disable","user_id":person.to_string(),"report_id":case,
        "confirm_profiles":alice.to_string()});
    for (path, body) in [
        (&profile, json!({"type":"none","report_id":case})),
        (
            &profile,
            json!({"type":"silence","report_id":case,"text":"note"}),
        ),
        (&profile, json!({"type":"sensitive","report_id":case})),
        (
            &status,
            json!({"type":"mark_as_sensitive","report_id":case}),
        ),
        (&status, json!({"type":"delete","report_id":case})),
        (&profile, freeze.clone()),
        (&profile, json!({"type":"suspend","report_id":case})),
    ] {
        let before = taken(&mut db).await;
        let now = revision.to_string();
        let wrong = |change: fn(&mut Value)| {
            let mut body = body.clone();
            change(&mut body);
            body
        };
        // Nothing happens for another state, another case or without one.
        assert_eq!(send(path, &body, CAROL, "999").0, 409, "{body}");
        for odd in ["0", "x", "1\r\nX-Report-Revision: 1"] {
            assert_eq!(send(path, &body, CAROL, odd).0, 400, "{body}");
        }
        let lost = wrong(|body| body["report_id"] = json!("999999"));
        assert_eq!(send(path, &lost, CAROL, &now).0, 404, "{body}");
        let mut theirs = body.clone();
        theirs["report_id"] = json!(other);
        assert_eq!(send(path, &theirs, CAROL, "1").0, 404, "{body}");
        let none = wrong(|body| drop(body.as_object_mut().unwrap().remove("report_id")));
        assert_eq!(send(path, &none, CAROL, &now).0, 422, "{body}");
        assert_eq!(taken(&mut db).await, before);
        assert_eq!(show(&case, CAROL)["revision"], revision);

        // Whoever clicks twice or repeats after a lost answer decides once.
        let answers: Vec<_> = std::thread::scope(|scope| {
            let sent: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| send(path, &body, CAROL, &now)))
                .collect();
            sent.into_iter().map(|one| one.join().unwrap()).collect()
        });
        revision += 1;
        assert_eq!(answers[0].0, 200, "{body} {answers:?}");
        assert_eq!(answers[0].1["revision"], revision, "{body}");
        assert!(answers.iter().all(|one| one == &answers[0]), "{answers:?}");
        assert_eq!(taken(&mut db).await, (before.0 + 1, before.1 + 1), "{body}");
        assert_eq!(show(&case, CAROL)["revision"], revision);
        // Another note or another person makes another decision.
        let noted = wrong(|body| body["text"] = json!("another"));
        let code = if body["type"] == "disable" { 404 } else { 409 };
        assert_eq!(send(path, &noted, CAROL, &now).0, code, "{body}");
        assert_eq!(send(path, &body, DORA, &now).0, code, "{body}");
        assert_eq!(taken(&mut db).await.0, before.0 + 1);
    }

    // The answer is gone once the decision has been lifted.
    let sent = json!({"type":"suspend","report_id":case});
    let now = (revision - 1).to_string();
    assert_eq!(send(&profile, &sent, CAROL, &now).0, 200);
    for command in ["unsuspend", "enable"] {
        let path = format!("/api/v1/admin/accounts/{alice}/{command}");
        assert_eq!(act(&path, "", "", CAROL).0, 200);
    }
    assert_eq!(send(&profile, &sent, CAROL, &now).0, 409);
    let before = (revision - 2).to_string();
    assert_eq!(send(&profile, &freeze, CAROL, &before).0, 409);
    let mut question = freeze.clone();
    question.as_object_mut().unwrap().remove("confirm_profiles");
    assert_eq!(send(&profile, &question, CAROL, &before).0, 409);
    let answer = send(&profile, &question, CAROL, &revision.to_string());
    assert_eq!(
        (answer.0, &answer.1["profiles"]),
        (200, &json!([alice.to_string()]))
    );
    assert_eq!(show(&case, CAROL)["revision"], revision);

    // Of two people at the same state one decides.
    let limit = json!({"type":"silence","report_id":case});
    let before = taken(&mut db).await.0;
    for _ in 0..4 {
        let now = revision.to_string();
        let mut codes: Vec<_> = std::thread::scope(|scope| {
            let (send, profile, limit, now) = (&send, &profile, &limit, &now);
            [CAROL, DORA]
                .map(|key| scope.spawn(move || send(profile, limit, key, now).0))
                .map(|one| one.join().unwrap())
                .into()
        });
        codes.sort_unstable();
        assert_eq!(codes, [200, 409]);
        revision += 1;
    }
    assert_eq!(taken(&mut db).await.0, before + 4);

    // A colleague closes the case while the decision is on its way.
    let mut held = <sqlx::PgConnection as sqlx::Connection>::connect_with(&cluster.primary())
        .await
        .unwrap();
    let before = taken(&mut db).await;
    for (path, body) in [
        (&profile, &limit),
        (&second, &json!({"type":"delete","report_id":case})),
        (&profile, &freeze),
    ] {
        let now = revision.to_string();
        for step in ["resolve", "reopen"] {
            let mut tx = sqlx::Connection::begin(&mut held).await.unwrap();
            let close = format!(
                "SELECT code FROM fedis.review_report(sha256(convert_to('{CAROL:064x}','UTF8')),{case},'{step}',NULL,NULL)"
            );
            let done: i32 = sqlx::query_scalar(sqlx::AssertSqlSafe(close))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(done, 200);
            let found = std::thread::scope(|scope| {
                let waiting = scope.spawn(|| send(path, body, DORA, &now).0);
                std::thread::sleep(Duration::from_millis(200));
                assert!(!waiting.is_finished(), "{body}");
                tokio::task::block_in_place(|| {
                    tokio::runtime::Handle::current()
                        .block_on(tx.commit())
                        .unwrap();
                });
                waiting.join().unwrap()
            });
            assert_eq!(found, 409, "{step} {body}");
            revision += 1;
        }
    }
    assert_eq!(taken(&mut db).await, before);

    // Clients without a revision keep working. Theirs is a change of the case as well.
    let (code, answer) = send(&profile, &limit, DORA, "");
    assert_eq!((code, answer.as_object().unwrap().len()), (200, 1));
    assert_eq!(send(&profile, &limit, CAROL, &revision.to_string()).0, 409);
    assert_eq!(show(&case, CAROL)["revision"], revision + 1);
    // Whoever has no right to it learns nothing about the state.
    appoint(&mut db, bob, &[("moderate_account", bob)]).await;
    grant(&mut db, bob, 13, "admin:read").await;
    scopes(&mut db, 13, "admin:write").await;
    assert_eq!(send(&profile, &limit, 13, "1").0, 404);
}

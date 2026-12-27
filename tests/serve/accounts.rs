//! Accounts as staff see them: the reference's entity and filters, one account
//! with its decisions and logins, and the end of restrictions. Expected values
//! without a comment come from Mastodon v5.0.4.
use super::{
    cases::{ACCOUNT, CAROL, DORA, appoint, count, keys, sorted, staff},
    mutes::publish,
    relationships::{act, link, scopes, sql},
    *,
};
use serde_json::{Value, json};
use sqlx::Connection;

const FIRST: &str = "/api/v1/admin/accounts";
const SECOND: &str = "/api/v2/admin/accounts";
const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";

fn show(id: i64, key: u8) -> Value {
    feed(&format!("{FIRST}/{id}"), key, 200).1
}

fn lift(id: i64, command: &str, key: u8) -> (u16, Value) {
    act(&format!("{FIRST}/{id}/{command}"), "", "", key)
}

fn action(id: i64, body: Value, key: u8) -> (u16, Value) {
    act(
        &format!("{FIRST}/{id}/action"),
        JSON,
        &body.to_string(),
        key,
    )
}

fn decide(id: i64, body: Value, key: u8) -> i64 {
    let (code, answer) = action(id, body, key);
    assert_eq!(code, 200, "{answer}");
    answer["id"].as_str().unwrap().parse().unwrap()
}

/// All IDs behind the links, newest first
fn follow(path: &str, newer: bool) -> Vec<i64> {
    let mut seen = vec![];
    let mut next = format!("{path}{}", if newer { "&min_id=0" } else { "" });
    let rel = if newer { "prev" } else { "next" };
    loop {
        let (headers, page) = feed(&next, CAROL, 200);
        let mut page = page.as_array().unwrap().clone();
        if newer {
            page.reverse();
        }
        seen.extend(
            page.iter()
                .map(|entry| -> i64 { entry["id"].as_str().unwrap().parse().unwrap() }),
        );
        if !headers.contains(&format!("rel=\"{rel}\"")) {
            break;
        }
        next = link(&headers, rel);
    }
    if newer {
        seen.reverse();
    }
    seen
}

/// The app of the bearers may use narrow scopes as well.
async fn narrow(db: &mut sqlx::PgConnection) {
    sql(
        db,
        "UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:read:accounts','admin:write:accounts',
             'admin:read:reports'] WHERE id>0",
    )
    .await;
}

async fn number(db: &mut sqlx::PgConnection, query: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(query.to_owned()))
        .fetch_one(db)
        .await
        .unwrap()
}

async fn person(db: &mut sqlx::PgConnection, name: &str) -> i64 {
    number(
        db,
        &format!("SELECT id FROM fedis.users WHERE email='{name}@one.test'"),
    )
    .await
}

async fn state(db: &mut sqlx::PgConnection, name: &str) -> String {
    sqlx::query_scalar("SELECT state FROM fedis.users WHERE email=$1||'@one.test'")
        .bind(name)
        .fetch_one(db)
        .await
        .unwrap()
}

/// Another local person
async fn join(db: &mut sqlx::PgConnection, name: &str) -> i64 {
    sql(
        db,
        &format!(
            "SELECT fedis.provision_owner('{name}@one.test','{name}',sha256('{name}'));
             UPDATE fedis.users SET state='active', handoff_digest=NULL, handoff_expires_at=NULL
             WHERE email='{name}@one.test'"
        ),
    )
    .await;
    number(
        db,
        &format!("SELECT id FROM fedis.accounts WHERE username='{name}'"),
    )
    .await
}

async fn meet(db: &mut sqlx::PgConnection, name: &str, host: &str) -> i64 {
    number(
        db,
        &format!(
            "SELECT fedis.cache_actor('https://{host}/users/{name}','{name}','{host}','key{name}','pem',
             'https://{host}/users/{name}/inbox',NULL)"
        ),
    )
    .await
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn account_lists() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol, dora], [sam, _]) =
        staff(|[alice, sam]| vec![("moderate_account", alice), ("moderate_account", sam)]).await;
    let mut local = std::collections::HashMap::new();
    for name in ["erin", "finn", "gina", "hank", "ivan", "judy"] {
        local.insert(name, join(&mut db, name).await);
    }
    for (name, host) in [
        ("zed", "sub.far.test"),
        ("org", "other.test"),
        ("bad", "blocked.test"),
    ] {
        meet(&mut db, name, host).await;
    }
    sql(
        &mut db,
        &format!(
            "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
             SELECT a.id,1,d.kind,'' FROM (VALUES ('erin','silence'),('erin','silence'),('finn','sensitive'),
                 ('gina','suspend'),('judy','suspend'),('alice','none')) d(name,kind) JOIN fedis.accounts a ON a.username=d.name;
             UPDATE fedis.users SET state='disabled' WHERE email IN ('hank@one.test','judy@one.test','ivan@one.test');
             UPDATE fedis.accounts SET suspended=true, origin_suspended=true WHERE username='org';
             INSERT INTO fedis.domain_rules(domain,created_by,severity,reject_media,reject_reports,obfuscate,
                 private_comment,public_comment) VALUES ('far.test',1,'silence',false,false,false,'',''),
                 ('blocked.test',1,'suspend',false,false,false,'','');
             UPDATE fedis.accounts SET display_name='Ann Smith' WHERE id={alice};
             UPDATE fedis.accounts SET display_name='ann the second' WHERE id={bob};
             INSERT INTO fedis.remote_profiles(subject,handle,details,refreshed)
             VALUES ({sam},'sam@peer.test','{{\"display_name\":\"Annex\"}}',now())
             ON CONFLICT (subject) DO UPDATE SET details=excluded.details, refreshed=now()"
        ),
    )
    .await;
    let known: std::collections::HashMap<String, i64> =
        sqlx::query_as("SELECT username,id FROM fedis.accounts WHERE kind<>'instance'")
            .fetch_all(&mut db)
            .await
            .unwrap()
            .into_iter()
            .collect();
    let named = |names: &str| {
        let mut ids: Vec<_> = names.split_whitespace().map(|name| known[name]).collect();
        ids.sort_by(|a, b| b.cmp(a));
        ids
    };
    let ids = |page: &Value| -> Vec<i64> {
        let id = |entry: &Value| entry["id"].as_str().unwrap().parse().unwrap();
        page.as_array().unwrap().iter().map(id).collect()
    };

    let usual = "alice bob carol dora erin finn hank ivan";
    let everybody = "alice bob carol dora erin finn gina hank ivan judy sam pat zed org bad";
    let mut pages = 0;
    for (path, expected) in [
        (FIRST, usual),
        ("v1?local=true", usual),
        ("v1?foo=1&origin=remote", usual),
        ("v1?by_domain=&email=&ip=", usual),
        ("v1?active=true", usual),
        ("v1?remote=true", "sam pat zed"),
        ("v1?local=true&remote=true", "sam pat zed"),
        ("v1?by_domain=peer.test", "sam pat"),
        ("v1?by_domain=%20peer.test%20&remote=true", "sam pat"),
        ("v1?by_domain=one.test", ""),
        ("v1?by_domain=far.test", ""),
        ("v1?suspended=true", "gina judy"),
        ("v1?suspended=true&remote=true", "org bad"),
        ("v1?suspended=true&disabled=true", "gina judy"),
        ("v1?disabled=true&active=true", "hank ivan"),
        ("v1?silenced=true", "erin"),
        ("v1?silenced=true&disabled=true", "erin"),
        ("v1?silenced=true&remote=true", "zed"),
        ("v1?username=ali", "alice"),
        ("v1?username=@ALI", "alice"),
        ("v1?username=lice", ""),
        ("v1?username=sam@peer.test&remote=true", ""),
        ("v1?username=s&remote=true", "sam"),
        ("v1?display_name=ann", "alice bob"),
        ("v1?display_name=ANN%20", "alice bob"),
        ("v1?display_name=smith", ""),
        ("v1?staff=true", "carol dora"),
        ("v1?staff=true&remote=true", ""),
        ("v1?ip=nonsense", ""),
        // Differences: `false` is no and `sensitized` works. Nobody waits for an
        // approval, no email finds anybody, and `%` and `_` are ordinary characters.
        ("v1?remote=false&staff=false&suspended=0", usual),
        ("v1?sensitized=true", "finn"),
        ("v1?pending=true", ""),
        ("v1?email=alice", ""),
        ("v1?email=alice@one.test&suspended=true", ""),
        ("v1?ip=10.0.0.1", ""),
        ("v1?username=%25", ""),
        ("v1?username=_lice", ""),
        ("v1?by_domain=PEER.test", "sam pat"),
        (SECOND, everybody),
        ("v2?local=true&remote=true&order=active", everybody),
        ("v2?origin=&status=&invited_by=", everybody),
        (
            "v2?origin=local",
            "alice bob carol dora erin finn gina hank ivan judy",
        ),
        ("v2?origin=remote", "sam pat zed org bad"),
        (
            "v2?status=active",
            "alice bob carol dora erin finn hank ivan sam pat zed",
        ),
        ("v2?status=disabled", "hank ivan"),
        ("v2?status=sensitized", "finn"),
        ("v2?status=silenced", "erin zed"),
        ("v2?status=suspended", "gina judy org bad"),
        ("v2?status=suspended&origin=remote", "org bad"),
        ("v2?permissions=staff", "carol dora"),
        ("v2?permissions=other", everybody),
        ("v2?permissions=staff&origin=remote", ""),
        ("v2?username=a", "alice"),
        ("v2?display_name=ann", "alice bob sam"),
        ("v2?by_domain=peer.test&origin=local", "sam pat"),
        ("v2?by_domain=sub.far.test&status=active", "zed"),
        ("v2?invited_by=1", ""),
        ("v2?email=alice", ""),
        ("v2?role_ids[]=1", "carol"),
        ("v2?role_ids[]=1&role_ids[]=2", "carol dora"),
        ("v2?role_ids=2", "dora"),
        ("v2?role_ids[]=-99", ""),
        ("v2?role_ids[]=", ""),
        ("v2?status=pending", ""),
    ] {
        let path = path
            .replace("v1?", &format!("{FIRST}?"))
            .replace("v2?", &format!("{SECOND}?"));
        let (headers, page) = feed(&path, CAROL, 200);
        assert_eq!(ids(&page), named(expected), "{path}");
        assert_eq!(
            headers.contains("rel=\"prev\""),
            !expected.is_empty(),
            "{path}"
        );
        assert!(!headers.contains("rel=\"next\""), "{path}");
        // Nobody finds an email, a member or a decision in a list.
        let text = page.to_string();
        for secret in ["@one.test", "user_id", "decisions", "logins", "membership"] {
            assert!(!text.contains(secret), "{secret} in {path}");
        }
        for entry in page.as_array().unwrap() {
            assert_eq!(keys(entry), sorted(&[&ACCOUNT]));
            assert_eq!(
                (&entry["email"], &entry["ip"]),
                (&Value::Null, &Value::Null)
            );
            assert_eq!(entry["ips"], json!([]));
        }
        pages += 1;
    }
    assert_eq!(
        count(
            &mut db,
            "action='list_accounts' AND reason_code='inspection'"
        )
        .await,
        pages
    );
    // The trail knows who was found, but not which address somebody looked for.
    assert_eq!(
        count(&mut db, "strpos(new_state::text,'@one.test')>0").await,
        0
    );
    let last: String = sqlx::query_scalar(
        "SELECT new_state::text FROM fedis.audit_events WHERE new_state ? 'unsupported' AND new_state->>'status'='suspended'",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&last).unwrap(),
        json!({"origin":"local","status":"suspended","unsupported":["email"],"accounts":[]})
    );

    // A name that belonged to an earlier handle finds nobody.
    sql(
        &mut db,
        &format!("UPDATE fedis.remote_profiles SET handle='old@peer.test' WHERE subject={sam}"),
    )
    .await;
    let old = feed(&format!("{SECOND}?display_name=annex"), CAROL, 200).1;
    assert_eq!(old, json!([]));

    // Links keep the filters and lead through all pages in both directions.
    for path in [
        format!("{FIRST}?limit=3&username="),
        format!("{SECOND}?limit=2&status=active&origin=local"),
        format!("{SECOND}?limit=1&role_ids[]=1&role_ids[]=2"),
        format!("{SECOND}?limit=2&by_domain=peer.test"),
    ] {
        let whole: Vec<_> = ids(&feed(&path.replace("limit=", "limit=20"), CAROL, 200).1);
        for newer in [false, true] {
            let walked = follow(&path, newer);
            assert_eq!(walked, whole, "{path} {newer}");
        }
    }
    let (headers, page) = feed(&format!("{SECOND}?limit=2&foo=1&origin=local"), CAROL, 200);
    let [newest, oldest] = ids(&page)[..] else {
        panic!("{page}")
    };
    assert_eq!(
        link(&headers, "next"),
        format!("{SECOND}?origin=local&limit=2&max_id={oldest}")
    );
    assert_eq!(
        link(&headers, "prev"),
        format!("{SECOND}?origin=local&limit=2&min_id={newest}")
    );
    let (headers, page) = feed(&format!("{FIRST}?limit=500&min_id={alice}"), CAROL, 200);
    assert_eq!(ids(&page), named("bob carol dora erin finn hank ivan"));
    assert!(link(&headers, "prev").contains("limit=200"));
    let since = feed(&format!("{FIRST}?limit=1&since_id={alice}"), CAROL, 200).1;
    assert_eq!(ids(&since), named("ivan"));
    let first = feed(&format!("{FIRST}?limit=1&min_id=0"), CAROL, 200).1;
    assert_eq!(ids(&first), named("alice"));

    // One entry looks like the account alone.
    for id in [alice, sam, known["org"], known["erin"]] {
        let name = known.iter().find(|entry| *entry.1 == id).unwrap().0;
        let page = feed(&format!("{SECOND}?username={name}"), CAROL, 200).1;
        let mut alone = show(id, CAROL);
        for more in ["decisions", "logins", "last_decision"] {
            alone.as_object_mut().unwrap().remove(more).unwrap();
        }
        assert_eq!(page[0], alone);
    }

    // Dora sees her two accounts and nobody's role.
    for (path, expected) in [
        (FIRST, "alice"),
        (SECOND, "alice sam"),
        ("v1?remote=true", "sam"),
        ("v1?suspended=true", ""),
        ("v1?username=bob", ""),
        ("v1?staff=true", ""),
        ("v2?role_ids[]=1", ""),
    ] {
        let path = path
            .replace("v1?", &format!("{FIRST}?"))
            .replace("v2?", &format!("{SECOND}?"));
        assert_eq!(ids(&feed(&path, DORA, 200).1), named(expected), "{path}");
    }
    appoint(&mut db, alice, &[("read_audit", carol)]).await;
    let role =
        |key: u8| feed(&format!("{FIRST}?username=alice"), key, 200).1[0]["role"]["id"].clone();
    assert_eq!((role(CAROL), role(DORA)), (json!("2"), json!("-99")));
    let staff = |key: u8| ids(&feed(&format!("{FIRST}?staff=true"), key, 200).1);
    assert_eq!(
        (staff(CAROL), staff(DORA)),
        (named("alice carol dora"), vec![])
    );

    for query in [
        "limit=0",
        "limit=x",
        "max_id=x",
        "limit=2&limit=3",
        "username=a&username=b",
        "username=%00",
    ] {
        feed(&format!("{FIRST}?{query}"), CAROL, 400);
    }
    for query in ["origin=mars", "status=odd", "status=approved"] {
        feed(&format!("{SECOND}?{query}"), CAROL, 400);
    }
    // Neither another scope nor another appointment opens the list.
    narrow(&mut db).await;
    let events = count(&mut db, "true").await;
    for scope in ["admin:write:accounts", "admin:read:reports", "read"] {
        scopes(&mut db, CAROL, scope).await;
        for path in [FIRST, SECOND, &format!("{FIRST}/{alice}")] {
            feed(path, CAROL, 403);
        }
    }
    scopes(&mut db, CAROL, "admin:read:accounts").await;
    feed(FIRST, CAROL, 200);
    feed(&format!("{FIRST}/{alice}"), CAROL, 200);
    feed(FIRST, 2, 403);
    feed(FIRST, 0, 401);
    appoint(
        &mut db,
        dora,
        &[
            ("read_report", alice),
            ("warn", alice),
            ("moderate_post", alice),
        ],
    )
    .await;
    grant(&mut db, dora, 21, "admin:read").await;
    feed(FIRST, 21, 403);
    feed(&format!("{FIRST}/{alice}"), 21, 404);
    assert_eq!(count(&mut db, "true").await, events + 3);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn account_details() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol, dora], [sam, _]) = staff(|[alice, sam]| {
        vec![
            ("moderate_account", alice),
            ("moderate_account", sam),
            ("warn", alice),
        ]
    })
    .await;
    let report: Value = act(
        "/api/v1/reports",
        JSON,
        &json!({"account_id":alice.to_string()}).to_string(),
        2,
    )
    .1;
    let case = report["id"].as_str().unwrap();
    let post = publish(1, "loud", "");
    // Alice also writes for Bob's profile.
    let (one, two) = (person(&mut db, "alice").await, person(&mut db, "bob").await);
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({bob},{one},'editor')")).await;

    let warned = decide(
        alice,
        json!({"type":"none","text":"be kind","report_id":case}),
        DORA,
    );
    let limited = decide(alice, json!({"type":"silence"}), CAROL);
    let again = decide(alice, json!({"type":"silence","text":"twice"}), DORA);
    let (code, removed) = act(
        &format!("/api/v1/admin/statuses/{post}/action"),
        JSON,
        &json!({"type":"delete"}).to_string(),
        CAROL,
    );
    assert_eq!(code, 200, "{removed}");
    decide(
        alice,
        json!({"type":"reverse","decision_id":limited.to_string()}),
        DORA,
    );

    let seen = show(alice, CAROL);
    assert_eq!(
        keys(&seen),
        sorted(&[&ACCOUNT, &["decisions", "last_decision", "logins"]])
    );
    assert_eq!(
        (&seen["silenced"], &seen["disabled"], &seen["domain"]),
        (&json!(true), &json!(false), &Value::Null)
    );
    let row = |entry: &Value| {
        [
            "id",
            "type",
            "text",
            "report_id",
            "status_id",
            "user_id",
            "decided_by_self",
        ]
        .map(|field| entry[field].clone())
    };
    let decisions = seen["decisions"].as_array().unwrap();
    assert_eq!(
        decisions.iter().map(row).collect::<Vec<_>>(),
        [
            [
                removed["id"].clone(),
                json!("delete"),
                json!(""),
                Value::Null,
                json!(post),
                Value::Null,
                json!(true)
            ],
            [
                json!(again.to_string()),
                json!("silence"),
                json!("twice"),
                Value::Null,
                Value::Null,
                Value::Null,
                json!(false)
            ],
            [
                json!(limited.to_string()),
                json!("silence"),
                json!(""),
                Value::Null,
                Value::Null,
                Value::Null,
                json!(true)
            ],
            [
                json!(warned.to_string()),
                json!("none"),
                json!("be kind"),
                json!(case),
                Value::Null,
                Value::Null,
                json!(false)
            ],
        ]
    );
    let lifted: Vec<_> = decisions
        .iter()
        .map(|d| d["lifted_at"].is_string())
        .collect();
    assert_eq!(lifted, [false, false, true, false]);
    assert_eq!(decisions[2]["created_at"].as_str().unwrap().len(), 24);
    assert_eq!(
        seen["logins"],
        json!([{"user_id":one.to_string(),"role":"owner","state":"active","frozen":false}])
    );
    // Neither an email nor a colleague is named.
    let text = seen.to_string();
    for secret in ["@one.test", "dora", "carol", "actor", "membership"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }

    // Dora may not decide about posts and does not hear about this one.
    let hers = show(alice, DORA);
    assert_eq!(hers["decisions"].as_array().unwrap().len(), 3);
    assert_eq!(hers["decisions"][0]["decided_by_self"], true);
    assert_eq!(hers["logins"], seen["logins"]);
    for id in [bob, carol, dora, 7] {
        feed(&format!("{FIRST}/{id}"), DORA, 404);
    }
    feed(&format!("{FIRST}/word"), CAROL, 404);
    let instance = number(
        &mut db,
        "SELECT count(*) FROM fedis.accounts WHERE kind='instance'",
    )
    .await;
    if instance > 0 {
        let id = number(
            &mut db,
            "SELECT id FROM fedis.accounts WHERE kind='instance'",
        )
        .await;
        feed(&format!("{FIRST}/{id}"), CAROL, 404);
    }
    let reads =
        "action='read_account' AND actor_user_id=target_user_id AND reason_code='inspection'";
    assert_eq!(count(&mut db, reads).await, 2);
    assert_eq!(
        count(
            &mut db,
            &format!("{reads} AND new_state='{{\"target\":{alice}}}'")
        )
        .await,
        2
    );

    // Everybody who can act for a shared profile, with a frozen login
    decide(
        alice,
        json!({"type":"disable","user_id":one.to_string(),"confirm_profiles":format!("{alice},{bob}")}),
        CAROL,
    );
    let shared = show(bob, CAROL);
    assert_eq!(
        shared["logins"],
        json!([{"user_id":two.to_string(),"role":"owner","state":"active","frozen":false},
               {"user_id":one.to_string(),"role":"editor","state":"disabled","frozen":true}])
    );
    // The freeze was a decision about Alice and may have a case of hers.
    assert_eq!(
        (&shared["disabled"], &shared["decisions"]),
        (&json!(false), &json!([]))
    );
    let frozen = show(alice, CAROL);
    assert_eq!(
        (&frozen["disabled"], &frozen["decisions"][0]["type"]),
        (&json!(true), &json!("disable"))
    );
    assert_eq!(frozen["decisions"][0]["user_id"], one.to_string());

    // A remote profile has no logins, and a suspended one keeps only its handle.
    sql(
        &mut db,
        &format!("UPDATE fedis.accounts SET display_name='Loud' WHERE id={bob}"),
    )
    .await;
    decide(sam, json!({"type":"suspend"}), DORA);
    decide(bob, json!({"type":"suspend"}), CAROL);
    let far = show(sam, DORA);
    assert_eq!(
        (&far["domain"], &far["suspended"], &far["logins"]),
        (&json!("peer.test"), &json!(true), &json!([]))
    );
    for field in [
        "email",
        "ip",
        "confirmed",
        "disabled",
        "approved",
        "locale",
        "role",
    ] {
        assert_eq!(far[field], Value::Null, "{field}");
    }
    let near = show(bob, CAROL);
    assert_eq!(
        (&near["suspended"], &near["account"]["display_name"]),
        (&json!(true), &json!(""))
    );

    // A decision that holds is not pushed out by a hundred later ones.
    sql(&mut db, &format!(
        "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason,reversed_by,reversed_at)
         SELECT {alice},{one},'none','',{one},now() FROM generate_series(1,120)")).await;
    let long = show(alice, CAROL);
    let long = long["decisions"].as_array().unwrap();
    assert_eq!(long.len(), 100);
    assert_eq!(long.iter().filter(|d| d["lifted_at"].is_null()).count(), 4);
    assert_eq!(long[99]["id"], warned.to_string());
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn lift_restrictions() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _, _], [sam, pat]) =
        staff(|[alice, sam]| vec![("moderate_account", alice), ("moderate_account", sam)]).await;
    let lifted =
        "action='reverse_action' AND old_state->>'active'='true' AND new_state->>'active'='false'";

    // Two people have decided the same. One lifts both and names each in the trail.
    // What holds for somebody else stays.
    decide(pat, json!({"type":"silence"}), CAROL);
    let mut total = 0;
    for (kind, command, field) in [
        ("silence", "unsilence", "silenced"),
        ("sensitive", "unsensitive", "sensitized"),
    ] {
        let two = [CAROL, DORA].map(|key| decide(alice, json!({"type":kind}), key));
        assert_eq!(show(alice, CAROL)[field], true);
        let (code, answer) = lift(alice, command, DORA);
        assert_eq!((code, &answer[field]), (200, &json!(false)), "{answer}");
        assert_eq!(keys(&answer), sorted(&[&ACCOUNT]));
        total += 2;
        assert_eq!(count(&mut db, lifted).await, total);
        for id in two {
            assert_eq!(
                count(
                    &mut db,
                    &format!(
                        "{lifted} AND new_state->>'type'='{kind}' AND new_state->>'decision'='{id}'"
                    )
                )
                .await,
                1
            );
        }
        // Once more is fine and leaves only the look at the account.
        let reads = count(&mut db, "action='read_account'").await;
        let (code, same) = lift(alice, command, CAROL);
        assert_eq!((code, &same["account"]), (200, &answer["account"]));
        assert_eq!(count(&mut db, lifted).await, total);
        assert_eq!(count(&mut db, "action='read_account'").await, reads + 1);
    }
    assert!(feed(&format!("/api/v1/accounts/{alice}"), 2, 200).1["limited"].is_null());

    // Only what staff here have suspended comes back, and no app does.
    for (id, code) in [(alice, 403), (sam, 403)] {
        assert_eq!(lift(id, "unsuspend", CAROL).0, code);
    }
    for key in [CAROL, DORA] {
        decide(alice, json!({"type":"suspend"}), key);
    }
    feed(&format!("/api/v1/accounts/{alice}"), 2, 404);
    let updates = "SELECT count(*) FROM fedis.actor_updates WHERE NOT suspended";
    assert_eq!(number(&mut db, updates).await, 0);
    // Two at the same time. One of them comes too late.
    let mut codes = std::thread::scope(|s| {
        [CAROL, DORA]
            .map(|key| s.spawn(move || lift(alice, "unsuspend", key).0))
            .map(|t| t.join().unwrap())
    });
    codes.sort();
    assert_eq!(codes, [200, 403]);
    assert_eq!(count(&mut db, lifted).await, total + 2);
    assert_eq!(number(&mut db, updates).await, 1);
    assert_eq!(
        feed(&format!("/api/v1/accounts/{alice}"), 2, 200).1["id"],
        alice.to_string()
    );
    feed("/api/v1/timelines/home", 1, 401);

    // The restriction by its own server or by a rule stays.
    decide(sam, json!({"type":"suspend"}), CAROL);
    decide(sam, json!({"type":"silence"}), CAROL);
    sql(&mut db, &format!(
        "UPDATE fedis.accounts SET origin_suspended=true WHERE id={sam};
         INSERT INTO fedis.domain_rules(domain,created_by,severity,reject_media,reject_reports,obfuscate,private_comment,public_comment)
         VALUES ('peer.test',1,'silence',false,false,false,'','')")).await;
    let (code, answer) = lift(sam, "unsuspend", DORA);
    assert_eq!((code, &answer["suspended"]), (200, &json!(true)));
    let holding = || {
        let seen = show(sam, DORA);
        let decisions = seen["decisions"].as_array().unwrap();
        decisions
            .iter()
            .filter(|d| d["lifted_at"].is_null())
            .count()
    };
    assert_eq!(holding(), 1);
    assert_eq!(lift(sam, "unsuspend", DORA).0, 403);
    let (code, answer) = lift(sam, "unsilence", DORA);
    assert_eq!((code, &answer["silenced"]), (200, &json!(true)));
    assert_eq!(holding(), 0);
    assert_eq!(show(pat, CAROL)["decisions"][0]["lifted_at"], Value::Null);

    // A login belongs to nobody elsewhere.
    assert_eq!(lift(sam, "enable", CAROL).0, 403);
    for (id, command, key, code) in [
        (bob, "unsilence", DORA, 404),
        (pat, "unsilence", DORA, 404),
        (7, "enable", CAROL, 404),
        (alice, "approve", CAROL, 404),
        (alice, "reject", CAROL, 404),
        (alice, "unsilence", 2, 403),
    ] {
        assert_eq!(lift(id, command, key).0, code, "{id} {command}");
    }
    // Without its audit event nothing changes.
    decide(alice, json!({"type":"silence"}), CAROL);
    let before = show(alice, CAROL)["decisions"].clone();
    sql(
        &mut db,
        "CREATE FUNCTION public.refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE 'full'; END $$;
         CREATE TRIGGER refuse BEFORE INSERT ON fedis.audit_events FOR EACH ROW EXECUTE FUNCTION public.refuse()",
    )
    .await;
    assert_eq!(lift(alice, "unsilence", CAROL).0, 503);
    for path in [FIRST, &format!("{FIRST}/{alice}")] {
        feed(path, CAROL, 503);
    }
    sql(&mut db, "DROP TRIGGER refuse ON fedis.audit_events").await;
    assert_eq!(show(alice, CAROL)["decisions"], before);
    narrow(&mut db).await;
    scopes(&mut db, CAROL, "admin:read").await;
    assert_eq!(lift(alice, "unsilence", CAROL).0, 403);
    scopes(&mut db, CAROL, "admin:write:accounts").await;
    assert_eq!(lift(alice, "unsilence", CAROL).0, 200);
}

/// A worker holds the profile of the reviewer and then writes an alert from the
/// subject, or needs the subject as well because it comes later.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn decisions_beside_workers() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, _, carol, dora], _) =
        staff(|[alice, _]| vec![("moderate_account", alice)]).await;
    let mut worker = sqlx::PgConnection::connect_with(&cluster.primary().username("postgres"))
        .await
        .unwrap();
    assert!(alice < carol && carol < dora);
    for subject in [alice, dora] {
        let decision = decide(subject, json!({"type":"sensitive"}), CAROL);
        sql(
            &mut db,
            &format!("UPDATE fedis.appeals SET appellant=1, message='please', submitted_at=now() WHERE decision={decision}"),
        )
        .await;
        let requests = [
            (format!("{FIRST}/{subject}/action"), r#"{"type":"silence"}"#),
            (format!("{FIRST}/{subject}/unsilence"), "{}"),
            (
                format!("/api/v1/admin/appeals/{decision}"),
                r#"{"action":"approve"}"#,
            ),
        ];
        for (path, body) in requests {
            sql(
                &mut worker,
                &format!("BEGIN; SELECT FROM fedis.accounts WHERE id={carol} FOR NO KEY UPDATE"),
            )
            .await;
            let request = std::thread::spawn({
                let path = path.clone();
                move || act(&path, JSON, body, CAROL)
            });
            wait_for_runtime_lock(&mut db).await;
            let lock = if subject < carol {
                "KEY SHARE"
            } else {
                "NO KEY UPDATE"
            };
            sql(
                &mut worker,
                &format!("SELECT FROM fedis.accounts WHERE id={subject} FOR {lock} NOWAIT; COMMIT"),
            )
            .await;
            let (code, answer) = request.join().unwrap();
            assert_eq!(code, 200, "{path} {answer}");
        }
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn enable_logins() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _, dora], _) =
        staff(|[alice, _]| vec![("moderate_account", alice)]).await;
    let one = person(&mut db, "alice").await;
    let freeze = |id: i64, profiles: &str, key: u8| {
        decide(
            id,
            json!({"type":"disable","user_id":one.to_string(),"confirm_profiles":profiles}),
            key,
        )
    };
    feed("/api/v1/timelines/home", 1, 200);
    freeze(alice, &alice.to_string(), CAROL);
    assert_eq!(show(alice, DORA)["disabled"], true);
    let (code, answer) = lift(alice, "enable", DORA);
    assert_eq!(
        (code, &answer["disabled"]),
        (200, &json!(false)),
        "{answer}"
    );
    assert_eq!(state(&mut db, "alice").await, "active");
    // Sessions and apps do not come back.
    feed("/api/v1/timelines/home", 1, 401);
    let event: String = sqlx::query_scalar(
        "SELECT jsonb_build_array(old_state-'decision',new_state-'decision',target_user_id)::text FROM fedis.audit_events WHERE action='reverse_action'",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&event).unwrap(),
        json!([{"target":alice,"type":"disable","active":true,"state":"disabled"},
               {"target":alice,"type":"disable","active":false,"state":"active"}, one])
    );
    assert_eq!(lift(alice, "enable", DORA).0, 200);

    // Alice also writes for Bob's profile. Dora has no say there, so she can neither
    // freeze nor free this login. Carol frees it through either profile.
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({bob},{one},'editor')")).await;
    let both = format!("{alice},{bob}");
    freeze(alice, &both, CAROL);
    let events = count(&mut db, "true").await;
    assert_eq!(lift(alice, "enable", DORA).0, 403);
    assert_eq!(
        (
            state(&mut db, "alice").await.as_str(),
            count(&mut db, "true").await
        ),
        ("disabled", events)
    );
    assert_eq!(lift(bob, "enable", CAROL).0, 200);
    assert_eq!(state(&mut db, "alice").await, "active");

    // An operator has the last word, also about a login that staff had frozen.
    freeze(alice, &both, CAROL);
    sql(&mut db, &format!("SELECT fedis.disable_user({one})")).await;
    assert!(
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            "SELECT fedis.disable_user({one})"
        )))
        .execute(&mut db)
        .await
        .is_err()
    );
    let (code, answer) = lift(alice, "enable", CAROL);
    assert_eq!((code, &answer["disabled"]), (200, &json!(true)));
    assert_eq!(state(&mut db, "alice").await, "disabled");
    let seen = show(alice, CAROL);
    assert_eq!(
        seen["logins"],
        json!([{"user_id":one.to_string(),"role":"owner","state":"disabled","frozen":false}])
    );
    assert!(seen["decisions"][0]["lifted_at"].is_string());

    // A login that had never been confirmed is not confirmed by this.
    sql(
        &mut db,
        &format!("UPDATE fedis.users SET state='pending' WHERE id={one}"),
    )
    .await;
    let old = freeze(alice, &both, CAROL);
    assert_eq!(lift(alice, "enable", CAROL).0, 200);
    assert_eq!(state(&mut db, "alice").await, "pending");

    // Approving an appeal frees a login only from the decision that it is about.
    let appeal = |id: i64| {
        act(
            &format!("/api/v1/admin/appeals/{id}"),
            JSON,
            r#"{"action":"approve"}"#,
            CAROL,
        )
        .0
    };
    sql(
        &mut db,
        &format!("UPDATE fedis.users SET state='active' WHERE id={one}"),
    )
    .await;
    let new = freeze(alice, &both, CAROL);
    sql(&mut db, &format!("UPDATE fedis.appeals SET appellant={one}, message='please', submitted_at=now() WHERE decision IN ({old},{new})")).await;
    assert_eq!(appeal(old), 200);
    assert_eq!(state(&mut db, "alice").await, "disabled");
    assert_eq!(appeal(new), 200);
    assert_eq!(state(&mut db, "alice").await, "active");
    assert!(show(alice, CAROL)["decisions"][0]["lifted_at"].is_string());
    assert_eq!(
        number(
            &mut db,
            "SELECT count(*) FROM fedis.login_freezes WHERE ended_at IS NULL"
        )
        .await,
        0
    );

    // Somebody who has left the team meanwhile is still free after this.
    let gone = decide(
        bob,
        json!({"type":"disable","user_id":one.to_string(),"confirm_profiles":both}),
        CAROL,
    );
    let leave =
        format!("DELETE FROM fedis.account_memberships WHERE account_id={bob} AND user_id={one}");
    sql(&mut db, &leave).await;
    assert_eq!(show(bob, CAROL)["decisions"][0]["id"], gone.to_string());
    assert_eq!(lift(bob, "enable", CAROL).0, 200);
    assert!(show(bob, CAROL)["decisions"][0]["lifted_at"].is_string());
    assert_eq!(state(&mut db, "alice").await, "active");
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({bob},{one},'editor')")).await;

    // Two frozen members of one profile, and one of them by an operator
    let two = person(&mut db, "bob").await;
    freeze(alice, &both, CAROL);
    sql(&mut db, &format!("SELECT fedis.disable_user({two})")).await;
    assert_eq!(show(bob, CAROL)["disabled"], true);
    assert_eq!(lift(bob, "enable", CAROL).1["disabled"], false);
    assert_eq!(
        (
            state(&mut db, "alice").await.as_str(),
            state(&mut db, "bob").await.as_str()
        ),
        ("active", "disabled")
    );
    assert_ne!(dora, 0);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn reference_actions() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol, _], [sam, _]) =
        staff(|[alice, _]| vec![("moderate_account", alice)]).await;
    let one = person(&mut db, "alice").await;
    let case = act(
        "/api/v1/reports",
        JSON,
        &json!({"account_id":alice.to_string()}).to_string(),
        2,
    )
    .1;
    // Everything that the reference documents, empty or not
    for body in [
        json!({"type":"none","report_id":case["id"],"text":"hi","send_email_notification":true}),
        json!({"type":"silence","warning_preset_id":"","report_id":"","send_email_notification":"false"}),
        json!({"type":"silence","warning_preset_id":null,"report_id":null,"text":null,"send_email_notification":false}),
    ] {
        decide(alice, body, CAROL);
    }
    let form = |body: &str| act(&format!("{FIRST}/{alice}/action"), FORM, body, CAROL);
    assert_eq!(
        form("type=sensitive&send_email_notification=0&warning_preset_id=&report_id=&text=").0,
        200
    );
    // Even without the email the owners read about it in their appeal inbox.
    assert_eq!(
        number(&mut db, "SELECT count(*) FROM fedis.decision_inbox").await,
        4
    );

    let decisions = "SELECT (SELECT count(*) FROM fedis.account_decisions)+(SELECT count(*) FROM fedis.login_freezes)";
    let before = number(&mut db, decisions).await;
    for (body, code) in [
        (json!({}), 422),
        (json!({"type":null}), 422),
        (json!({"type":"odd"}), 422),
        (json!({"type":"silence","report_id":"999"}), 404),
        // Fedis has no presets, so none is ever found.
        (json!({"type":"silence","warning_preset_id":"999"}), 404),
        // Stricter than the reference: nothing happens with a field that nobody knows.
        (json!({"type":"silence","surprise":1}), 422),
        (json!({"type":"silence","text":"x".repeat(1001)}), 422),
        (json!({"type":"disable","user_id":""}), 422),
        (
            json!({"type":"disable","confirm_profiles":alice.to_string()}),
            422,
        ),
        (json!({"type":"disable","decision_id":"1"}), 422),
        (json!({"type":"disable","surprise":1}), 422),
    ] {
        let (found, answer) = action(alice, body.clone(), CAROL);
        assert_eq!(found, code, "{body} {answer}");
    }
    assert_eq!(form("type=silence&type=none").0, 422);
    assert_eq!(form("type=silence&surprise=1").0, 422);
    let post = publish(1, "text", "");
    for more in [
        json!({"send_email_notification":true}),
        json!({"warning_preset_id":"1"}),
    ] {
        let mut body = json!({"type":"delete"});
        body.as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        assert_eq!(
            act(
                &format!("/api/v1/admin/statuses/{post}/action"),
                JSON,
                &body.to_string(),
                CAROL
            )
            .0,
            422
        );
    }

    // `disable` alone works only where there is no doubt about the login: with
    // one member who has no other profile.
    assert_eq!(action(sam, json!({"type":"disable"}), CAROL).0, 422);
    assert_eq!(action(bob, json!({"type":"disable"}), DORA).0, 404);
    let helper = person(&mut db, "dora").await;
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({alice},{helper},'editor')")).await;
    assert_eq!(action(alice, json!({"type":"disable"}), CAROL).0, 422);
    sql(
        &mut db,
        &format!(
            "DELETE FROM fedis.account_memberships WHERE account_id={alice} AND user_id={helper}"
        ),
    )
    .await;
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({bob},{one},'editor')")).await;
    for id in [alice, bob] {
        assert_eq!(action(id, json!({"type":"disable"}), CAROL).0, 422);
    }
    assert_eq!(number(&mut db, decisions).await, before);
    assert_eq!(
        (
            state(&mut db, "alice").await.as_str(),
            state(&mut db, "bob").await.as_str()
        ),
        ("active", "active")
    );
    sql(
        &mut db,
        &format!("DELETE FROM fedis.account_memberships WHERE account_id={bob} AND user_id={one}"),
    )
    .await;
    let id = decide(
        alice,
        json!({"type":"disable","text":"gone","send_email_notification":false}),
        DORA,
    );
    assert_eq!(state(&mut db, "alice").await, "disabled");
    let last = show(alice, CAROL)["decisions"][0].clone();
    assert_eq!(
        (&last["id"], &last["type"], &last["text"], &last["user_id"]),
        (
            &json!(id.to_string()),
            &json!("disable"),
            &json!("gone"),
            &json!(one.to_string())
        )
    );
    assert_eq!(count(&mut db, &format!("action='account_action' AND target_user_id={one} AND new_state->'profiles'='[{alice}]'")).await, 1);
    // As with a named login, there is nothing left to freeze.
    assert_eq!(action(alice, json!({"type":"disable"}), CAROL).0, 404);
    assert_eq!(lift(alice, "enable", CAROL).1["disabled"], false);

    // An app can ask for just this scope.
    let app = register(
        JSON,
        r#"{"client_name":"desk","redirect_uris":"https://a.test/end","scopes":"admin:read:accounts admin:write:accounts"}"#,
        200,
    );
    assert_eq!(
        app["scopes"],
        json!(["admin:read:accounts", "admin:write:accounts"])
    );
    assert_ne!(carol, 0);
}

fn ordered(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids
}

/// One word finds people by handle and by any word of their name.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn find_people() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol, dora], _) =
        staff(|[alice, _]| vec![("moderate_account", alice)]).await;
    let far = meet(&mut db, "smithers", "far.test").await;
    let near = meet(&mut db, "jones", "near.test").await;
    let ruled = meet(&mut db, "quiet", "ruled.test").await;
    sql(
        &mut db,
        &format!(
            "UPDATE fedis.accounts SET display_name='Ann-Marie Smith 100%' WHERE id={alice};
             UPDATE fedis.accounts SET display_name='Ärger' WHERE id={bob};
             INSERT INTO fedis.domain_rules(domain,created_by,severity,reject_media,reject_reports,obfuscate,private_comment,public_comment)
             VALUES ('ruled.test',1,'silence',false,false,false,'','')"
        ),
    )
    .await;
    let find = |query: &str, key: u8| {
        let (_, page) = feed(&format!("{SECOND}?{query}"), key, 200);
        ordered(
            page.as_array()
                .unwrap()
                .iter()
                .map(|one| -> i64 { one["id"].as_str().unwrap().parse().unwrap() })
                .collect(),
        )
    };
    for (query, expected) in [
        ("q=SMITH", vec![alice, far]),
        ("q=ann-marie+smith", vec![alice]),
        ("q=marie", vec![]),
        ("q=mith", vec![]),
        ("q=100%25", vec![alice]),
        ("q=1_0", vec![]),
        ("q=%C3%84RGER", vec![bob]),
        ("q=smith&origin=remote", vec![far]),
        ("q=smith&by_domain=far.test", vec![far]),
        ("q=smith&by_domain=near.test", vec![]),
        ("q=smith&username=ali", vec![alice]),
        ("q=+&by_domain=near.test", vec![near]),
        ("status=restricted", vec![ruled]),
        ("status=restricted&origin=local", vec![]),
    ] {
        assert_eq!(find(query, CAROL), ordered(expected), "{query}");
    }
    // The first version belongs to the reference and doesn't know either of them.
    let (_, page) = feed(&format!("{FIRST}?q=smith&restricted=true"), CAROL, 200);
    assert_eq!(page.as_array().unwrap().len(), 4);
    feed(&format!("{SECOND}?q=a&q=b"), CAROL, 400);
    feed(&format!("{SECOND}?status=limited"), CAROL, 400);
    // Scoped staff find nobody else, and the links keep the words.
    assert_eq!(find("q=smith", DORA), [alice]);
    assert_eq!(find("q=bob", DORA), [0i64; 0]);
    let (headers, _) = feed(&format!("{SECOND}?q=smith&limit=1"), CAROL, 200);
    assert!(link(&headers, "next").contains("q=smith"), "{headers}");
    let wanted: String = sqlx::query_scalar(
        "SELECT (new_state-'accounts')::text FROM fedis.audit_events WHERE action='list_accounts' ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(wanted, r#"{"q": "smith"}"#);

    // Every kind of restriction counts, a warning and a decision about a post do not.
    let post = publish(2, "about a post", "");
    let (code, _) = act(
        &format!("/api/v1/admin/statuses/{post}/action"),
        JSON,
        r#"{"type":"mark_as_sensitive"}"#,
        CAROL,
    );
    assert_eq!(code, 200);
    decide(bob, json!({"type":"none"}), CAROL);
    assert_eq!(find("status=restricted", CAROL), [ruled]);
    for (id, kind) in [(alice, "silence"), (far, "sensitive"), (near, "suspend")] {
        let decision = decide(id, json!({"type":kind}), CAROL);
        assert_eq!(find("status=restricted", CAROL), ordered(vec![ruled, id]));
        let (code, _) = action(
            id,
            json!({"type":"reverse","decision_id":decision.to_string()}),
            CAROL,
        );
        assert_eq!(code, 200);
        assert_eq!(find("status=restricted", CAROL), [ruled]);
    }
    // Its own server can suspend somebody as well.
    let origin = |suspended: bool| {
        format!(
            "UPDATE fedis.accounts SET suspended={suspended}, origin_suspended={suspended} WHERE id={near}"
        )
    };
    sql(&mut db, &origin(true)).await;
    assert_eq!(find("status=restricted", CAROL), ordered(vec![ruled, near]));
    sql(&mut db, &origin(false)).await;
    // A frozen login limits all its profiles, although others still sign in for one of them.
    let one = person(&mut db, "alice").await;
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({bob},{one},'editor')")).await;
    let frozen = decide(
        alice,
        json!({"type":"disable","user_id":one.to_string(),"confirm_profiles":format!("{alice},{bob}")}),
        CAROL,
    );
    assert_eq!(
        find("status=restricted", CAROL),
        ordered(vec![ruled, alice, bob])
    );
    assert_eq!(find("status=disabled", CAROL), [alice]);
    // An operator keeps a login shut that staff would free.
    sql(&mut db, &format!("SELECT fedis.disable_user({one})")).await;
    assert_eq!(
        find("status=restricted", CAROL),
        ordered(vec![ruled, alice])
    );
    assert!(frozen > 0 && carol > 0 && dora > 0);
}

/// Without a case the newest decision tells what somebody has seen.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn decide_without_a_case() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _, dora], _) =
        staff(|[alice, _]| vec![("moderate_account", alice), ("moderate_post", alice)]).await;
    let send = |id: i64, body: &Value, key: u8, last: &str| {
        let headers = format!("Authorization: Bearer {key:064x}\r\nX-Last-Decision: {last}\r\n");
        let path = format!("{FIRST}/{id}/action");
        let answer = request_with_body("POST", &path, JSON, &body.to_string(), &headers);
        let (head, body) = answer.split_once("\r\n\r\n").unwrap();
        let body: Value = serde_json::from_str(body).unwrap();
        let id: i64 = body["id"].as_str().map_or(0, |id| id.parse().unwrap());
        (head[9..12].parse::<u16>().unwrap(), id)
    };
    let last = |id: i64| {
        show(id, CAROL)["last_decision"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let made = "SELECT (SELECT count(*) FROM fedis.account_decisions)+(SELECT count(*) FROM fedis.login_freezes)";
    let limit = json!({"type":"silence","text":"spam"});

    let post: i64 = publish(1, "judged often", "").parse().unwrap();
    assert_eq!(last(alice), "0");
    for odd in ["", "-1", "x", "00", "1\r\nX-Last-Decision: 1"] {
        assert_eq!(send(alice, &limit, CAROL, odd).0, 400, "{odd}");
    }
    assert_eq!(send(alice, &limit, CAROL, "7").0, 409);
    assert_eq!(number(&mut db, made).await, 0);
    // Two clicks and a lost answer are one decision, a colleague comes too late.
    let answers = std::thread::scope(|scope| {
        [0; 4]
            .map(|_| scope.spawn(|| send(alice, &limit, CAROL, "0")))
            .map(|one| one.join().unwrap())
    });
    let (code, first) = answers[0];
    assert_eq!(code, 200);
    assert_eq!(answers, [(200, first); 4]);
    assert_eq!(send(alice, &limit, DORA, "0").0, 409);
    let other = json!({"type":"silence","text":"other"});
    assert_eq!(send(alice, &other, CAROL, "0").0, 409);
    assert_eq!(number(&mut db, made).await, 1);
    assert_eq!(count(&mut db, "action='account_action'").await, 1);
    assert_eq!(last(alice), first.to_string());

    // The second of two decisions keeps the profile limited after the first is lifted.
    let (code, second) = send(alice, &limit, DORA, &first.to_string());
    assert_eq!(code, 200);
    // The first answer still comes back behind it.
    assert_eq!(send(alice, &limit, CAROL, "0"), (200, first));
    let reverse = |id: i64, key: u8| {
        action(
            alice,
            json!({"type":"reverse","decision_id":id.to_string()}),
            key,
        )
        .0
    };
    assert_eq!(reverse(first, DORA), 200);
    assert_eq!(show(alice, CAROL)["silenced"], true);
    // A colleague has been faster.
    assert_eq!(reverse(first, CAROL), 404);
    assert_eq!(reverse(second, CAROL), 200);
    assert_eq!(show(alice, CAROL)["silenced"], false);
    // What has been lifted does not come back with an old request.
    assert_eq!(send(alice, &limit, CAROL, "0").0, 409);
    assert_eq!(last(alice), second.to_string());
    let reversal = json!({"type":"reverse","decision_id":second.to_string()});
    assert_eq!(send(alice, &reversal, CAROL, &last(alice)).0, 422);
    let cased = json!({"type":"silence","report_id":"1"});
    assert_eq!(send(alice, &cased, CAROL, &last(alice)).0, 422);

    // A freeze counts once as well, and lifting it is a decision of its own.
    let one = person(&mut db, "alice").await;
    let freeze =
        json!({"type":"disable","user_id":one.to_string(),"confirm_profiles":alice.to_string()});
    let seen = last(alice);
    assert_eq!(send(alice, &freeze, CAROL, "0").0, 409);
    assert_eq!(state(&mut db, "alice").await, "active");
    let answers = std::thread::scope(|scope| {
        [0; 4]
            .map(|_| scope.spawn(|| send(alice, &freeze, CAROL, &seen)))
            .map(|one| one.join().unwrap())
    });
    let (code, frozen) = answers[0];
    assert_eq!((code, answers), (200, [(200, frozen); 4]));
    assert_eq!(send(alice, &freeze, DORA, &seen).0, 404);
    assert_eq!(last(alice), frozen.to_string());
    // It belongs to the profile that it was imposed on.
    let elsewhere = json!({"type":"reverse","decision_id":frozen.to_string()});
    assert_eq!(action(bob, elsewhere, CAROL).0, 404);

    // Without a say in every profile of the login nobody frees it.
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({bob},{one},'editor')")).await;
    assert_eq!(reverse(frozen, DORA), 404);
    assert_eq!(state(&mut db, "alice").await, "disabled");
    feed("/api/v1/timelines/home", 1, 401);
    let sessions = "SELECT (SELECT count(*) FROM fedis.browser_sessions WHERE user_id=(SELECT id FROM fedis.users WHERE email='alice@one.test'))
        +(SELECT count(*) FROM fedis.user_tokens t JOIN fedis.account_memberships m ON m.id=t.membership_id
            JOIN fedis.users u ON u.id=m.user_id WHERE u.email='alice@one.test')";
    assert_eq!(number(&mut db, sessions).await, 0);
    let events = count(&mut db, "action='reverse_action'").await;
    let answers = std::thread::scope(|scope| {
        [0; 2]
            .map(|_| scope.spawn(|| reverse(frozen, CAROL)))
            .map(|one| one.join().unwrap())
    });
    assert_eq!(ordered(answers.map(i64::from).to_vec()), [200, 404]);
    assert_eq!(state(&mut db, "alice").await, "active");
    assert_eq!(number(&mut db, sessions).await, 0);
    assert_eq!(count(&mut db, "action='reverse_action'").await, events + 1);
    let event: String = sqlx::query_scalar(
        "SELECT jsonb_build_array(old_state-'decision',new_state-'decision',target_user_id)::text FROM fedis.audit_events ORDER BY id DESC LIMIT 1",
    )
    .fetch_one(&mut db)
    .await
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&event).unwrap(),
        json!([{"target":alice,"type":"disable","active":true,"state":"disabled"},
               {"target":alice,"type":"disable","active":false,"state":"active"}, one])
    );

    // Somebody frees the login through its other profile while this request waits.
    let frozen = decide(
        alice,
        json!({"type":"disable","user_id":one.to_string(),"confirm_profiles":format!("{alice},{bob}")}),
        CAROL,
    );
    let events = count(&mut db, "action='reverse_action'").await;
    let mut faster = db.begin().await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "SELECT FROM fedis.users WHERE id={one} FOR UPDATE; SELECT fedis.end_freeze({frozen},1)"
    )))
    .execute(&mut *faster)
    .await
    .unwrap();
    let late = tokio::task::spawn_blocking(move || {
        let body = json!({"type":"reverse","decision_id":frozen.to_string()});
        action(alice, body, CAROL).0
    });
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(!late.is_finished());
    faster.commit().await.unwrap();
    assert_eq!(late.await.unwrap(), 404);
    assert_eq!(count(&mut db, "action='reverse_action'").await, events);
    assert_eq!(state(&mut db, "alice").await, "active");

    // A colleague decides while the account is on its way. Whatever its list lacks
    // must not count as seen.
    let mut faster = db.begin().await.unwrap();
    sql(&mut faster, "LOCK TABLE fedis.audit_events IN SHARE MODE").await;
    let slow = tokio::task::spawn_blocking(move || show(alice, CAROL));
    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    assert!(!slow.is_finished());
    sql(&mut faster, &format!("INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason) VALUES ({alice},1,'sensitive','')")).await;
    faster.commit().await.unwrap();
    let seen = slow.await.unwrap();
    assert_eq!(seen["last_decision"], seen["decisions"][0]["id"]);
    let old = seen["last_decision"].as_str().unwrap();
    assert_eq!(send(alice, &limit, CAROL, old).0, 409);

    // The case of a decision can be gone, and a limit is never missing behind removed posts.
    let kept = decide(alice, limit.clone(), CAROL);
    sql(
        &mut db,
        &format!(
            "UPDATE fedis.account_decisions SET report_id=999 WHERE id={kept};
             INSERT INTO fedis.post_decisions(post_id,actor_id,action,version,reason)
             SELECT {post},1,'mark_as_sensitive',1,'' FROM generate_series(1,120)"
        ),
    )
    .await;
    let seen = show(alice, CAROL);
    let decisions = seen["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 100);
    // Still newest first
    assert_eq!(decisions[98]["id"], kept.to_string());
    assert_eq!(decisions[98]["report_id"], "999");
    assert_eq!(decisions[99]["type"], "sensitive");
    assert_eq!(seen["last_decision"], kept.to_string());
    assert_eq!(reverse(kept, DORA), 200);
    assert_ne!(dora, 0);
}

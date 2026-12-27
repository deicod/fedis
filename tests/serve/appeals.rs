//! Staff page through appeals and answer them.
use super::{
    cases::{CAROL, DORA, appoint, keys, staff},
    event_stream::{line, open as listen},
    mutes::{publish, settle},
    relationships::{act, scopes, sql},
    *,
};
use serde_json::{Value, json};
use std::io::BufReader;

const APPEALS: &str = "/api/v1/admin/appeals";
const JSON: &str = "application/json";
/// Markup, a changed writing direction, a control character and an address
const HOSTILE: &str =
    "<script>alert(1)</script>\n\u{202e}evol\u{1b}[2J ' \" https://evil.test/ &amp; 🧵";
const FIELDS: [&str; 15] = [
    "id",
    "account_id",
    "action",
    "message",
    "submitted_at",
    "approved",
    "reviewed_at",
    "reviewed_by_self",
    "reason",
    "rules",
    "decision",
    "other_decisions",
    "target_account",
    "profiles",
    "status_id",
];

async fn number(db: &mut sqlx::PgConnection, query: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(query.to_owned()))
        .fetch_one(db)
        .await
        .unwrap()
}

async fn holds(db: &mut sqlx::PgConnection, query: &str) -> bool {
    number(db, &format!("SELECT (({query})::boolean)::int::bigint")).await == 1
}

fn decide(path: &str, body: Value) -> String {
    let (code, answer) = act(
        &format!("/api/v1/admin/{path}/action"),
        JSON,
        &body.to_string(),
        CAROL,
    );
    assert_eq!(code, 200, "{body} {answer}");
    answer["id"].as_str().unwrap().to_owned()
}

/// The way of the affected person, whose proof has arrived by mail
fn submit(id: &str, message: &str) -> u16 {
    submit_as("proof", id, message)
}

fn submit_as(proof: &str, id: &str, message: &str) -> u16 {
    let body = json!({"action":"submit","proof":proof,"id":id,"message":message});
    let answer = post_with_headers("/appeals", JSON, &body.to_string(), "");
    answer[9..12].parse().unwrap()
}

async fn proof(db: &mut sqlx::PgConnection) {
    sql(
        db,
        "INSERT INTO fedis.appeal_keys SELECT id,sha256('proof'),now()+interval '1 day'
         FROM fedis.users WHERE email='alice@one.test'",
    )
    .await;
}

fn answer(id: &str, action: &str, key: u8) -> (u16, Value) {
    act(
        &format!("{APPEALS}/{id}"),
        JSON,
        &json!({"action":action}).to_string(),
        key,
    )
}

fn ids(page: &Value) -> Vec<String> {
    let id = |one: &Value| one["id"].as_str().unwrap().to_owned();
    page.as_array().unwrap().iter().map(id).collect()
}

fn list(query: &str, key: u8) -> Vec<String> {
    ids(&feed(&format!("{APPEALS}{query}"), key, 200).1)
}

/// The newest event of a kind, without its time and its request
async fn event(db: &mut sqlx::PgConnection, action: &str) -> Value {
    sqlx::query_scalar::<_, String>(
        "SELECT new_state::text FROM fedis.audit_events WHERE action=$1 ORDER BY id DESC LIMIT 1",
    )
    .bind(action)
    .fetch_one(db)
    .await
    .map(|text| serde_json::from_str(&text).unwrap())
    .unwrap()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn answer_appeals() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, ..], _) =
        staff(|[alice, _]| vec![("read_report", alice)]).await;
    let person = number(
        &mut db,
        "SELECT id FROM fedis.users WHERE email='alice@one.test'",
    )
    .await;
    // Alice also edits Bob's profile, so her login acts for both.
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({bob},{person},'editor')")).await;
    proof(&mut db).await;
    let post = publish(1, "disputed", "");
    let case = act(
        "/api/v1/reports",
        JSON,
        &json!({"account_id":alice.to_string(),"status_ids":[post],"comment":"confidential","category":"spam"}).to_string(),
        2,
    )
    .1["id"]
        .as_str()
        .unwrap()
        .to_owned();

    // The freeze comes first, as long as Alice's app still works.
    feed("/api/v1/accounts/verify_credentials", 1, 200);
    let both = format!("{},{}", alice.min(bob), alice.max(bob));
    let kinds = [
        (
            "disable",
            format!("SELECT state='disabled' FROM fedis.users WHERE id={person}"),
        ),
        (
            "delete",
            format!("SELECT deleted_at IS NOT NULL FROM fedis.posts WHERE id={post}"),
        ),
        (
            "mark_as_sensitive",
            format!(
                "EXISTS (SELECT FROM fedis.post_decisions WHERE post_id={post} AND action='mark_as_sensitive' AND reversed_at IS NULL)"
            ),
        ),
        (
            "sensitive",
            format!("fedis.restricted({alice},'sensitive')"),
        ),
        ("silence", format!("fedis.restricted({alice},'silence')")),
        (
            "suspend",
            format!("SELECT suspended FROM fedis.accounts WHERE id={alice}"),
        ),
        ("none", "false".to_owned()),
    ];
    for (kind, limited) in &kinds {
        let about_post = ["delete", "mark_as_sensitive"].contains(kind);
        let path = if about_post {
            format!("statuses/{post}")
        } else {
            format!("accounts/{alice}")
        };
        let mut body = json!({"type":kind,"text":"private note","report_id":case});
        if *kind == "disable" {
            body["user_id"] = json!(person.to_string());
            body["confirm_profiles"] = json!(both);
        }
        for outcome in ["reject", "approve"] {
            let id = decide(&path, body.clone());
            assert!(!list("", CAROL).contains(&id), "nobody has appealed yet");
            assert_eq!(answer(&id, "read_appeal", CAROL).0, 404);
            assert_eq!(submit(&id, HOSTILE), 204);
            assert_eq!(list("", CAROL), [&id[..]]);

            let (code, before) = answer(&id, "read_appeal", CAROL);
            assert_eq!(code, 200);
            let mut fields = FIELDS.to_vec();
            fields.retain(|field| about_post || *field != "status_id");
            fields.sort_unstable();
            assert_eq!(keys(&before), fields);
            assert_eq!(before["message"], HOSTILE);
            assert_eq!(before["action"], json!(kind));
            assert_eq!(before["reason"], "spam");
            assert_eq!(before["approved"], Value::Null);
            assert_eq!(before["reviewed_by_self"], Value::Null);
            assert_eq!(before["other_decisions"], 0);
            assert_eq!(before["target_account"]["id"], alice.to_string());
            let decision = &before["decision"];
            assert!(decision["created_at"].is_string());
            assert_eq!(
                json!([
                    decision["id"],
                    decision["type"],
                    decision["report_id"],
                    decision["text"],
                    decision["lifted_at"],
                    decision["decided_by_self"],
                    decision["status_id"],
                    decision["user_id"],
                ]),
                json!([
                    id,
                    kind,
                    case,
                    "private note",
                    null,
                    true,
                    about_post.then_some(&post),
                    (*kind == "disable").then(|| person.to_string()),
                ])
            );
            let profiles = if *kind == "disable" {
                vec![alice.min(bob).to_string(), alice.max(bob).to_string()]
            } else {
                vec![]
            };
            assert_eq!(ids(&before["profiles"]), profiles);
            // Neither the report nor who sent it belongs to an appeal.
            let text = before.to_string();
            assert!(!text.contains("confidential") && !text.contains("reporter"));

            assert_eq!(holds(&mut db, limited).await, *kind != "none");
            let (code, after) = answer(&id, outcome, CAROL);
            assert_eq!(
                (code, &after["approved"]),
                (200, &json!(outcome == "approve"))
            );
            assert_eq!(after["reviewed_by_self"], true);
            assert!(after["reviewed_at"].is_string());
            assert_eq!(
                after["decision"]["lifted_at"].is_string(),
                outcome == "approve"
            );
            assert_eq!(
                holds(&mut db, limited).await,
                *kind != "none" && outcome == "reject"
            );
            assert_eq!(
                event(&mut db, outcome).await,
                json!({"target":alice,"decision":id.parse::<i64>().unwrap(),"approved":outcome=="approve"})
            );
            // It leaves the queue, and the page of the closed ones begins with it.
            assert!(list("", CAROL).is_empty());
            assert_eq!(list("?status=closed", CAROL)[0], id);
            for again in ["approve", "reject"] {
                assert_eq!(answer(&id, again, CAROL).0, 404);
            }
            assert_eq!(submit(&id, "again"), 404);
            // The number of posts follows when the restored one is there for good.
            let [mut again, mut after] = [answer(&id, "read_appeal", CAROL).1, after];
            for one in [&mut again, &mut after] {
                one["target_account"]["account"]["statuses_count"] = Value::Null;
            }
            assert_eq!(again, after);
            if outcome == "reject" && *kind != "none" {
                decide(&path, json!({"type":"reverse","decision_id":id}));
            }
        }
        if *kind == "disable" {
            // The login is free again, but its app stays signed out.
            feed("/api/v1/accounts/verify_credentials", 1, 401);
        }
    }
    assert!(!holds(&mut db, "EXISTS (SELECT FROM fedis.user_tokens WHERE token_digest=sha256(repeat('0',63)::bytea||'1'))").await);
    support::check_counts(&mut db).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn race_and_outdated_appeals() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, ..], _) =
        staff(|[alice, _]| vec![("review_appeal", alice)]).await;
    proof(&mut db).await;
    let path = format!("accounts/{alice}");
    let limit = json!({"type":"silence"});

    // Two reviewers at the same moment, each several times: one outcome counts.
    for _ in 0..4 {
        let id = decide(&path, limit.clone());
        assert_eq!(submit(&id, "please"), 204);
        let codes: Vec<_> = std::thread::scope(|scope| {
            let running: Vec<_> = (0..8)
                .map(|at| {
                    let id = &id;
                    scope.spawn(move || match at % 2 {
                        0 => answer(id, "approve", CAROL),
                        _ => answer(id, "reject", DORA),
                    })
                })
                .collect();
            running.into_iter().map(|one| one.join().unwrap()).collect()
        });
        let won: Vec<_> = codes.iter().filter(|(code, _)| *code == 200).collect();
        assert_eq!(won.len(), 1, "{codes:?}");
        assert!(codes.iter().all(|(code, _)| [200, 404].contains(code)));
        let approved = won[0].1["approved"] == true;
        // The other one reads who was faster, but no name.
        let [own, other] = if approved {
            [CAROL, DORA]
        } else {
            [DORA, CAROL]
        };
        for (key, own) in [(own, true), (other, false)] {
            let seen = answer(&id, "read_appeal", key).1;
            assert_eq!(seen["approved"], approved);
            assert_eq!(seen["reviewed_by_self"], own);
            assert_eq!(seen["decision"]["decided_by_self"], key == CAROL);
        }
        assert_eq!(
            holds(&mut db, &format!("fedis.restricted({alice},'silence')")).await,
            !approved
        );
        assert_eq!(number(&mut db, &format!("SELECT count(*) FROM fedis.audit_events WHERE action IN ('approve','reject') AND new_state->>'decision'='{id}'")).await, 1);
        if !approved {
            decide(&path, json!({"type":"reverse","decision_id":id}));
        }
    }

    // Lifted in the meantime: the outcome counts and changes nothing else.
    let [first, second] = [0, 1].map(|_| decide(&path, limit.clone()));
    for id in [&first, &second] {
        assert_eq!(submit(id, "please"), 204);
        assert_eq!(answer(id, "read_appeal", DORA).1["other_decisions"], 1);
    }
    decide(&path, json!({"type":"reverse","decision_id":first}));
    let lifted = answer(&first, "read_appeal", DORA).1["decision"]["lifted_at"].clone();
    assert!(lifted.is_string());
    let (code, after) = answer(&first, "approve", DORA);
    assert_eq!((code, &after["decision"]["lifted_at"]), (200, &lifted));
    // The other decision of the same kind goes on.
    assert_eq!(after["other_decisions"], 1);
    assert!(holds(&mut db, &format!("fedis.restricted({alice},'silence')")).await);
    assert_eq!(after["target_account"]["silenced"], true);
    let after = answer(&second, "approve", DORA).1;
    assert_eq!(after["other_decisions"], 0);
    assert_eq!(after["target_account"]["silenced"], false);

    // Only the submission has a deadline, not the answer.
    let [late, early] = [0, 1].map(|_| decide(&path, limit.clone()));
    assert_eq!(submit(&early, "in time"), 204);
    sql(&mut db, "UPDATE fedis.appeals SET deadline=now()").await;
    assert_eq!(submit(&late, "too late"), 404);
    assert_eq!(list("", DORA), [&early[..]]);
    assert_eq!(answer(&early, "approve", DORA).0, 200);

    // Without its audit event nothing leaves and nothing changes.
    let id = decide(&path, limit.clone());
    assert_eq!(submit(&id, "please"), 204);
    sql(
        &mut db,
        "CREATE FUNCTION public.refuse() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE 'refused'; END $$;
         CREATE TRIGGER refuse BEFORE INSERT ON fedis.audit_events FOR EACH ROW EXECUTE FUNCTION public.refuse()",
    )
    .await;
    feed(APPEALS, CAROL, 503);
    for op in ["read_appeal", "approve", "reject"] {
        let (code, body) = answer(&id, op, CAROL);
        assert_eq!(code, 503);
        assert!(!body.to_string().contains("please"));
    }
    sql(&mut db, "DROP TRIGGER refuse ON fedis.audit_events").await;
    assert_eq!(answer(&id, "read_appeal", CAROL).1["approved"], Value::Null);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn page_through_appeals() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _, dora], _) =
        staff(|[alice, _]| vec![("review_appeal", alice)]).await;
    let person = number(
        &mut db,
        "SELECT id FROM fedis.users WHERE email='alice@one.test'",
    )
    .await;
    sql(&mut db, &format!("INSERT INTO fedis.account_memberships(account_id,user_id,role) VALUES ({bob},{person},'editor')")).await;

    // Five about Alice, two of them answered, and one about Bob
    let mut about = vec![];
    for account in [alice, alice, alice, alice, alice, bob] {
        about.push(decide(
            &format!("accounts/{account}"),
            json!({"type":"none"}),
        ));
    }
    sql(
        &mut db,
        "UPDATE fedis.appeals SET appellant=1,message='message '||decision,submitted_at=now()",
    )
    .await;
    for id in &about[..2] {
        assert_eq!(answer(id, "reject", CAROL).0, 200);
    }
    let pending = [&about[5], &about[4], &about[3], &about[2]].map(String::clone);
    assert_eq!(list("", CAROL), pending);
    assert_eq!(list("?status=pending", CAROL), pending);
    assert_eq!(
        list("?status=closed", CAROL),
        [about[1].clone(), about[0].clone()]
    );

    // A full page leads on, and the links keep the filter.
    let (head, page) = feed(&format!("{APPEALS}?status=pending&limit=2"), CAROL, 200);
    assert_eq!(ids(&page), pending[..2]);
    let link = format!(
        "link: <https://one.test{APPEALS}?status=pending&limit=2&max_id={}>; rel=\"next\", \
         <https://one.test{APPEALS}?status=pending&limit=2&min_id={}>; rel=\"prev\"",
        pending[1], pending[0]
    );
    assert!(head.contains(&link), "{head}");
    let next = format!("?limit=3&max_id={}", pending[1]);
    let (head, page) = feed(&format!("{APPEALS}{next}"), CAROL, 200);
    assert_eq!(ids(&page), pending[2..]);
    assert!(!head.contains("rel=\"next\""));
    // The queue begins with the oldest one.
    assert_eq!(list("?limit=2&min_id=0", CAROL), pending[2..]);
    assert_eq!(
        list(&format!("?limit=2&min_id={}", pending[2]), CAROL),
        pending[..2]
    );
    assert_eq!(
        list(&format!("?limit=1&since_id={}", pending[2]), CAROL),
        pending[..1]
    );
    for query in [
        "status=open",
        "status=",
        "status=closed&status=pending",
        "limit=0",
        "max_id=x",
    ] {
        feed(&format!("{APPEALS}?{query}"), CAROL, 400);
    }

    // Every page names whose messages it had, also an empty one.
    let number_of = |id: &String| id.parse::<i64>().unwrap();
    list("?limit=2", CAROL);
    assert_eq!(
        event(&mut db, "list_appeals").await,
        json!({"closed":false,"appeals":pending[..2].iter().map(number_of).collect::<Vec<_>>()})
    );
    assert!(list("?status=closed&limit=1&max_id=1", CAROL).is_empty());
    assert_eq!(
        event(&mut db, "list_appeals").await,
        json!({"closed":true,"appeals":[]})
    );

    // Dora reviews only what is about Alice.
    assert_eq!(list("", DORA), pending[1..]);
    assert_eq!(answer(&pending[0], "read_appeal", DORA).0, 404);
    // Another right for Bob does not add what is about him.
    appoint(
        &mut db,
        dora,
        &[("read_report", bob), ("review_appeal", alice)],
    )
    .await;
    grant(&mut db, dora, 20, "admin:read").await;
    scopes(&mut db, 20, "admin:read admin:write").await;
    assert_eq!(list("", 20), pending[1..]);
    // A login acts for both profiles, so that needs both grants.
    let both = format!("{},{}", alice.min(bob), alice.max(bob));
    let freeze = decide(
        &format!("accounts/{alice}"),
        json!({"type":"disable","user_id":person.to_string(),"confirm_profiles":both}),
    );
    sql(
        &mut db,
        &format!("UPDATE fedis.appeals SET message='locked out',submitted_at=now() WHERE decision={freeze}"),
    )
    .await;
    assert_eq!(list("?limit=1", CAROL), [&freeze[..]]);
    assert_eq!(list("", 20), pending[1..]);
    for op in ["read_appeal", "approve", "reject"] {
        assert_eq!(answer(&freeze, op, 20).0, 404);
    }
    let frozen = format!("SELECT state='disabled' FROM fedis.users WHERE id={person}");
    assert!(holds(&mut db, &frozen).await);
    appoint(
        &mut db,
        dora,
        &[("review_appeal", alice), ("review_appeal", bob)],
    )
    .await;
    grant(&mut db, dora, 21, "admin:read").await;
    let page = feed(&format!("{APPEALS}?limit=1"), 21, 200).1;
    assert_eq!(ids(&page), [&freeze[..]]);
    assert_eq!(page[0]["profiles"].as_array().unwrap().len(), 2);
    // Reading alone answers nothing.
    assert_eq!(answer(&freeze, "approve", 21).0, 403);
    // Whoever has left the team meanwhile does not come back to it.
    sql(
        &mut db,
        &format!(
            "DELETE FROM fedis.account_memberships WHERE account_id={bob} AND user_id={person}"
        ),
    )
    .await;
    let seen = feed(&format!("{APPEALS}?limit=1"), 21, 200).1;
    assert_eq!(ids(&seen[0]["profiles"]), [alice.to_string()]);

    // Neither another scope nor another appointment opens the list.
    for (scope, code) in [
        ("admin:read:appeals", 200),
        ("admin:write:appeals", 403),
        ("admin:write", 403),
        ("admin:read:reports", 403),
        ("read", 403),
    ] {
        sql(
            &mut db,
            &format!("UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['{scope}']"),
        )
        .await;
        scopes(&mut db, 21, scope).await;
        feed(APPEALS, 21, code);
    }
    feed(APPEALS, 2, 403);
    feed(APPEALS, 0, 401);
    let others = [("read_report", alice), ("moderate_account", alice)];
    appoint(&mut db, dora, &others).await;
    grant(&mut db, dora, 22, "admin:read").await;
    feed(APPEALS, 22, 403);
    let answer = post(
        "/api/v1/apps",
        JSON,
        r#"{"client_name":"desk","redirect_uris":"https://a.test/end","scopes":"admin:read:appeals admin:write:appeals"}"#,
    );
    assert!(
        answer.contains(r#""scopes":["admin:read:appeals","admin:write:appeals"]"#),
        "{answer}"
    );
}

const ALERTS: &str = "/api/v1/notifications";
const GROUPS: &str = "/api/v2/notifications";
/// Another owner of Alice's profile, who has a profile of his own as well
const OWNER: u8 = 20;
const EDITOR: u8 = 21;

/// Let the person behind an account act for another profile.
async fn join(db: &mut sqlx::PgConnection, person: i64, profile: i64, role: &str, key: u8) {
    sql(
        db,
        &format!(
            "WITH member AS (INSERT INTO fedis.account_memberships(user_id,account_id,role)
                 SELECT user_id,{profile},'{role}' FROM fedis.account_memberships
                 WHERE account_id={person} AND role='owner' RETURNING id)
             INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
                 grant_generation,callback,scopes)
             SELECT sha256('{key:064x}'),sha256('code{key}'),member.id,a.id,a.grant_generation,
                 'https://a.test/end',ARRAY['read','write']
             FROM member JOIN fedis.oauth_applications a ON a.id>0"
        ),
    )
    .await;
}

fn alerts(key: u8) -> Vec<Value> {
    let page = feed(&format!("{ALERTS}?types[]=moderation_warning"), key, 200).1;
    page.as_array().unwrap().clone()
}

/// What every entry says, the newest first
fn actions(key: u8) -> Vec<String> {
    let action = |alert: &Value| {
        let action = &alert["moderation_warning"]["action"];
        action.as_str().unwrap().to_owned()
    };
    alerts(key).iter().map(action).collect()
}

fn unread(path: &str, key: u8) -> Value {
    feed(&format!("{path}/unread_count"), key, 200).1["count"].clone()
}

fn notices(proof: &str) -> (u16, Value) {
    let body = json!({"action":"inbox","proof":proof}).to_string();
    let answer = post_with_headers("/appeals", JSON, &body, "");
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    (
        head[9..12].parse().unwrap(),
        serde_json::from_str(body).unwrap(),
    )
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn warnings_reach_owners() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, _, dora], peers) =
        staff(|[alice, _]| vec![("read_report", alice)]).await;
    join(&mut db, bob, alice, "owner", OWNER).await;
    join(&mut db, dora, alice, "editor", EDITOR).await;
    let [disputed, covered] = ["disputed", "covered"].map(|text| publish(1, text, ""));
    let case = act(
        "/api/v1/reports",
        JSON,
        &json!({"account_id":alice.to_string(),"status_ids":[disputed],"comment":"confidential","category":"spam"}).to_string(),
        2,
    )
    .1["id"]
        .clone();
    settle(&mut db).await;
    let before = [1, OWNER, EDITOR, 2].map(|key| unread(ALERTS, key));

    // The limit comes first. It must not hide what follows from the profile itself.
    let profile = format!("accounts/{alice}");
    let mut decisions = vec![];
    for (path, body) in [
        (
            &profile,
            json!({"type":"silence","report_id":case,"text":"private note"}),
        ),
        (&profile, json!({"type":"none","text":"private note"})),
        (&profile, json!({"type":"sensitive"})),
        (
            &format!("statuses/{covered}"),
            json!({"type":"mark_as_sensitive"}),
        ),
        (&format!("statuses/{disputed}"), json!({"type":"delete"})),
        // Nobody here hears about these two.
        (&format!("accounts/{}", peers[0]), json!({"type":"silence"})),
        (&format!("accounts/{bob}"), json!({"type":"suspend"})),
    ] {
        decisions.push(decide(path, body));
        settle(&mut db).await;
    }
    let [limit, cover] = [0, 3].map(|n| decisions[n].clone());

    let all = [
        "delete_statuses",
        "mark_statuses_as_sensitive",
        "sensitive",
        "none",
        "silence",
    ];
    assert_eq!(actions(1), all);
    assert_eq!(actions(OWNER), all);
    assert_eq!(actions(EDITOR), [""; 0]);
    let number = |count: &Value| count.as_i64().unwrap();
    let now = [1, OWNER, EDITOR].map(|key| number(&unread(ALERTS, key)));
    let more = |n: usize| number(&before[n]) + if n < 2 { 5 } else { 0 };
    assert_eq!(now, [more(0), more(1), more(2)]);
    assert_eq!(unread(GROUPS, EDITOR), before[2]);

    // Exactly the fields of the reference, without the note, the case or anybody else
    let found = alerts(1);
    let entry = found.last().unwrap();
    let id = entry["id"].as_str().unwrap();
    let own = feed("/api/v1/accounts/verify_credentials", 1, 200).1;
    assert_eq!(
        keys(entry),
        [
            "account",
            "created_at",
            "group_key",
            "id",
            "moderation_warning",
            "type"
        ]
    );
    assert_eq!(entry["type"], "moderation_warning");
    assert_eq!(entry["group_key"], format!("ungrouped-{id}"));
    let mut warning = entry["moderation_warning"].clone();
    for account in [&entry["account"], &warning["target_account"]] {
        assert_eq!(account["id"], own["id"]);
        assert_eq!(account["acct"], "alice");
    }
    assert!(
        warning["created_at"]
            .as_str()
            .is_some_and(|time| time.len() == 24 && time.ends_with('Z'))
    );
    for gone in ["target_account", "created_at"] {
        warning.as_object_mut().unwrap().remove(gone).unwrap();
    }
    assert_eq!(
        warning,
        json!({"id":limit,"action":"silence","text":"","status_ids":null,"appeal":null})
    );
    assert_eq!(
        found[1]["moderation_warning"]["status_ids"],
        json!([covered])
    );
    let text = json!(found).to_string();
    for hidden in ["private note", "confidential", "carol", "bob"] {
        assert!(!text.contains(hidden), "{hidden}");
    }

    // The same in every other route
    assert_eq!(&feed(&format!("{ALERTS}/{id}"), 1, 200).1, entry);
    feed(&format!("{ALERTS}/{id}"), EDITOR, 404);
    let groups = |query: &str, key: u8| {
        feed(&format!("{GROUPS}{query}"), key, 200).1["notification_groups"].clone()
    };
    for page in [
        groups("?types[]=moderation_warning", 1)[4].clone(),
        groups(&format!("/ungrouped-{id}"), 1)[0].clone(),
    ] {
        assert_eq!(page["moderation_warning"], entry["moderation_warning"]);
        assert_eq!(page["sample_account_ids"], json!([own["id"]]));
        assert_eq!(page["notifications_count"], 1);
    }
    assert_eq!(groups("?types[]=moderation_warning", EDITOR), json!([]));
    feed(&format!("{GROUPS}/ungrouped-{id}"), EDITOR, 404);

    // Apps that name the types they know get a text for the rest.
    for (query, explained) in [
        ("", false),
        ("supported_types[]=moderation_warning", false),
        ("supported_types[]=mention", true),
        ("supported_types[]=", true),
    ] {
        for alert in [
            feed(&format!("{ALERTS}?{query}"), 1, 200).1[0].clone(),
            feed(&format!("{ALERTS}/{id}?{query}"), 1, 200).1,
            groups(&format!("?{query}"), 1)[0].clone(),
            groups(&format!("/ungrouped-{id}?{query}"), 1)[0].clone(),
        ] {
            assert_eq!(alert["type"], "moderation_warning");
            if explained {
                assert_eq!(
                    keys(&alert["fallback"]),
                    ["description", "summary", "title"]
                );
            } else {
                assert!(alert.get("fallback").is_none(), "{query} {alert}");
            }
        }
    }

    // Only whoever wrote an appeal reads it again, the others see its state.
    proof(&mut db).await;
    assert_eq!(submit(&limit, "please"), 204);
    let appeal = |key: u8| alerts(key).last().unwrap()["moderation_warning"]["appeal"].clone();
    assert_eq!(appeal(1), json!({"text":"please","state":"pending"}));
    assert_eq!(appeal(OWNER), json!({"text":"","state":"pending"}));
    assert_eq!(answer(&limit, "reject", CAROL).0, 200);
    assert_eq!(appeal(1)["state"], "rejected");
    assert_eq!(submit(&cover, "please"), 204);
    assert_eq!(answer(&cover, "approve", CAROL).0, 200);
    assert_eq!(
        alerts(OWNER)[1]["moderation_warning"]["appeal"]["state"],
        "approved"
    );

    // An open stream says the same to owners and nothing to the editor.
    let [mut owner, mut editor] = [1, EDITOR].map(|key| listen("user/notification", key));
    decide(&profile, json!({"type":"none"}));
    settle(&mut db).await;
    let latest = alerts(1)[0].clone();
    act(
        &format!("/api/v1/statuses/{covered}/favourite"),
        JSON,
        "{}",
        3,
    );
    let first = |stream: &mut BufReader<TcpStream>| {
        while line(stream) != "event: notification" {}
        let data = line(stream);
        serde_json::from_str::<Value>(data.strip_prefix("data: ").unwrap()).unwrap()
    };
    assert_eq!(first(&mut owner), latest);
    assert_eq!(first(&mut editor)["type"], "favourite");

    // Each owner dismisses alone. Another role ends what belongs to an owner.
    let latest = latest["id"].as_str().unwrap();
    act(&format!("{ALERTS}/{latest}/dismiss"), JSON, "{}", 1);
    assert_eq!((alerts(1).len(), alerts(OWNER).len()), (5, 6));
    let role = |key: &str, role: &str| {
        format!(
            "UPDATE fedis.account_memberships SET role='{role}' WHERE id=(SELECT membership_id
             FROM fedis.user_tokens WHERE token_digest=sha256('{key}'))"
        )
    };
    let member = format!("{OWNER:064x}");
    let keep = "ALTER TABLE fedis.account_memberships DISABLE TRIGGER revoke_grants";
    sql(&mut db, &format!("{keep}; {}", role(&member, "manager"))).await;
    assert_eq!(alerts(OWNER).len(), 0);
    // An owner who comes later has not received the earlier notices.
    let editor = format!("{EDITOR:064x}");
    sql(&mut db, &role(&editor, "owner")).await;
    assert_eq!(alerts(EDITOR).len(), 0);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn notices_for_owners() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, ..], _) =
        staff(|[alice, _]| vec![("read_report", alice)]).await;
    join(&mut db, bob, alice, "owner", OWNER).await;
    sql(
        &mut db,
        "INSERT INTO fedis.appeal_keys SELECT id,sha256(split_part(email,'@',1)::bytea),
             now()+interval '1 hour' FROM fedis.users;
         INSERT INTO fedis.appeal_keys SELECT id,sha256('proof'),now()+interval '1 hour'
             FROM fedis.users WHERE email='alice@one.test'
         ON CONFLICT (user_id) DO UPDATE SET digest=excluded.digest",
    )
    .await;
    // A wrong code is not an empty inbox.
    assert_eq!(notices("wrong").0, 404);
    assert_eq!(notices("proof"), (200, json!([])));

    let profile = format!("accounts/{alice}");
    let [old, late, open] =
        ["none", "sensitive", "silence"].map(|kind| decide(&profile, json!({"type":kind})));
    let first = notices("proof").1[0].clone();
    assert_eq!(
        keys(&first),
        [
            "account_id",
            "action",
            "approved",
            "can_appeal",
            "created_at",
            "deadline",
            "id",
            "lifted_at",
            "message",
            "reason",
            "route",
            "rules",
            "submitted_at",
            "username"
        ]
    );
    assert_eq!(
        json!([
            first["id"],
            first["username"],
            first["can_appeal"],
            first["lifted_at"]
        ]),
        json!([open, "alice", true, null])
    );

    // One of two owners appeals. The other one sees that, but not the text.
    assert_eq!(submit_as("wrong", &open, "wrong code"), 404);
    assert_eq!(submit(&open, "only mine"), 204);
    assert_eq!(submit_as("bob", &open, "another appeal"), 404);
    let [mine, theirs] = ["proof", "bob"].map(|proof| notices(proof).1[0].clone());
    assert_eq!(mine["message"], "only mine");
    assert_eq!(theirs["message"], Value::Null);
    for notice in [mine, theirs] {
        assert_eq!(notice["can_appeal"], false);
        assert!(notice["submitted_at"].is_string());
    }
    assert_eq!(answer(&open, "approve", CAROL).0, 200);
    let done = notices("bob").1[0].clone();
    assert_eq!(done["approved"], true);
    assert!(done["lifted_at"].is_string());

    // The last moment counts, the first one after it doesn't.
    let due = |id: &str, at: &str| {
        format!("UPDATE fedis.appeals SET deadline=clock_timestamp(){at} WHERE decision={id}")
    };
    sql(&mut db, &due(&late, "+interval '1 minute'")).await;
    assert_eq!(notices("proof").1[1]["can_appeal"], true);
    assert_eq!(submit(&late, "in time"), 204);
    sql(&mut db, &due(&old, "")).await;
    assert_eq!(notices("proof").1[2]["can_appeal"], false);
    assert_eq!(submit(&old, "too late"), 404);

    // Whoever owns the profile no more has a valid code and cannot appeal.
    let fresh = decide(&profile, json!({"type":"none"}));
    sql(
        &mut db,
        &format!(
            "UPDATE fedis.account_memberships SET role='manager' WHERE account_id={alice}
             AND user_id=(SELECT id FROM fedis.users WHERE email='bob@one.test')"
        ),
    )
    .await;
    assert_eq!(notices("bob"), (200, json!([])));
    assert_eq!(submit_as("bob", &fresh, "former owner"), 404);
    assert_eq!(submit(&fresh, "current owner"), 204);
    sql(
        &mut db,
        "UPDATE fedis.appeal_keys SET expires=clock_timestamp()",
    )
    .await;
    assert_eq!(notices("proof").0, 404);
}

use super::{status_http::*, *};
use serde_json::{Value, json};

fn publish(key: u8, body: Value) -> Value {
    let response = post_with_headers(
        "/api/v1/statuses",
        "application/json",
        &body.to_string(),
        &format!("Authorization: Bearer {key:064x}\r\n"),
    );
    assert!(response.starts_with("HTTP/1.1 200 "), "{response}");
    serde_json::from_str(response.split_once("\r\n\r\n").unwrap().1).unwrap()
}

fn id(post: &Value) -> String {
    post["id"].as_str().unwrap().to_owned()
}

fn versions(id: &str) -> Vec<Value> {
    let history = read(&format!("{id}/history"), 1, 200);
    history.as_array().unwrap().clone()
}

async fn sql(admin: &mut sqlx::PgConnection, script: &str) {
    sqlx::raw_sql(sqlx::AssertSqlSafe(script.to_owned()))
        .execute(admin)
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn complete_edits() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut admin, [alice, bob, _]) = local_accounts().await;
    drop(server);
    let (_root, _server) = serve_with_store(&cluster);
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "write").await;
    sql(
        &mut admin,
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write'];
         INSERT INTO fedis.media(account_id,uploader,kind,state,description)
            SELECT m.account_id,m.id,'image','ready','file ' || n
            FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id,
                generate_series(1,2) n WHERE a.username='alice' ORDER BY n;
         INSERT INTO fedis.media_files(object_key,media_id,version,rendition,byte_count,content_type)
            SELECT 'd'||lpad(id::text,64,'0'),id,version,'full',10,'image/png' FROM fedis.media;",
    )
    .await;
    let poll = |options: Value| json!({"options":options,"expires_in":600});
    let first = publish(
        1,
        json!({"status":"first","visibility":"public","spoiler_text":"Rain","sensitive":true,
            "language":"en","media_ids":["1"]}),
    );
    let id = id(&first);
    let file = first["media_attachments"].clone();
    // Changes of the status after each edit. A number counts what a list or
    // the options of a poll contain.
    let steps = [
        (
            json!({"spoiler_text":"Snow"}),
            json!({"spoiler_text":"Snow"}),
        ),
        (json!({"sensitive":false}), json!({"sensitive":false})),
        (json!({"language":"de"}), json!({"language":"de"})),
        (
            json!({"status":"second"}),
            json!({"content":"<p>second</p>"}),
        ),
        // Nothing changes, whether a field is absent or repeated
        (json!({}), json!({})),
        (
            json!({"spoiler_text":"Snow","language":"de","status":"second"}),
            json!({}),
        ),
        (json!({"media_ids":["1"],"poll":null}), json!({})),
        (
            json!({"spoiler_text":"","sensitive":true}),
            json!({"spoiler_text":"","sensitive":true}),
        ),
        (json!({"sensitive":null}), json!({"sensitive":false})),
        (json!({"language":null}), json!({"language":null})),
        (json!({"language":"","spoiler_text":null}), json!({})),
        (
            json!({"media_ids":["1"],"media_attributes":[{"id":"1","description":"new"}]}),
            json!({"media_attachments":1}),
        ),
        (
            json!({"media_ids":["1","2"]}),
            json!({"media_attachments":2}),
        ),
        (
            json!({"media_ids":["2","1"]}),
            json!({"media_attachments":2}),
        ),
        (json!({"media_ids":[]}), json!({"media_attachments":[]})),
        (json!({"media_ids":null}), json!({})),
        (json!({"poll":poll(json!(["a","b"]))}), json!({"poll":2})),
        (
            json!({"status":"with a poll"}),
            json!({"content":"<p>with a poll</p>"}),
        ),
        (
            json!({"poll":poll(json!(["a","b","c"]))}),
            json!({"poll":3}),
        ),
        (json!({"poll":null}), json!({"poll":null})),
        (
            json!({"status":"all","spoiler_text":"Sun","sensitive":true,"language":"fr",
                "poll":poll(json!(["d","e"]))}),
            json!({"content":"<p>all</p>","spoiler_text":"Sun","sensitive":true,"language":"fr","poll":2}),
        ),
        // A file takes the place of the poll in one step
        (
            json!({"status":"all","poll":null,"media_ids":["1"],
                "media_attributes":[{"id":"1","description":"file 1"}]}),
            json!({"poll":null,"media_attachments":file}),
        ),
        // What Elk and Mastodon's own clients repeat
        (
            json!({"status":"repeated","visibility":"public","in_reply_to_id":null,
                "quoted_status_id":null,"quote_approval_policy":null}),
            json!({"content":"<p>repeated</p>"}),
        ),
    ];
    let mut before = read(&id, 1, 200);
    let mut older = versions(&id);
    let mut count = 1;
    for (body, changes) in steps {
        sql(&mut admin, "DELETE FROM fedis.abuse_counts").await;
        let answer = mutate("PUT", &id, 1, &body.to_string(), &[200]);
        assert_eq!(answer, read(&id, 1, 200), "{body}");
        let mut expected = before.clone();
        if changes != json!({}) {
            count += 1;
            assert_ne!(answer["edited_at"], before["edited_at"], "{body}");
            expected["edited_at"] = answer["edited_at"].clone();
        }
        for (name, value) in changes.as_object().unwrap() {
            expected[name] = value.clone();
            if let Some(size) = value.as_u64() {
                let new = &answer[name];
                let items = new.get("options").unwrap_or(new).as_array().unwrap();
                assert_eq!(items.len() as u64, size, "{body}");
                assert_ne!(new, &before[name], "{body}");
                expected[name] = new.clone();
            }
        }
        assert_eq!(answer, expected, "{body}");
        let history = versions(&id);
        assert_eq!(history.len(), count, "{body}");
        assert!(history.starts_with(&older), "{body}");
        for name in [
            "content",
            "spoiler_text",
            "sensitive",
            "language",
            "media_attachments",
        ] {
            assert_eq!(history[count - 1][name], answer[name], "{body}");
        }
        assert_eq!(
            history[count - 1]["poll"]["options"],
            answer["poll"]["options"]
        );
        // Other servers get the same version.
        let (note, sent): (String, String) = sqlx::query_as(
            "SELECT fedis.local_note(p,i.actor_uri)::text,(SELECT (c.payload->'object')::text
                FROM fedis.outbound_creates c JOIN fedis.post_events e ON e.id=c.event
                WHERE e.post_id=p.id AND e.version=p.version)
             FROM fedis.posts p JOIN fedis.account_ids i ON i.id=p.author_id WHERE p.id=$1",
        )
        .bind(id.parse::<i64>().unwrap())
        .fetch_one(&mut admin)
        .await
        .unwrap();
        assert_eq!(note, sent, "{body}");
        let note: Value = serde_json::from_str(&note).unwrap();
        assert_eq!(note["summary"], answer["spoiler_text"]);
        assert_eq!(note["sensitive"], answer["sensitive"]);
        let language = answer["language"].as_str();
        assert_eq!(note.get("contentMap").is_some(), language.is_some());
        let kind = if answer["poll"].is_null() {
            "Note"
        } else {
            "Question"
        };
        assert_eq!(note["type"], kind);
        before = answer;
        older = history;
    }
    assert_eq!(versions(&id)[0]["spoiler_text"], "Rain");
    assert_eq!(versions(&id)[0]["language"], "en");
    // A file and a poll exclude each other, also if one of them only stays.
    let refused = json!({"poll":poll(json!(["a","b"]))}).to_string();
    mutate("PUT", &id, 1, &refused, &[422]);
    assert_eq!(read(&id, 1, 200), before);

    let form = "spoiler_text=Fog&language=pt-BR&sensitive=false&media_ids[]=2";
    let answer = mutate("PUT", &id, 1, form, &[200]);
    assert_eq!(answer["spoiler_text"], "Fog");
    assert_eq!(answer["language"], "pt-BR");
    assert_eq!(answer["media_attachments"][0]["id"], "2");
    assert_eq!(answer["content"], "<p>repeated</p>");

    // Moderators can mark all files of a profile. Neither an edit nor the
    // answer to it hides that from the author.
    sqlx::query(
        "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
                 VALUES($1,$2,'sensitive','test')",
    )
    .bind(alice)
    .bind(bob)
    .execute(&mut admin)
    .await
    .unwrap();
    let marked = read(&id, 1, 200);
    assert_eq!(marked["sensitive"], true);
    let answer = mutate("PUT", &id, 1, r#"{"sensitive":false}"#, &[200]);
    assert_eq!(answer, marked);

    let mut expected = marked;
    expected.as_object_mut().unwrap().remove("content");
    expected["text"] = json!("repeated");
    assert_eq!(mutate("DELETE", &id, 1, "", &[200]), expected);
    read(&id, 1, 404);
    read(&format!("{id}/source"), 1, 404);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn edit_access() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut admin, [alice, bob, carol]) = local_accounts().await;
    defer_home(&mut admin).await;
    grant(&mut admin, alice, 1, "write").await;
    grant(&mut admin, bob, 2, "write").await;
    grant(&mut admin, carol, 6, "write").await;
    sql(
        &mut admin,
        "UPDATE fedis.user_tokens SET scopes=ARRAY['read','write','follow']",
    )
    .await;
    // 3 only writes and 5 only reads for Alice. 4 is Bob as an editor of
    // Alice's profile.
    grant(&mut admin, alice, 3, "write:statuses").await;
    grant(&mut admin, alice, 5, "read:statuses").await;
    grant_editor(&mut admin, alice, bob).await.unwrap();
    let source = |id: &str, key, code| read(&format!("{id}/source"), key, code);
    let edit =
        |id: &str, key, body: Value, code| mutate("PUT", id, key, &body.to_string(), &[code]);

    let text = "a < b\n\n #Tag  @bob";
    let open = publish(
        1,
        json!({"status":text,"visibility":"public","spoiler_text":"<i>"}),
    );
    let open = id(&open);
    let expected = json!({"id":open,"text":text,"spoiler_text":"<i>"});
    for key in [1, 4, 5] {
        assert_eq!(source(&open, key, 200), expected);
    }
    source(&open, 0, 401);
    source(&open, 9, 401);
    source(&open, 3, 403);
    source(&open, 2, 404);
    source("7", 1, 404);
    source("x", 1, 404);
    let boost = send(&format!("/api/v1/statuses/{open}/reblog"), 1, "", "boost");
    source(&id(&boost), 1, 404);
    edit(&id(&boost), 1, json!({"status":"boost"}), 404);
    mutate("DELETE", &id(&boost), 1, "", &[404]);

    // A token that cannot read learns nothing but the ID.
    let bare = json!({"id":open});
    assert_eq!(edit(&open, 3, json!({"status":"quiet"}), 200), bare);
    assert_eq!(edit(&open, 3, json!({}), 200), bare);
    let answer = edit(&open, 4, json!({"language":"de"}), 200);
    assert_eq!(answer, read(&open, 4, 200));
    assert_eq!(answer["content"], "<p>quiet</p>");
    edit(&open, 5, json!({"language":"de"}), 403);
    edit(&open, 2, json!({"language":"de"}), 404);

    // The audience and the other facts of a post are fixed.
    let answer = publish(
        1,
        json!({"status":"answer","visibility":"unlisted","in_reply_to_id":open,
            "quoted_status_id":open,"quote_approval_policy":"public"}),
    );
    let reply = id(&answer);
    for facts in [
        json!({"visibility":"public"}),
        json!({"visibility":"private"}),
        json!({"in_reply_to_id":reply}),
        json!({"quoted_status_id":reply}),
        json!({"quote_approval_policy":"nobody"}),
    ] {
        let mut body = facts;
        body["status"] = json!("changed");
        edit(&reply, 1, body, 422);
    }
    assert_eq!(read(&reply, 1, 200)["edited_at"], Value::Null);
    let same = json!({"status":"changed","visibility":"unlisted","in_reply_to_id":open,
        "quoted_status_id":open,"quote_approval_policy":"public"});
    let changed = edit(&reply, 1, same, 200);
    for name in ["visibility", "in_reply_to_id", "quote", "quote_approval"] {
        assert_eq!(changed[name], answer[name]);
    }
    edit(&open, 1, json!({"in_reply_to_id":reply}), 422);
    edit(&open, 1, json!({"quoted_status_id":reply}), 422);
    edit(&open, 1, json!({"quote_approval_policy":"public"}), 422);

    // Limited audiences. An editor can read posts for followers with a
    // permission of their own, but only managers edit them.
    let closed = id(&publish(
        1,
        json!({"status":"closed","visibility":"private","recipient_ids":[carol.to_string()]}),
    ));
    let direct = id(&publish(
        1,
        json!({"status":"direct","visibility":"direct","recipient_ids":[carol.to_string()]}),
    ));
    for post in [&closed, &direct] {
        read(post, 6, 200);
        for key in [2, 4, 6] {
            source(post, key, 404);
        }
        for key in [2, 6] {
            edit(post, key, json!({"status":"x"}), 404);
        }
        edit(post, 4, json!({"status":"x"}), 403);
        assert_eq!(source(post, 5, 200)["spoiler_text"], "");
    }
    // Elk states a policy here that Fedis never keeps.
    let body = json!({"spoiler_text":"w","visibility":"private","quote_approval_policy":"public"});
    let answer = edit(&closed, 1, body, 200);
    assert_eq!(answer["visibility"], "private");
    assert_eq!(answer["mentions"], json!([]));
    assert_eq!(read(&closed, 6, 200)["spoiler_text"], "w");
    let answer = edit(&direct, 1, json!({"language":"de"}), 200);
    assert_eq!(answer["mentions"][0]["id"], carol.to_string());
    assert_eq!(read(&direct, 6, 200)["language"], "de");
    // Outside this test each change ends the tokens of the member.
    let allow = async |admin: &mut sqlx::PgConnection, permission: &str, allowed: bool| {
        let change = format!(
            "SET session_replication_role=replica;
             INSERT INTO fedis.membership_permissions
                SELECT id,'{permission}',{allowed} FROM fedis.account_memberships WHERE role='editor'
                ON CONFLICT(membership_id,permission) DO UPDATE SET allowed=excluded.allowed;
             RESET session_replication_role;"
        );
        sql(admin, &change).await;
    };
    allow(&mut admin, "read_followers_only", true).await;
    read(&closed, 4, 200);
    allow(&mut admin, "edit_unlisted", false).await;
    allow(&mut admin, "read_direct", true).await;
    read(&direct, 4, 200);
    for post in [&closed, &reply, &direct] {
        source(post, 4, 403);
        edit(post, 4, json!({"status":"x"}), 403);
        mutate("DELETE", post, 4, "", &[403]);
    }
    allow(&mut admin, "send_direct", true).await;
    assert_eq!(source(&direct, 4, 200)["text"], "direct");
    assert_eq!(
        edit(&direct, 4, json!({"status":"team"}), 200)["language"],
        "de"
    );
    allow(&mut admin, "read_direct", false).await;
    source(&direct, 4, 404);
    edit(&direct, 4, json!({"status":"blind"}), 403);
    mutate("DELETE", &direct, 4, "", &[403]);
    assert_eq!(source(&direct, 1, 200)["text"], "team");
    // No other audience belongs to a local post.
    let others: bool = sqlx::query_scalar(
        "SELECT bool_or(fedis.may_edit(user_id,id,account_id,'limited')) FROM fedis.account_memberships",
    )
    .fetch_one(&mut admin)
    .await
    .unwrap();
    assert!(!others);
    source(&open, 4, 200);

    // Two edits of different fields both count.
    sql(&mut admin, "DELETE FROM fedis.abuse_counts").await;
    let shared = id(&publish(1, json!({"status":"0","visibility":"public"})));
    std::thread::scope(|scope| {
        scope.spawn(|| edit(&shared, 1, json!({"spoiler_text":"both"}), 200));
        scope.spawn(|| edit(&shared, 4, json!({"language":"fr"}), 200));
    });
    let both = read(&shared, 1, 200);
    assert_eq!(
        (&both["spoiler_text"], &both["language"]),
        (&json!("both"), &json!("fr"))
    );
    assert_eq!(versions(&shared).len(), 3);

    // The last possible version. Repeating it still succeeds.
    for version in 4..=64 {
        sqlx::query("SELECT fedis.edit_status($1,token_digest,$2) FROM fedis.user_tokens WHERE scopes=ARRAY['write:statuses']")
            .bind(shared.parse::<i64>().unwrap()).bind(version.to_string()).execute(&mut admin).await.unwrap();
    }
    let last = read(&shared, 1, 200);
    assert_eq!(edit(&shared, 1, json!({"status":"64"}), 200), last);
    edit(&shared, 1, json!({"status":"65"}), 422);
    edit(&shared, 1, json!({"language":"en"}), 422);
    assert_eq!(read(&shared, 1, 200), last);
    assert_eq!(versions(&shared).len(), 64);
    assert_eq!(mutate("DELETE", &shared, 4, "", &[200])["text"], "64");

    // A deletion returns the version it removes, whoever comes first.
    for _ in 0..6 {
        sql(&mut admin, "DELETE FROM fedis.abuse_counts").await;
        let raced = id(&publish(1, json!({"status":"calm","visibility":"public"})));
        let (edited, deleted) = std::thread::scope(|scope| {
            let edited =
                scope.spawn(|| mutate("PUT", &raced, 1, r#"{"status":"racing"}"#, &[200, 404]));
            let deleted = mutate("DELETE", &raced, 4, "", &[200]);
            (edited.join().unwrap(), deleted)
        });
        let won = edited["error"].is_null();
        assert_eq!(deleted["text"], if won { "racing" } else { "calm" });
        assert!(deleted.get("content").is_none());
        source(&raced, 1, 404);
    }
    assert_eq!(
        mutate("DELETE", &closed, 3, "", &[200]),
        json!({"id":closed})
    );
    assert_eq!(mutate("DELETE", &open, 3, "", &[200]), bare);
    mutate("DELETE", &open, 1, "", &[404]);
    assert_eq!(read(&reply, 1, 200)["quote"]["quoted_status"], Value::Null);
}

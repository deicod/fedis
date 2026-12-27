use super::*;
use serde_json::{Value, json};

const RULES: &str = "/api/v1/admin/domain_blocks";
const BASE: &str = "https://one.test";

async fn appoint(db: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(
        "UPDATE fedis.oauth_applications SET scopes=scopes||ARRAY['admin:read','admin:write'];
         SELECT fedis.set_staff(m.user_id,m.id,ARRAY['instance_admin'],ARRAY['instance'])
         FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
         WHERE a.username='alice';",
    )
    .execute(&mut *db)
    .await?;
    let alice: i64 = sqlx::query_scalar("SELECT id FROM fedis.accounts WHERE username='alice'")
        .fetch_one(&mut *db)
        .await?;
    grant(db, alice, 1, "admin:read").await;
    sqlx::query(
        "UPDATE fedis.issued_tokens SET scopes=ARRAY['admin:read','admin:write']
         WHERE code_digest=decode(repeat('01',32),'hex')",
    )
    .execute(db)
    .await?;
    Ok(())
}

fn change(
    method: &str,
    suffix: &str,
    bearer: u8,
    body: &Value,
    revision: Option<i64>,
    expected: u16,
) -> Value {
    let mut socket = TcpStream::connect(HTTP).unwrap();
    socket.set_read_timeout(Some(LIMIT)).unwrap();
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let length = body.len();
    let guard = revision
        .map(|r| format!("X-Domain-Revision: {r}\r\n"))
        .unwrap_or_default();
    write!(
        socket,
        "{method} {RULES}{suffix} HTTP/1.1\r\nHost: one.test\r\nAuthorization: Bearer {bearer:064x}\r\nContent-Type: application/json\r\n{guard}Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
    ).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(
        headers.starts_with(&format!("HTTP/1.1 {expected} ")),
        "{response}"
    );
    assert!(headers.contains("cache-control: no-store"));
    serde_json::from_str(body).unwrap()
}

fn ids(page: &Value) -> Vec<i64> {
    page.as_array()
        .unwrap()
        .iter()
        .map(|rule| rule["id"].as_str().unwrap().parse().unwrap())
        .collect()
}

fn following(headers: &str, rel: &str) -> Option<String> {
    let link = headers
        .lines()
        .find_map(|line| line.strip_prefix("link: "))?;
    let suffix = format!(">; rel=\"{rel}\"");
    for part in link.split(", ") {
        if let Some(target) = part.strip_suffix(&suffix) {
            return target.strip_prefix(&format!("<{BASE}")).map(str::to_owned);
        }
    }
    None
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn domain_rule_pages_and_preview() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    appoint(&mut db).await?;
    sqlx::query(
        "SELECT fedis.set_staff(m.user_id,m.id,ARRAY['manage_domain'],ARRAY['xn--bcher-kva.test'])
         FROM fedis.account_memberships m WHERE m.account_id=$1",
    )
    .bind(bob)
    .execute(&mut db)
    .await?;
    grant(&mut db, bob, 2, "admin:read").await;
    grant(&mut db, bob, 3, "admin:write").await;

    // A small page before the thousand-rule walk.
    let parent = change(
        "POST",
        "",
        1,
        &json!({
            "domain":"BÜCHER.test.", "private_comment":"staff note", "public_comment":"public note",
            "reject_reports":true, "obfuscate":true
        }),
        None,
        200,
    );
    let parent_id = parent["id"].as_str().unwrap();
    use sha2::{Digest, Sha256};
    assert_eq!(
        parent,
        json!({
            "id":parent_id, "domain":"xn--bcher-kva.test", "severity":"silence",
            "digest":hex::encode(Sha256::digest("xn--bcher-kva.test")),
            "created_at":parent["created_at"], "source":"manual", "revision":1,
            "reject_media":false, "reject_reports":true, "obfuscate":true,
            "private_comment":"staff note", "public_comment":"public note"
        })
    );
    let created = parent["created_at"].as_str().unwrap();
    assert_eq!(created.len(), 24);
    assert!(created.ends_with('Z'));
    let item = format!("/{parent_id}");
    assert_eq!(feed(&format!("{RULES}{item}"), 1, 200).1, parent);
    assert_eq!(feed(&format!("{RULES}?limit=2"), 1, 200).1, json!([parent]));
    let child = change(
        "POST",
        "",
        1,
        &json!({
            "domain":"chat.xn--bcher-kva.test", "severity":"noop",
            "reject_media":true, "private_comment":"child note"
        }),
        None,
        200,
    );
    let child_item = format!("/{}", child["id"].as_str().unwrap());
    change("POST", "", 1, &json!({"domain":"bücher.test"}), None, 409);
    change("POST", "", 1, &json!({"domain":"one.test"}), None, 422);
    change(
        "POST",
        "",
        1,
        &json!({"domain":"test","severity":"suspend"}),
        None,
        422,
    );
    feed(&format!("{RULES}{child_item}"), 2, 404);
    change(
        "PUT",
        &child_item,
        3,
        &json!({"severity":"suspend"}),
        Some(1),
        404,
    );
    let changed = change(
        "PUT",
        &item,
        1,
        &json!({"severity":"suspend"}),
        Some(1),
        200,
    );
    assert_eq!(changed["revision"], 2);
    assert_eq!(changed["private_comment"], parent["private_comment"]);
    assert_eq!(changed["public_comment"], parent["public_comment"]);
    change("PUT", &item, 1, &json!({"severity":"noop"}), Some(1), 409);
    change("DELETE", &item, 1, &Value::Null, Some(1), 409);

    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids(id,actor_uri) VALUES
            (75000,'https://xn--bcher-kva.test/users/a'),(75001,'https://chat.xn--bcher-kva.test/users/b'),
            (75002,'https://notxn--bcher-kva.test/users/c'),(75003,'https://other.test/users/d');
         INSERT INTO fedis.accounts(id,kind,username) SELECT id,'remote','sample'
            FROM fedis.account_ids WHERE id BETWEEN 75000 AND 75003;",
    ).execute(&mut db).await?;
    sqlx::query(
        "INSERT INTO fedis.local_follows(follower,followed,active) VALUES
        ($1,75000,true),($1,75001,true),($1,75002,true),($2,75001,false),(75003,75001,true)",
    )
    .bind(alice)
    .bind(carol)
    .execute(&mut db)
    .await?;
    let preview = format!("{RULES}/preview?domain=chat.B%C3%BCcher.test");
    let scoped = feed(&preview, 2, 200).1;
    assert_eq!(scoped["complete"], false);
    assert_eq!(
        scoped["rules"],
        json!([{
            "id":parent_id,"domain":"xn--bcher-kva.test","severity":"suspend",
            "reject_media":false,"reject_reports":true
        }])
    );
    assert_eq!(scoped["local_follows"], Value::Null);
    feed(&format!("{preview}&count_follows=1"), 2, 404);
    let check = feed(&format!("{preview}&count_follows=1"), 1, 200).1;
    assert_eq!(check["complete"], true);
    assert_eq!(check["rules"][0]["id"], parent["id"]);
    assert_eq!(check["rules"][1]["id"], child["id"]);
    assert_eq!(check["rules"][1]["reject_media"], true);
    assert_eq!(check["local_follows"], 1);
    let check = feed(
        &format!("{RULES}/preview?domain=xn--bcher-kva.test&count_follows=1"),
        2,
        200,
    )
    .1;
    assert_eq!(check["local_follows"], 2);
    feed(
        &format!("{RULES}/preview?domain=one.test&count_follows=1"),
        1,
        422,
    );

    sqlx::query(
        "INSERT INTO fedis.domain_rules(domain,severity,created_by,reject_media,reject_reports,
          obfuscate,private_comment,public_comment)
         SELECT 'peer-'||n||'.test','noop',1,false,false,false,'','' FROM generate_series(1,998) n",
    )
    .execute(&mut db)
    .await?;
    assert_eq!(ids(&feed(RULES, 1, 200).1).len(), 100);
    assert_eq!(
        ids(&feed(&format!("{RULES}?limit=501"), 1, 200).1).len(),
        500
    );
    assert_eq!(
        ids(&feed(&format!("{RULES}?limit=500"), 2, 200).1),
        ids(&json!([parent]))
    );
    let searched = feed(&format!("{RULES}?q=B%C3%9CCHER.test&limit=1"), 1, 200);
    let next = following(&searched.0, "next").unwrap();
    assert!(next.contains("q=xn--bcher-kva.test"));
    assert_eq!(ids(&feed(&next, 1, 200).1), ids(&json!([parent])));

    let expected: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM fedis.domain_rules ORDER BY id DESC")
            .fetch_all(&mut db)
            .await?;
    for (go, initial, rel) in [
        (false, format!("{RULES}?limit=127"), "next"),
        (true, format!("{RULES}?limit=127&min_id=0"), "prev"),
    ] {
        let mut next = Some(initial);
        let mut all = vec![];
        while let Some(path) = next {
            let (headers, page) = feed(&path, 1, 200);
            let mut here = ids(&page);
            assert!(here.windows(2).all(|pair| pair[0] > pair[1]));
            if go {
                here.reverse();
            }
            all.extend(here);
            assert!(all.len() <= 1000);
            next = following(&headers, rel);
        }
        if go {
            all.reverse();
        }
        assert_eq!(all, expected);
    }
    let middle = expected[500];
    assert_eq!(
        ids(&feed(&format!("{RULES}?since_id={middle}&limit=2"), 1, 200).1),
        expected[..2]
    );
    assert_eq!(
        ids(&feed(
            &format!(
                "{RULES}?since_id={}&min_id={middle}&max_id={}&limit=2",
                expected[0], expected[497]
            ),
            1,
            200
        )
        .1),
        expected[498..500]
    );
    for invalid in ["limit=0", "max_id=no", "limit=2&limit=4", "min_id=-1"] {
        feed(&format!("{RULES}?{invalid}"), 1, 400);
    }
    assert_eq!(
        change("DELETE", &item, 1, &Value::Null, Some(2), 200),
        json!({})
    );
    feed(&format!("{RULES}{item}"), 1, 404);
    assert!(sqlx::query_scalar::<_, bool>("SELECT count(*)>10 AND
        bool_and(actor_user_id IS NOT NULL AND e::text NOT LIKE '%staff note%'
            AND e::text NOT LIKE '%child note%' AND e::text NOT LIKE '%public note%')
        FROM fedis.audit_events e WHERE action IN ('list_domains','read_domain','preview_domain','manage_domain')")
        .fetch_one(&mut db).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn domain_levels_in_feeds_and_streams() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, _, _]) = local_accounts().await;
    appoint(&mut db).await?;
    grant(&mut db, alice, 2, "read").await;
    grant(&mut db, alice, 3, "write").await;
    sqlx::raw_sql(
        "INSERT INTO fedis.account_ids VALUES (75000,'https://chat.peer.test/actor');
         INSERT INTO fedis.accounts(id,kind,username) VALUES(75000,'remote','peer');",
    )
    .execute(&mut db)
    .await?;
    sqlx::query("INSERT INTO fedis.local_follows(follower,followed,active) VALUES($1,75000,true)")
        .bind(alice)
        .execute(&mut db)
        .await?;
    let mut stream = event_stream::open("user", 2);
    let mut item = String::new();
    let mut previous: Option<String> = None;
    for (phase, level) in [None, Some("noop"), Some("silence"), Some("suspend"), None]
        .into_iter()
        .enumerate()
    {
        let visible = level != Some("suspend");
        let discovered = matches!(level, None | Some("noop"));
        match (phase, level) {
            (0, _) => {}
            (1, Some(level)) => {
                let rule = change(
                    "POST",
                    "",
                    1,
                    &json!({
                        "domain":"peer.test", "severity":level
                    }),
                    None,
                    200,
                );
                item = format!("/{}", rule["id"].as_str().unwrap());
            }
            (_, Some(level)) => {
                change(
                    "PUT",
                    &item,
                    1,
                    &json!({"severity":level}),
                    Some(phase as i64 - 1),
                    200,
                );
            }
            (_, None) => {
                change("DELETE", &item, 1, &Value::Null, Some(3), 200);
            }
        }
        let public = "/api/v1/timelines/public?remote=true";
        let home = "/api/v1/timelines/home";
        let includes = |path, key, id: &str| {
            feed(path, key, 200)
                .1
                .as_array()
                .unwrap()
                .iter()
                .any(|post| post["id"] == id)
        };
        if let Some(id) = previous.as_deref() {
            assert_eq!(includes(public, 0, id), discovered, "{level:?}");
            assert_eq!(includes(home, 2, id), visible, "{level:?}");
        }
        let number = 81000 + phase as i64;
        let id = number.to_string();
        // The socket sees the ordinary publication event of this stored peer post.
        sqlx::query(
            "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience)
             VALUES($1,75000,'https://chat.peer.test/note/'||$1::bigint,'https://chat.peer.test/note/'||$1::bigint,
                 now(),now(),'peer post','public')",
        )
        .bind(number)
        .execute(&mut db)
        .await?;
        let marker = format!("marker-{phase}");
        let marker = status_http::send(
            "/api/v1/statuses",
            3,
            &format!("status={marker}&visibility=public"),
            &marker,
        );
        if visible {
            let shown = status_http::read(&id, 2, 200);
            event_stream::event(&mut stream, "update", &shown.to_string());
        }
        // Receiving the later local update proves we progressed past the peer update.
        let fence = status_http::read(marker["id"].as_str().unwrap(), 2, 200);
        event_stream::event(&mut stream, "update", &fence.to_string());
        assert_eq!(includes(public, 0, &id), discovered, "{level:?}");
        assert_eq!(includes(home, 2, &id), visible, "{level:?}");
        previous = Some(id);
    }
    Ok(())
}

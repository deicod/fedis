use super::{staff::ADMIN, *};

const LOG: &str = "/api/v1/admin/action_logs";
const REMOVED: i64 = i64::MAX;
const INSPECTIONS: &str = "SELECT count(*) FROM fedis.audit_events WHERE action='list_audit'";

fn neighbor(answer: &Answer, rel: &str) -> Option<String> {
    let tail = format!(">; rel=\"{rel}\"");
    let link = answer
        .link
        .as_deref()?
        .split(", ")
        .find_map(|part| part.strip_prefix("<https://one.test")?.strip_suffix(&tail))?;
    Some(link.to_owned())
}

fn last_offset(answer: &Answer) -> i64 {
    assert_eq!(answer.status, 200);
    answer.body.as_array().unwrap().last().unwrap()["id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn audit_log_limits_reads_to_live_grants_and_records_safe_pages() {
    let mut f = fixture().await;
    let subject = REMOVED.to_string();
    let other = REMOVED - 1;
    let spare = (REMOVED - 2).to_string();
    let actor = f.alex.to_string();
    let staff = f
        .settings_desk(
            "auditor",
            &[
                ("read_audit", &subject),
                ("read_audit", &actor),
                ("read_audit", &spare),
                ("read_audit", "9223372036854775808"),
            ],
        )
        .await;
    assert!(
        f.check("SELECT NOT EXISTS (SELECT FROM fedis.users WHERE id=9223372036854775807)")
            .await
    );
    let event: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.audit_events(occurred_at,actor_user_id,target_user_id,case_id,action,reason_code,
            old_state,new_state,inspected_id)
         VALUES ('2001-02-03T04:05:06Z',$1,$2,123,'read_evidence','inspection',
            '{\"comment\":\"case comment\",\"evidence\":\"private evidence\"}',
            '{\"target\":456,\"message\":\"private message\",\"password\":\"synthetic secret\"}',789) RETURNING id",
    ).bind(f.alex).bind(REMOVED).fetch_one(&mut f.admin).await.unwrap();
    sqlx::query("INSERT INTO fedis.audit_events(occurred_at,actor_user_id,target_user_id,action,reason_code)
        VALUES ('2001-02-03T04:05:06Z',$1,$2,'read_evidence','inspection')")
        .bind(f.alex).bind(other).execute(&mut f.admin).await.unwrap();

    assert_eq!(f.send("GET", LOG, &[], "").await.status, 401);
    for method in ["POST", "PUT", "PATCH", "DELETE", "HEAD"] {
        assert_eq!(f.api(method, LOG, &staff, "").await.status, 405, "{method}");
    }
    assert_eq!(
        f.api("GET", &format!("{LOG}?target_user_id={other}"), &staff, "")
            .await
            .status,
        403
    );
    for query in [
        "action=read%20report",
        "action=resolve&action=reopen",
        "from=2001-02-30",
        "to=2000-01-01&from=2001-01-01",
        "target_user_id=9223372036854775808",
        "max_id=-1",
    ] {
        assert_eq!(
            f.api("GET", &format!("{LOG}?{query}"), &staff, "")
                .await
                .status,
            400,
            "{query}"
        );
    }
    assert_eq!(f.count(INSPECTIONS).await, 0);

    let filter =
        format!("actor_user_id={actor}&action=read_evidence&from=2001-02-03&to=2001-02-04");
    let page = f.api("GET", &format!("{LOG}?{filter}"), &staff, "").await;
    assert_eq!((page.status, page.link), (200, None));
    assert_eq!(
        page.body,
        json!([{"id":event.to_string(),"created_at":"2001-02-03T04:05:06.000Z",
        "action":"read_evidence","actor_user_id":actor,"target_user_id":subject,
        "case_id":"123","case_exists":false,"account_id":"456","account_exists":false,
        "item_id":"789","detail":null}])
    );
    let inspected: Value = sqlx::query_scalar::<_, String>(
        "SELECT new_state::text FROM fedis.audit_events WHERE action='list_audit' AND target_user_id=$1",
    ).bind(f.alex).fetch_one(&mut f.admin).await.map(|row| serde_json::from_str(&row).unwrap()).unwrap();
    assert_eq!(inspected, json!({"events":[event]}));

    for query in [
        format!("target_user_id={spare}"),
        format!("{filter}&max_id={event}"),
        "action=read_evidence&to=2001-02-03T06%3A05%3A06%2B02%3A00".to_owned(),
    ] {
        let empty = f.api("GET", &format!("{LOG}?{query}"), &staff, "").await;
        assert_eq!(
            (empty.status, empty.body, empty.link),
            (200, json!([]), None)
        );
    }
    assert_eq!(f.count(INSPECTIONS).await, 4);
    assert_eq!(f.count(r#"SELECT count(*) FROM fedis.audit_events WHERE action='list_audit' AND new_state='{"events":[]}'"#).await, 3);

    f.run(
        "ALTER TABLE fedis.audit_events ADD CONSTRAINT fail_inspection
        CHECK (action<>'list_audit') NOT VALID",
    )
    .await;
    let failed = f.api("GET", &format!("{LOG}?{filter}"), &staff, "").await;
    assert_eq!(
        (failed.status, failed.body, failed.link),
        (503, json!({"error":"Service Unavailable"}), None)
    );
    assert_eq!(f.count(INSPECTIONS).await, 4);
    f.run("ALTER TABLE fedis.audit_events DROP CONSTRAINT fail_inspection")
        .await;

    let app = f
        .send(
            "POST",
            "/api/v1/apps",
            &[JSON],
            &json!({"client_name":"Audit reader",
        "redirect_uris":"https://a.test/","scopes":"admin:read:audit admin:read:reports"})
            .to_string(),
        )
        .await;
    assert_eq!(app.status, 200);
    let id: i64 = app.body["id"].as_str().unwrap().parse().unwrap();
    let exact = "1".repeat(64);
    let reports = "2".repeat(64);
    for (token, scope) in [
        (&exact, "admin:read:audit"),
        (&reports, "admin:read:reports"),
    ] {
        sqlx::query("INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
            VALUES ($1,$1,$2,$3,0,'https://a.test/',ARRAY[$4::text])")
            .bind(digest(token)).bind(f.members[1]).bind(id).bind(scope).execute(&mut f.admin).await.unwrap();
    }
    assert_eq!(f.api("GET", LOG, &reports, "").await.status, 403);
    assert_eq!(
        f.api("GET", &format!("{LOG}?{filter}"), &exact, "")
            .await
            .body,
        page.body
    );
    f.appoint(None, &[]).await;
    assert_eq!(f.api("GET", LOG, &exact, "").await.status, 401);
    assert_eq!(f.count(INSPECTIONS).await, 5);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn audit_log_pages_100000_events_while_new_events_arrive() {
    let mut f = fixture().await;
    let staff = f.settings_desk("full audit", ADMIN).await;
    let seeded = sqlx::query("INSERT INTO fedis.audit_events(occurred_at,actor_user_id,target_user_id,action,reason_code)
        SELECT '2001-01-01'::timestamptz + n * interval '1 minute', $1, $1, 'read_account','inspection'
        FROM generate_series(1,100000) n")
        .bind(f.alex).execute(&mut f.admin).await.unwrap().rows_affected();
    assert_eq!(seeded, 100000);

    let path = format!(
        "{LOG}?actor_user_id={}&action=read_account&from=2001-01-01&since_id=1&limit=40",
        f.alex
    );
    let first = f.api("GET", &path, &staff, "").await;
    assert_eq!(first.status, 200);
    assert_eq!(first.body.as_array().unwrap().len(), 40);
    assert!(neighbor(&first, "prev").is_none());
    let next = neighbor(&first, "next").unwrap();
    assert_eq!(next, format!("{path}&max_id={}", last_offset(&first)));

    // Both the inspection and new staff work have committed since the first read.
    let account: i64 = sqlx::query_scalar("SELECT id FROM fedis.accounts WHERE username='band'")
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    let read = f
        .api(
            "GET",
            &format!("/api/v1/admin/accounts/{account}"),
            &staff,
            "",
        )
        .await;
    assert_eq!(read.status, 200);
    let second = f.api("GET", &next, &staff, "").await;
    assert_eq!(last_offset(&second), last_offset(&first) - 40);
    assert_eq!(second.body[0]["id"], (last_offset(&first) - 1).to_string());
    let previous = neighbor(&second, "prev").unwrap();
    assert_eq!(f.api("GET", &previous, &staff, "").await.body, first.body);
    assert_eq!(
        f.api("GET", &path, &staff, "").await.body[0]["account_id"],
        account.to_string()
    );

    let grant = REMOVED.to_string();
    let scoped = f
        .settings_desk("audit one subject", &[("read_audit", &grant)])
        .await;
    let page = f.api("GET", LOG, &scoped, "").await;
    assert_eq!((page.status, page.body, page.link), (200, json!([]), None));
    assert_eq!(f.count(INSPECTIONS).await, 5);
}

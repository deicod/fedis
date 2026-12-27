//! Staff alerts through the report API, worker, both inboxes and the stream.
use super::{
    cases::{CAROL, appoint, staff},
    relationships::{act, link, sql},
    *,
};
use fedis::live::{Change, Channel, Router, Update};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::timeout;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

const INBOX: &str = "/api/v1/notifications";
const GROUPS: &str = "/api/v2/notifications";
const JSON: &str = "application/json";

fn report(key: u8, target: i64, description: &str) -> i64 {
    let body = json!({"account_id":target.to_string(), "comment":description}).to_string();
    let (status, answer) = act("/api/v1/reports", JSON, &body, key);
    assert_eq!(status, 200);
    answer["id"].as_str().unwrap().parse().unwrap()
}

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

async fn stream(key: u8) -> Socket {
    connect_async(format!(
        "ws://{HTTP}/api/v1/streaming?stream=user:notification&access_token={key:064x}"
    ))
    .await
    .unwrap()
    .0
}

async fn received(stream: &mut Socket) -> Value {
    let frame = timeout(LIMIT, stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert_eq!(event["event"], "notification");
    serde_json::from_str(event["payload"].as_str().unwrap()).unwrap()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn staff_report_alerts() -> Result<(), sqlx::Error> {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, bob, carol, dora], _) =
        staff(|[alice, _]| vec![("read_report", alice)]).await;
    grant_editor(&mut db, carol, bob).await?;
    grant(&mut db, dora, 8, "read").await;
    super::mutes::settle(&mut db).await;
    sql(&mut db, "DELETE FROM fedis.notifications").await;
    sql(
        &mut db,
        "CREATE FUNCTION public.hold_report_alerts() RETURNS trigger LANGUAGE plpgsql AS $$
        BEGIN NEW.run_at := clock_timestamp() + interval '1 day'; RETURN NEW; END $$;
        CREATE TRIGGER hold_report_alerts BEFORE INSERT ON fedis.jobs FOR EACH ROW
        WHEN (NEW.kind='admin.report') EXECUTE FUNCTION public.hold_report_alerts()",
    )
    .await;
    let normal = |source: i64| {
        sqlx::query_scalar(
            "INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id)
            VALUES($1,'follow_request',$2,$3) RETURNING id",
        )
        .bind(carol)
        .bind(source)
        .bind(bob)
    };
    // The old entry already exists when streams subscribe.
    sql(&mut db, "SET session_replication_role=replica").await;
    let older: i64 = normal(70000).fetch_one(&mut db).await?;
    sql(&mut db, "RESET session_replication_role").await;
    let (mut owner, mut teammate, mut scoped) = tokio::join!(stream(3), stream(4), stream(8));

    let submitted = std::thread::scope(|s| {
        (0..12)
            .map(|_| s.spawn(|| report(2, alice, "synthetic private report")))
            .collect::<Vec<_>>()
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect::<std::collections::BTreeSet<_>>()
    });
    assert_eq!(submitted.len(), 12);
    let queued: Vec<i64> =
        sqlx::query_scalar("SELECT work_id FROM fedis.jobs WHERE kind='admin.report'")
            .fetch_all(&mut db)
            .await?;
    assert_eq!(queued.len(), 1);
    let case = queued[0];
    assert!(submitted.contains(&case));
    let (_, closed) = act(
        &format!("/api/v1/admin/reports/{case}/resolve"),
        JSON,
        "",
        CAROL,
    );
    assert_eq!(closed["action_taken"], true);
    let case = case.to_string();
    let other = report(1, bob, "another synthetic case").to_string();
    sql(
        &mut db,
        "UPDATE fedis.jobs SET run_at=clock_timestamp() WHERE kind='admin.report'",
    )
    .await;
    timeout(LIMIT, async {
        loop {
            if sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM fedis.notifications WHERE kind='admin.report'",
            )
            .fetch_one(&mut db)
            .await
            .unwrap()
                == 3
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let newer: i64 = normal(70001).fetch_one(&mut db).await?;
    assert_eq!(received(&mut teammate).await["id"], newer.to_string());
    let visible = received(&mut scoped).await;
    assert_eq!(visible["report"]["id"], case);
    let owned = [received(&mut owner).await, received(&mut owner).await];
    assert!(owned.iter().any(|entry| entry["report"]["id"] == case));
    assert!(owned.iter().any(|entry| entry["report"]["id"] == other));

    let (headers, page) = feed(&format!("{INBOX}?limit=2"), 4, 200);
    assert_eq!(
        [&page[0]["id"], &page[1]["id"]],
        [&json!(newer.to_string()), &json!(older.to_string())]
    );
    assert!(
        feed(&link(&headers, "next"), 4, 200)
            .1
            .as_array()
            .unwrap()
            .is_empty()
    );
    let (headers, groups) = feed(&format!("{GROUPS}?limit=2"), 4, 200);
    assert_eq!(groups["notification_groups"].as_array().unwrap().len(), 2);
    assert!(
        feed(&link(&headers, "next"), 4, 200).1["notification_groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    for path in [INBOX, GROUPS] {
        assert_eq!(feed(&format!("{path}/unread_count"), 4, 200).1["count"], 2);
        assert_eq!(
            feed(&format!("{path}/unread_count?types[]=admin.report"), 4, 200).1["count"],
            0
        );
        assert_eq!(
            feed(&format!("{path}/unread_count?types[]=admin.report"), 8, 200).1["count"],
            1
        );
    }

    let main = owned
        .iter()
        .find(|entry| entry["report"]["id"] == case)
        .unwrap();
    let id = main["id"].as_str().unwrap();
    let key = main["group_key"].as_str().unwrap();
    assert_eq!(key, format!("ungrouped-{id}"));
    assert_eq!(main["account"]["id"], "-99");
    assert_eq!(main["report"]["comment"], "synthetic private report");
    assert_eq!(main["report"]["action_taken"], true);
    assert_eq!(main["report"]["action_taken_at"], closed["action_taken_at"]);
    assert_eq!(main["report"]["target_account"]["id"], alice.to_string());
    assert_eq!(
        cases::keys(&main["report"]),
        [
            "action_taken",
            "action_taken_at",
            "category",
            "collection_ids",
            "comment",
            "created_at",
            "forwarded",
            "id",
            "rule_ids",
            "status_ids",
            "target_account"
        ]
    );

    let detail = format!("{INBOX}/{id}");
    let group = format!("{GROUPS}/{key}");
    let accounts = format!("{group}/accounts");
    assert_eq!(feed(&detail, 3, 200).1, *main);
    let fallback = feed(&format!("{detail}?supported_types[]=mention"), 3, 200).1;
    assert_eq!(fallback["fallback"]["title"], "one.test reported @alice");
    assert!(
        feed(&format!("{detail}?supported_types[]=admin.report"), 3, 200)
            .1
            .get("fallback")
            .is_none()
    );
    let group_fallback = feed(&format!("{group}?supported_types[]=mention"), 3, 200).1;
    let shown = &group_fallback["notification_groups"][0];
    assert_eq!(shown["fallback"], fallback["fallback"]);
    assert_eq!(shown["notifications_count"], 1);
    assert_eq!(shown["report"], main["report"]);
    assert_eq!(shown["sample_account_ids"], json!(["-99"]));
    assert_eq!(group_fallback["accounts"], json!([main["account"]]));
    assert_eq!(feed(&accounts, 3, 200).1, json!([main["account"]]));
    for path in [INBOX, GROUPS] {
        assert_eq!(
            feed(&format!("{path}/unread_count?account_id=-99"), 3, 200).1["count"],
            2
        );
        assert_eq!(
            feed(
                &format!("{path}/unread_count?types[]=admin.report&account_id={bob}"),
                3,
                200
            )
            .1["count"],
            0
        );
    }
    for path in [&detail, &group] {
        feed(path, 4, 404);
    }
    assert_eq!(feed(&accounts, 4, 200).1, json!([]));
    assert_eq!(act(&format!("{detail}/dismiss"), JSON, "", 4).0, 404);
    assert_eq!(act(&format!("{group}/dismiss"), JSON, "", 4).0, 404);
    assert_eq!(act(&format!("{INBOX}/clear"), JSON, "", 4).0, 200);
    assert_eq!(feed(&detail, 3, 200).1, *main);

    let audits = cases::count(&mut db, "action='staff_alerts'").await;
    assert!(audits > 0);
    assert_eq!(
        cases::count(
            &mut db,
            "action='staff_alerts' AND new_state::text LIKE '%synthetic%'"
        )
        .await,
        0
    );
    sql(
        &mut db,
        "REVOKE INSERT ON fedis.audit_events FROM fedis_migrator",
    )
    .await;
    feed(&detail, 3, 503);
    feed(GROUPS, 4, 200);
    sql(
        &mut db,
        "GRANT INSERT ON fedis.audit_events TO fedis_migrator",
    )
    .await;

    let router = Router::new(
        sqlx::PgPool::connect_with(cluster.primary().username("fedis_runtime")).await?,
        "one.test".into(),
    );
    let (connection, writer) = router
        .connect(Sha256::digest(format!("{:064x}", 8)).into())
        .await?;
    router.subscribe(connection, Channel::Notifications).await?;
    let member = sqlx::query_scalar("SELECT id FROM fedis.account_memberships WHERE account_id=$1")
        .bind(dora)
        .fetch_one(&mut db)
        .await?;
    let change = |target, staff_member_id| {
        Update::Batch(vec![Change {
            target,
            staff_member_id,
            recipient_id: Some(dora),
            version: 1,
            event: "notification".into(),
        }])
    };
    let scoped_alert = visible["id"].as_str().unwrap();
    router
        .route(change(scoped_alert.parse().unwrap(), Some(member)))
        .await;

    sql(
        &mut db,
        &format!(
            "SELECT fedis.set_staff(user_id,NULL,ARRAY[]::text[],ARRAY[]::text[])
        FROM fedis.account_memberships WHERE account_id={dora}"
        ),
    )
    .await;
    feed(&format!("{INBOX}/{scoped_alert}"), 8, 404);
    assert_eq!(
        feed(&format!("{GROUPS}/unread_count"), 8, 200).1["count"],
        0
    );
    // The existing subscription still receives ordinary alerts after its
    // appointment ends. A private candidate queued before then goes nowhere.
    let sentinel: i64 = sqlx::query_scalar(
        "INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id)
        VALUES($1,'follow_request',70002,$2) RETURNING id",
    )
    .bind(dora)
    .bind(alice)
    .fetch_one(&mut db)
    .await?;
    router.route(change(sentinel, None)).await;
    let mut delivered = false;
    timeout(
        LIMIT,
        writer.run(async |delivery| {
            let payload: Value = serde_json::from_str(&delivery.payload).unwrap();
            assert_eq!(payload["id"], sentinel.to_string());
            delivered = true;
            Err(())
        }),
    )
    .await
    .unwrap();
    assert!(delivered);
    appoint(&mut db, dora, &[("read_report", alice)]).await;
    assert_eq!(
        feed(&format!("{INBOX}?types[]=admin.report"), 8, 200).1,
        json!([])
    );
    assert_eq!(feed(&detail, 3, 200).1, *main);
    Ok(())
}

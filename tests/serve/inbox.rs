//! What an inbox shows, how fast it answers and how long it keeps an alert
use super::{
    mutes::{publish, settle, world},
    relationships::{link, sql},
    status_http::mutate,
    *,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const LIST: &str = "/api/v1/notifications";
const GROUPS: &str = "/api/v2/notifications";

/// People and posts by number, without the work that usually follows them.
/// Each statement can use the ID of Alice as `me`.
pub(super) async fn seed(db: &mut sqlx::PgConnection, alice: i64, script: &str) {
    let script = script.replace("me()", &alice.to_string());
    sql(
        db,
        &format!("SET session_replication_role=replica; {script}; RESET session_replication_role"),
    )
    .await;
}

/// `n` people of as many servers, beginning with ID `from`
pub(super) fn people(from: i64, n: i64, server: &str) -> String {
    format!(
        "INSERT INTO fedis.account_ids SELECT {from}+i,'https://h'||i||'.{server}/u/'||{from}+i FROM generate_series(0,{n}-1) i;
         INSERT INTO fedis.accounts(id,kind,username) SELECT {from}+i,'remote','p'||{from}+i FROM generate_series(0,{n}-1) i;"
    )
}

pub(super) fn post(id: i64, author: impl std::fmt::Display, audience: &str) -> String {
    format!(
        "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,source_text,content_html)
         VALUES({id},{author},'post{id}','url',now(),now(),'{audience}','word','word');"
    )
}

fn rule(domain: &str, severity: &str) -> String {
    format!(
        "INSERT INTO fedis.domain_rules(domain,created_by,severity,reject_media,reject_reports,obfuscate,private_comment,public_comment)
         VALUES('{domain}',1,'{severity}',false,false,false,'','');"
    )
}

fn ids(page: &Value) -> Vec<i64> {
    let id = |alert: &Value| alert["id"].as_str().unwrap().parse().unwrap();
    page.as_array().unwrap().iter().map(id).collect()
}

/// Every rule that decides whether a member sees an alert, one alert for each
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn visible_alerts() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, bob, carol]) = local_accounts().await;
    grant(&mut db, alice, 1, "read").await;
    grant_editor(&mut db, alice, carol).await.unwrap();
    let decision = |person: i64, action: &str, reversed: &str| {
        format!(
            "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason,reversed_by,reversed_at)
             VALUES({person},1,'{action}','',{reversed});"
        )
    };
    let mute = |person: i64, hide: bool, end: &str| {
        format!(
            "INSERT INTO fedis.mutes(muter,muted,hide_alerts,expires_at) VALUES(me(),{person},{hide},{end});"
        )
    };
    let follow = |person: i64, active: bool| {
        format!(
            "INSERT INTO fedis.local_follows(follower,followed,active) VALUES(me(),{person},{active});"
        )
    };
    // Who sends it, what else is true about them, and whether it arrives
    let senders: Vec<(i64, String, bool)> = vec![
        (1, String::new(), true),
        (
            2,
            "INSERT INTO fedis.local_blocks(blocker,blocked) VALUES(me(),900002);".into(),
            false,
        ),
        (
            3,
            "INSERT INTO fedis.local_blocks(blocker,blocked) VALUES(900003,me());".into(),
            false,
        ),
        (4, mute(900_004, true, "NULL"), false),
        (5, mute(900_005, false, "NULL"), true),
        (6, mute(900_006, true, "now()-interval '1 s'"), true),
        (
            7,
            "UPDATE fedis.accounts SET suspended=true WHERE id=900007;".into(),
            false,
        ),
        (8, rule("h8.far.test", "suspend"), false),
        (9, rule("h9.far.test", "silence"), false),
        (
            10,
            rule("h10.far.test", "silence") + &follow(900_010, true),
            true,
        ),
        (
            11,
            rule("h11.far.test", "silence") + &follow(900_011, false),
            false,
        ),
        (12, rule("h12.far.test", "noop"), true),
        (13, decision(900_013, "silence", "NULL,NULL"), false),
        (14, decision(900_014, "silence", "1,now()"), true),
        (15, decision(900_015, "sensitive", "NULL,NULL"), true),
        // A rule for a server covers those below it, but not every similar name.
        (
            16,
            "UPDATE fedis.account_ids SET actor_uri='https://a.b.bad.test/u' WHERE id=900016;"
                .to_owned()
                + &rule("bad.test", "suspend"),
            false,
        ),
        (
            17,
            "UPDATE fedis.account_ids SET actor_uri='https://notbad.test/u' WHERE id=900017;"
                .into(),
            true,
        ),
        (
            18,
            "UPDATE fedis.account_ids SET actor_uri='https://BAD.test.:443/u' WHERE id=900018;"
                .into(),
            false,
        ),
    ];
    let mut script = people(900_000, 40, "far.test");
    let mut wanted = BTreeMap::new();
    let mut alert = |script: &mut String, id: i64, columns: &str, owner: bool, editor: bool| {
        script.push_str(&format!(
            "INSERT INTO fedis.notifications(id,recipient_id,sender_id,kind,source_event_id,post_id,filtered)
             OVERRIDING SYSTEM VALUE VALUES({id},me(),{columns});"
        ));
        wanted.insert(id, [owner, editor]);
    };
    for (n, state, arrives) in &senders {
        script.push_str(state);
        let columns = format!("{},'follow',{n},NULL,false", 900_000 + n);
        alert(&mut script, 100 + n, &columns, *arrives, *arrives);
    }
    let person = 900_001;
    script.push_str(&follow(900_020, true));
    // The post, its author, its readers and who sees it: an owner and an editor,
    // who may read what is meant for followers, but nothing for single people
    let mine = alice.to_string();
    let posts: Vec<(i64, i64, &str, &str, bool, bool)> = vec![
        (1, person, "public", "", true, true),
        (2, person, "unlisted", "", true, true),
        (3, person, "followers", "", false, false),
        (4, person, "followers", "granted", true, true),
        (5, person, "followers", "refused", false, false),
        (6, 900_020, "followers", "", true, true),
        (7, person, "direct", "granted", true, false),
        (8, person, "limited", "granted", true, false),
        (9, 900_020, "direct", "", false, false),
        (10, alice, "direct", "", true, false),
        (11, alice, "followers", "", true, true),
        (12, person, "public", "deleted", false, false),
        // Somebody else wrote the post of the alert.
        (13, 900_002, "public", "", false, false),
        (14, 900_003, "public", "", false, false),
        (15, 900_007, "public", "", false, false),
        (16, 900_008, "public", "", false, false),
        (17, 900_004, "public", "", true, true),
        (18, 900_009, "public", "", true, true),
        (19, 900_011, "followers", "", false, false),
    ];
    for (n, author, audience, readers, owner, editor) in posts {
        let id = 800_000 + n;
        script.push_str(&post(id, author, audience));
        if let "granted" | "refused" = readers {
            script.push_str(&format!(
                "INSERT INTO fedis.post_recipients(post_id,account_id,mentioned,granted)
                 VALUES({id},{mine},true,{});",
                readers == "granted"
            ));
        }
        if readers == "deleted" {
            script.push_str(&format!(
                "UPDATE fedis.posts SET deleted_at=now(),url=NULL,published_at=NULL,received_at=NULL,
                    source_text=NULL,content_html=NULL,spoiler_text=NULL,sensitive=NULL,audience=NULL WHERE id={id};"
            ));
        }
        alert(
            &mut script,
            200 + n,
            &format!("{person},'mention',{id},{id},false"),
            owner,
            editor,
        );
        // Whoever quotes wrote that post, so these cannot happen.
        if matches!(n, 13..=16) {
            continue;
        }
        // The post that quotes counts as well as the one that is quoted.
        script.push_str(&post(801_000 + n, alice, "public"));
        let quote = format!("{person},'quote',{id},{},false", 801_000 + n);
        alert(&mut script, 300 + n, &quote, owner, editor);
    }
    // Boosts, seen through the alert about a post that is one itself
    for (n, original, arrives) in [
        (1, 800_001, true),
        (2, 800_002, true),
        (3, 800_011, false),
        (4, 800_012, false),
        (5, 800_013, false),
        (6, 800_016, false),
        (7, 802_001, false),
    ] {
        let id = 802_000 + n;
        script.push_str(&format!(
            "INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,content_html,boost_of_id)
             VALUES({id},900020,'post{id}','url',now(),now(),'public','',{original});"
        ));
        alert(
            &mut script,
            400 + n,
            &format!("900020,'status',{id},{id},false"),
            arrives,
            arrives,
        );
    }
    // A boost that is gone, although nobody has removed its alert yet
    let gone = format!("{person},'reblog',800012,801001,false");
    alert(&mut script, 408, &gone, false, false);
    // Requests: a decision covers what came before it.
    for (n, filtered) in [(501, true), (502, true), (503, true), (504, false)] {
        let columns = format!("900021,'follow',{n},NULL,{filtered}");
        let shown = n != 501;
        alert(&mut script, n, &columns, shown, shown);
    }
    script.push_str(
        "INSERT INTO fedis.notification_decisions(cutoff,recipient_id,sender_id,accepted)
         VALUES(501,me(),900021,false),(502,me(),900021,true),(503,me(),900022,false);",
    );
    // Things that only the staff or nobody hears about yet
    alert(
        &mut script,
        601,
        &format!("{person},'admin.sign_up',1,NULL,false"),
        false,
        false,
    );
    alert(
        &mut script,
        602,
        &format!("{person},'follow',602,NULL,false"),
        true,
        false,
    );
    alert(
        &mut script,
        99,
        &format!("{person},'follow',99,NULL,false"),
        true,
        false,
    );
    script.push_str(
        "INSERT INTO fedis.notifications(id,recipient_id,sender_id,kind,source_event_id) OVERRIDING SYSTEM VALUE
         VALUES(603,900030,900001,'follow',603);
         INSERT INTO fedis.membership_permissions(membership_id,permission,allowed)
         SELECT id,'read_followers_only',true FROM fedis.account_memberships WHERE account_id=me() AND role='editor';
         INSERT INTO fedis.notification_dismissals SELECT id,602 FROM fedis.account_memberships
         WHERE account_id=me() AND role='editor';
         INSERT INTO fedis.notification_markers(membership_id,cleared) SELECT id,99 FROM fedis.account_memberships
         WHERE account_id=me() AND role='editor';",
    );
    wanted.insert(603, [false, false]);
    seed(&mut db, alice, &script).await;

    for (member, key) in [(0, 1), (1, 4)] {
        let headers = format!("Authorization: Bearer {key:064x}\r\n");
        let arrives = |id: &i64| {
            let answer = request_with_body("GET", &format!("{LIST}/{id}"), "", "", &headers);
            match &answer[9..12] {
                "200" => true,
                "404" => false,
                _ => panic!("{id} {answer}"),
            }
        };
        let wrong: Vec<_> = wanted
            .iter()
            .filter(|(id, wanted)| arrives(id) != wanted[member])
            .collect();
        assert!(wrong.is_empty(), "{key} {wrong:?}");
        let shown: Vec<i64> = wanted
            .iter()
            .rev()
            .filter(|(_, wanted)| wanted[member])
            .map(|(id, _)| *id)
            .collect();
        let mut listed = vec![];
        let mut path = format!("{LIST}?limit=7&include_filtered=true");
        for step in 0.. {
            assert!(step < 1000, "{path}");
            let (headers, page) = feed(&path, key, 200);
            listed.extend(ids(&page));
            if page.as_array().unwrap().is_empty() {
                break;
            }
            path = link(&headers, "next");
        }
        assert_eq!(listed, shown);
        let count = |path: &str| {
            let path = format!("{path}/unread_count?limit=1000&include_filtered=true");
            feed(&path, key, 200).1["count"].as_u64().unwrap() as usize
        };
        assert_eq!([count(LIST), count(GROUPS)], [shown.len(); 2]);
    }
    // The same rules when an alert begins
    let begins = async |db: &mut sqlx::PgConnection, id: i64| {
        sqlx::query_scalar::<_, bool>(
            "SELECT fedis.alert_visible(recipient_id,sender_id,kind,source_event_id,post_id,true,true)
             FROM fedis.notifications WHERE id=$1",
        )
        .bind(id)
        .fetch_one(db)
        .await
        .unwrap()
    };
    for (id, [owner, _]) in wanted.range(100..300) {
        // The author of another post counts only when somebody reads. Somebody
        // whom the staff has limited can still end up in a request.
        let begins = begins(&mut db, *id).await;
        let more = matches!(id, 109 | 111 | 113 | 213..=216);
        assert_eq!(begins, *owner || more, "{id}");
    }
    sql(
        &mut db,
        &format!("UPDATE fedis.accounts SET suspended=true WHERE id={alice}"),
    )
    .await;
    assert!(!begins(&mut db, 101).await);
    let _ = bob;
}

/// An alert as the test knows it
#[derive(Clone, Debug)]
struct Alert {
    id: i64,
    /// Its group, if it belongs to one
    group: Option<String>,
    kind: &'static str,
    sender: i64,
    filtered: bool,
    shown: bool,
}

#[derive(Clone, Copy, Default)]
struct Bounds {
    /// `Some` reads upwards from there.
    min: Option<i64>,
    since: i64,
    max: Option<i64>,
}

/// The groups of a page, worked out by looking at everything
fn expected(alerts: &[Alert], limit: usize, at: Bounds) -> Value {
    let lower = at.min.unwrap_or(0).max(at.since);
    let key = |alert: &Alert| match &alert.group {
        Some(group) => group.clone(),
        None => format!("ungrouped-{}", alert.id),
    };
    let mut seen: Vec<&Alert> = alerts
        .iter()
        .filter(|a| a.shown && at.max.is_none_or(|max| a.id < max))
        .collect();
    seen.sort_by_key(|a| if at.min.is_some() { a.id } else { -a.id });
    let mut page: Vec<(String, i64)> = vec![];
    for alert in seen.iter().filter(|a| a.id > lower) {
        if page.len() < limit && page.iter().all(|(known, _)| *known != key(alert)) {
            page.push((key(alert), alert.id));
        }
    }
    let full = page.len() == limit;
    let first = page.iter().map(|(_, id)| *id).min().unwrap_or(0);
    let last = page.iter().map(|(_, id)| *id).max().unwrap_or(0);
    page.sort_by_key(|(_, id)| -id);
    seen.sort_by_key(|a| -a.id);
    let group = |(name, _): &(String, i64)| {
        let members: Vec<_> = seen
            .iter()
            .filter(|a| key(a) == *name && (at.min.is_none() || !full || a.id <= last))
            .collect();
        let oldest = members
            .iter()
            .filter(|a| a.id > lower && (!full || a.id >= first))
            .map(|a| a.id)
            .min();
        let samples: Vec<_> = members
            .iter()
            .take(8)
            .map(|a| a.sender.to_string())
            .collect();
        json!([
            name,
            members[0].kind,
            members.len(),
            members[0].id.to_string(),
            oldest.unwrap().to_string(),
            samples
        ])
    };
    page.iter().map(group).collect()
}

fn found(page: &Value) -> Value {
    let group = |g: &Value| {
        assert_eq!(g["page_max_id"], g["most_recent_notification_id"]);
        json!([
            g["group_key"],
            g["type"],
            g["notifications_count"],
            g["page_max_id"],
            g["page_min_id"],
            g["sample_account_ids"]
        ])
    };
    page["notification_groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(group)
        .collect()
}

/// Pages, groups, counts and links of a long inbox with much to skip
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn inbox_pages() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, ..]) = local_accounts().await;
    grant(&mut db, alice, 1, "read").await;
    let hour: i64 = sqlx::query_scalar("SELECT floor(extract(epoch FROM now())/3600)::bigint-40")
        .fetch_one(&mut db)
        .await
        .unwrap();
    // Every fifth person is hidden, and so is a long stretch in the middle.
    let mut script = people(900_000, 60, "far.test") + &people(910_000, 5, "bad.test");
    script.push_str(&rule("bad.test", "suspend"));
    script.push_str(
        "INSERT INTO fedis.mutes(muter,muted) SELECT me(),900000+5*i FROM generate_series(0,11) i;",
    );
    for n in 0..4 {
        script.push_str(&post(800_000 + n, alice, "public"));
    }
    let mut alerts = vec![];
    for id in 1..=900_i64 {
        let stretch = (300..=700).contains(&id);
        let person = (id * 7) % 60;
        let sender = if stretch {
            910_000 + id % 5
        } else {
            900_000 + person
        };
        let target = 800_000 + id * id % 4;
        // A new window for the groups after 450 alerts
        let anchor = hour + if id > 450 { 13 } else { 0 };
        let (kind, group) = match id % 11 {
            0 | 1 => ("follow", Some(format!("follow-{anchor}"))),
            2 => ("follow_request", None),
            3 => ("mention", None),
            4 => ("reblog", Some(format!("reblog-{target}-{anchor}"))),
            _ => ("favourite", Some(format!("favourite-{target}-{anchor}"))),
        };
        let post = if kind.starts_with("follow") {
            "NULL".into()
        } else {
            target.to_string()
        };
        // Boosts and mentions need a post of their own as their source.
        let event = 1_000_000 + id;
        if matches!(kind, "mention" | "reblog") {
            script.push_str(&self::post(event, sender, "public"));
        }
        let filtered = id % 19 == 5;
        let post = if kind == "mention" {
            event.to_string()
        } else {
            post
        };
        script.push_str(&format!(
            "INSERT INTO fedis.notifications(id,recipient_id,sender_id,kind,source_event_id,post_id,filtered)
             OVERRIDING SYSTEM VALUE VALUES({id},me(),{sender},'{kind}',{event},{post},{filtered});"
        ));
        if let Some(group) = &group {
            let prefix = group.rsplit_once('-').unwrap().0;
            script.push_str(&format!(
                "INSERT INTO fedis.notification_groups VALUES({id},me(),'{prefix}',{anchor});"
            ));
        }
        alerts.push(Alert {
            id,
            // What is filtered stands alone, whatever group it once had.
            group: group.filter(|_| !filtered),
            kind,
            sender,
            filtered,
            shown: !stretch && person % 5 != 0 && id % 23 != 0,
        });
    }
    script.push_str(
        "INSERT INTO fedis.notification_dismissals SELECT m.id,23*i FROM generate_series(1,39) i
         JOIN fedis.account_memberships m ON m.account_id=me();",
    );
    seed(&mut db, alice, &script).await;

    let everything = alerts;
    let alerts: Vec<Alert> = everything.iter().filter(|a| !a.filtered).cloned().collect();
    let single: Vec<Alert> = alerts.iter().map(|a| Alert { group: None, ..*a }).collect();
    let page = |path: &str| feed(path, 1, 200);
    // From one end to the other and back, by the links alone
    for limit in [3, 7, 40] {
        let mut at = Bounds::default();
        let mut path = format!("{GROUPS}?limit={limit}");
        let mut pages = 0;
        for step in 0.. {
            assert!(step < 1000, "{path}");
            let (headers, body) = page(&path);
            let wanted = expected(&alerts, limit, at);
            assert_eq!(found(&body), wanted, "{path}");
            let Some(last) = wanted
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g[4].as_str().unwrap().parse().unwrap())
                .min()
            else {
                break;
            };
            path = link(&headers, "next");
            assert_eq!(path, format!("{GROUPS}?limit={limit}&max_id={last}"));
            at.max = Some(last);
            pages += 1;
        }
        assert!(pages > 1, "{limit}");
        let mut at = Bounds {
            min: Some(0),
            ..Bounds::default()
        };
        let mut path = format!("{GROUPS}?limit={limit}&min_id=0");
        for step in 0.. {
            assert!(step < 1000, "{path}");
            let (headers, body) = page(&path);
            let wanted = expected(&alerts, limit, at);
            assert_eq!(found(&body), wanted, "{path}");
            let Some(first) = wanted
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g[3].as_str().unwrap().parse().unwrap())
                .max()
            else {
                break;
            };
            path = link(&headers, "prev");
            assert_eq!(path, format!("{GROUPS}?limit={limit}&min_id={first}"));
            at.min = Some(first);
        }
        // Single alerts across the hidden stretch
        for (query, at) in [
            (
                "max_id=720",
                Bounds {
                    max: Some(720),
                    ..Bounds::default()
                },
            ),
            (
                "min_id=290",
                Bounds {
                    min: Some(290),
                    ..Bounds::default()
                },
            ),
            (
                "since_id=290&max_id=710",
                Bounds {
                    since: 290,
                    max: Some(710),
                    ..Bounds::default()
                },
            ),
        ] {
            let wanted: Vec<i64> = expected(&single, limit, at)
                .as_array()
                .unwrap()
                .iter()
                .map(|g| g[3].as_str().unwrap().parse().unwrap())
                .collect();
            assert_eq!(
                ids(&page(&format!("{LIST}?limit={limit}&{query}")).1),
                wanted,
                "{query}"
            );
            let groups = format!("{GROUPS}?limit={limit}&{query}");
            assert_eq!(
                found(&page(&groups).1),
                expected(&alerts, limit, at),
                "{groups}"
            );
        }
    }

    // Fedis reads 64 alerts first. No neighbor of that border gets lost.
    for start in 0..12 {
        let up = Bounds {
            min: Some(start),
            ..Bounds::default()
        };
        let down = Bounds {
            max: Some(901 - start),
            ..Bounds::default()
        };
        for (query, at) in [
            (format!("min_id={start}"), up),
            (format!("max_id={}", 901 - start), down),
        ] {
            let groups = format!("{GROUPS}?limit=40&{query}");
            assert_eq!(
                found(&page(&groups).1),
                expected(&alerts, 40, at),
                "{groups}"
            );
        }
    }

    // Filters come before the limit, and `grouped_types` splits the others.
    let only = |keep: &dyn Fn(&Alert) -> bool| -> Vec<Alert> {
        alerts.iter().filter(|a| keep(a)).cloned().collect()
    };
    for (query, some) in [
        ("types[]=mention", only(&|a| a.kind == "mention")),
        ("types[]=quote", vec![]),
        ("include_filtered=true", everything.clone()),
        (
            "exclude_types[]=favourite&exclude_types[]=reblog",
            only(&|a| !["favourite", "reblog"].contains(&a.kind)),
        ),
        ("account_id=900013", only(&|a| a.sender == 900_013)),
        ("account_id=900010", vec![]),
        (
            "grouped_types[]=reblog",
            alerts
                .iter()
                .cloned()
                .map(|a| Alert {
                    group: a.group.filter(|_| a.kind == "reblog"),
                    ..a
                })
                .collect(),
        ),
    ] {
        for limit in [5, 40] {
            let wanted = expected(&some, limit, Bounds::default());
            assert_eq!(
                found(&page(&format!("{GROUPS}?limit={limit}&{query}")).1),
                wanted,
                "{query}"
            );
        }
        for (read, limit) in [(0, 1000), (0, 20), (650, 1000), (860, 1000), (900, 1000)] {
            sql(&mut db, &format!(
                "INSERT INTO fedis.notification_markers(membership_id,last_read,version) SELECT id,{read},1
                 FROM fedis.account_memberships WHERE account_id={alice}
                 ON CONFLICT(membership_id) DO UPDATE SET last_read=excluded.last_read")).await;
            let unread: Vec<Alert> = some.iter().filter(|a| a.id > read).cloned().collect();
            let wanted = expected(&unread, limit, Bounds::default())
                .as_array()
                .unwrap()
                .len();
            // A count does not begin where a page would.
            let more = format!("limit={limit}&{query}&max_id=5&min_id=880");
            assert_eq!(
                page(&format!("{GROUPS}/unread_count?{more}")).1["count"],
                wanted,
                "{read} {query}"
            );
            let wanted = unread.iter().filter(|a| a.shown).count().min(limit);
            assert_eq!(
                page(&format!("{LIST}/unread_count?{more}")).1["count"],
                wanted,
                "{read} {query}"
            );
        }
    }

    // One group, also page by page
    let name = format!("favourite-800001-{hour}");
    let members: Vec<i64> = alerts
        .iter()
        .rev()
        .filter(|a| a.shown && a.group.as_ref() == Some(&name))
        .map(|a| a.sender)
        .collect();
    let group = page(&format!("{GROUPS}/{name}")).1;
    assert_eq!(
        group["notification_groups"][0]["notifications_count"],
        members.len()
    );
    let mut accounts = vec![];
    let mut path = format!("{GROUPS}/{name}/accounts?limit=9");
    for step in 0.. {
        assert!(step < 1000, "{path}");
        let (headers, body) = page(&path);
        if body.as_array().unwrap().is_empty() {
            break;
        }
        accounts.extend(ids(&body));
        path = link(&headers, "next");
    }
    assert_eq!(accounts, members);
    let seen = alerts.iter().find(|a| a.shown).unwrap().id;
    assert_eq!(
        page(&format!("{GROUPS}/ungrouped-{seen}")).1["notification_groups"][0]["notifications_count"],
        1
    );
    for key in [
        format!("ungrouped-0{seen}"),
        "ungrouped-99999999999999999999".into(),
        "ungrouped-23".into(),
        "ungrouped-400".into(),
        format!("favourite-800001-0{hour}"),
        "favourite-800001-".into(),
        "favourite-800001-99999999999999999999".into(),
        format!("favourite-800009-{hour}"),
        "follow".into(),
        "-1".into(),
    ] {
        feed(&format!("{GROUPS}/{key}"), 1, 404);
        assert_eq!(
            feed(&format!("{GROUPS}/{key}/accounts"), 1, 200).1,
            json!([])
        );
    }
}

/// Fedis ends a request after two seconds. Neither the size of an inbox nor
/// what it hides may take that long.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn full_inbox() {
    let _port = HTTP_PORT.lock().await;
    let (_cluster, _server, mut db, [alice, ..]) = local_accounts().await;
    grant(&mut db, alice, 1, "read").await;
    let hour = "floor(extract(epoch FROM now())/3600)::bigint";
    let script = people(900_000, 3000, "far.test")
        + &post(800_000, alice, "public")
        + &format!(
            "INSERT INTO fedis.notifications(id,recipient_id,sender_id,kind,source_event_id,post_id) OVERRIDING SYSTEM VALUE
             SELECT i,me(),900000+i%3000,CASE WHEN i<=25000 THEN 'favourite' ELSE 'follow_request' END,i,
                CASE WHEN i<=25000 THEN 800000 END FROM generate_series(1,50000) i;
             INSERT INTO fedis.notification_groups SELECT i,me(),'favourite-800000',{hour} FROM generate_series(1,25000) i;
             ANALYZE fedis.notifications, fedis.notification_groups, fedis.accounts, fedis.account_ids;
             SELECT setval(pg_get_serial_sequence('fedis.notifications','id'),50000)"
        );
    seed(&mut db, alice, &script).await;
    let count =
        |path: &str| feed(&format!("{path}/unread_count?limit=1000"), 1, 200).1["count"].clone();
    assert_eq!([count(LIST), count(GROUPS)], [1000, 1000]);
    let newest: Vec<i64> = (49_961..=50_000).rev().collect();
    assert_eq!(ids(&feed(LIST, 1, 200).1), newest);
    let groups = feed(&format!("{GROUPS}?max_id=25011"), 1, 200).1;
    let groups = groups["notification_groups"].as_array().unwrap();
    assert_eq!(groups.len(), 11);
    assert_eq!(groups[10]["notifications_count"], 25_000);
    // An alert begins without a look at all the others.
    let start = Instant::now();
    for n in 0..20 {
        sqlx::query("SELECT fedis.add_alert($1,900001,'follow',$2,NULL)")
            .bind(alice)
            .bind(60_000 + n)
            .execute(&mut db)
            .await
            .unwrap();
    }
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    seed(&mut db, alice, &rule("far.test", "suspend")).await;
    assert_eq!([count(LIST), count(GROUPS)], [0, 0]);
    assert_eq!(feed(LIST, 1, 200).1, json!([]));
    assert_eq!(feed(GROUPS, 1, 200).1["notification_groups"], json!([]));
}

async fn number(db: &mut sqlx::PgConnection, query: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(query.to_owned()))
        .fetch_one(db)
        .await
        .unwrap()
}

const EXPIRE: &str = "SELECT fedis.expire_alerts()";
/// The worker of the server cleans up as well. Keep it away until its turn.
const WAIT: &str = "REVOKE EXECUTE ON FUNCTION fedis.expire_alerts() FROM fedis_runtime";

/// Alerts leave after 180 days. Nothing brings one back.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn old_alerts() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, server, mut db, [alice, bob, carol], _) = world().await;
    sql(&mut db, WAIT).await;
    let mut other = connect(&cluster.primary()).await.unwrap();
    let inbox = |key: u8| -> Vec<String> {
        let page = feed(&format!("{LIST}?limit=40"), key, 200).1;
        let line = |a: &Value| {
            format!(
                "{} {}",
                a["account"]["username"].as_str().unwrap(),
                a["type"].as_str().unwrap()
            )
        };
        let mut lines: Vec<_> = page.as_array().unwrap().iter().map(line).collect();
        lines.sort();
        lines
    };
    let age = |days: i64| {
        format!("UPDATE fedis.notifications SET created_at=created_at-interval '{days} days'")
    };

    settle(&mut db).await;
    sql(&mut db, "DELETE FROM fedis.notifications").await;
    let named = publish(2, "Hello @alice", "");
    let mine = publish(1, "Mine", "");
    publish(3, "Quote", &format!("&quoted_status_id={mine}"));
    mutate("POST", &format!("{mine}/favourite"), 2, "", &[200]);
    settle(&mut db).await;
    let before = ["bob favourite", "bob mention", "carol quote"];
    assert_eq!(inbox(1), before);
    sql(&mut db, &age(179)).await;
    sql(&mut db, EXPIRE).await;
    assert_eq!(inbox(1), before);
    sql(&mut db, &age(2)).await;
    // Another request of the profile goes first, and nobody waits for it.
    sql(
        &mut other,
        &format!("BEGIN; SELECT FROM fedis.accounts WHERE id={alice} FOR NO KEY UPDATE"),
    )
    .await;
    sql(&mut db, &format!(
        "INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,created_at)
         VALUES({carol},{bob},'follow',9001,now()-interval '181 days'),({carol},{bob},'follow',9002,now())")).await;
    let start = Instant::now();
    sql(&mut db, EXPIRE).await;
    assert!(start.elapsed() < Duration::from_millis(900));
    assert_eq!(inbox(3), ["bob follow"]);
    assert_eq!(inbox(1), before);
    // The same for one that somebody else is changing
    sql(
        &mut other,
        "ROLLBACK; BEGIN; SELECT FROM fedis.notifications WHERE kind='quote' FOR UPDATE",
    )
    .await;
    sql(&mut db, EXPIRE).await;
    sql(&mut other, "ROLLBACK").await;
    assert_eq!(inbox(1), ["carol quote"]);

    // Whoever dismisses an alert that is leaving learns that it is gone.
    let quote = ids(&feed(LIST, 1, 200).1)[0];
    sql(&mut db, &format!("BEGIN; {EXPIRE}")).await;
    let path = format!("{LIST}/{quote}/dismiss");
    let late = std::thread::spawn(move || {
        post_with_headers(
            &path,
            "",
            "",
            &format!("Authorization: Bearer {:064x}\r\n", 1),
        )
    });
    let start = Instant::now();
    while number(
        &mut other,
        "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock'",
    )
    .await
        == 0
    {
        assert!(start.elapsed() < Duration::from_millis(900));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    sql(&mut db, "COMMIT").await;
    let answer = late.join().unwrap();
    assert!(answer.starts_with("HTTP/1.1 404 "), "{answer}");
    assert!(inbox(1).is_empty());
    let count = "SELECT count(*) FROM fedis.notifications n FULL JOIN fedis.notification_groups g ON g.notification_id=n.id
        WHERE coalesce(n.recipient_id,g.recipient_id)=";
    assert_eq!(number(&mut db, &format!("{count}{alice}")).await, 0);

    // An edit and a decision run their jobs again, but only news arrives.
    mutate("PUT", &named, 2, "status=Hello+@alice+and+@carol", &[200]);
    sql(
        &mut db,
        "UPDATE fedis.post_quotes SET state='accepted',authorization_uri='https://one.test/stamp'",
    )
    .await;
    settle(&mut db).await;
    assert!(inbox(1).is_empty(), "{:?}", inbox(1));
    assert_eq!(inbox(3), ["bob follow", "bob mention"]);

    // The worker begins with it.
    sql(
        &mut db,
        &(age(181) + "; GRANT EXECUTE ON FUNCTION fedis.expire_alerts() TO fedis_runtime"),
    )
    .await;
    drop(server);
    let _server = serving(&cluster.address(5432), "one.test");
    let start = Instant::now();
    while number(&mut db, "SELECT count(*) FROM fedis.notifications").await > 0 {
        assert!(start.elapsed() < Duration::from_secs(5));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Old alerts leave in batches while new ones arrive and somebody reads.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19 and free loopback port 8080"]
async fn busy_cleanup() {
    let _port = HTTP_PORT.lock().await;
    let (cluster, _server, mut db, [alice, bob, carol], _) = world().await;
    sql(&mut db, WAIT).await;
    let script = people(900_000, 50, "far.test")
        + &format!(
            "INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,created_at)
             SELECT CASE WHEN i%2=0 THEN me() ELSE {bob} END,900000+i%50,'follow',i,now()-interval '200 days'+i*interval '1 s'
             FROM generate_series(1,2000) i;
             INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,created_at)
             SELECT me(),{carol},'follow',3000+i,now()-interval '179 days' FROM generate_series(1,30) i"
        );
    seed(&mut db, alice, &script).await;
    settle(&mut db).await;
    sql(
        &mut db,
        &format!("DELETE FROM fedis.notifications WHERE sender_id={alice}"),
    )
    .await;
    // One batch
    let old = "SELECT count(*) FROM fedis.notifications WHERE created_at<now()-interval '180 days'";
    sql(&mut db, EXPIRE).await;
    assert_eq!(number(&mut db, old).await, 2000 - 256);
    let mut cleaner = connect(&cluster.primary()).await.unwrap();
    let mut second = connect(&cluster.primary()).await.unwrap();
    let clean = async |db: &mut sqlx::PgConnection| {
        for pass in 0.. {
            assert!(pass < 500);
            sql(db, EXPIRE).await;
            if number(db, old).await == 0 {
                return;
            }
        }
    };
    let arrive = async {
        for n in 0..150 {
            sqlx::query("SELECT fedis.add_alert($1,$2,'follow',$3,NULL)")
                .bind(alice)
                .bind(carol)
                .bind(10_000 + n)
                .execute(&mut db)
                .await
                .unwrap();
        }
    };
    let reader = std::thread::spawn(|| {
        for _ in 0..15 {
            let page = feed(&format!("{LIST}?limit=40"), 1, 200).1;
            assert_eq!(page.as_array().unwrap().len(), 40);
            feed(GROUPS, 1, 200);
            let count = feed(&format!("{LIST}/unread_count?limit=1000"), 1, 200).1;
            assert!(count["count"].as_u64().unwrap() >= 30);
            feed(&format!("{GROUPS}/unread_count"), 1, 200);
        }
    });
    tokio::join!(clean(&mut cleaner), clean(&mut second), arrive);
    reader.join().unwrap();
    assert_eq!(
        number(&mut db, "SELECT count(*) FROM fedis.notifications").await,
        180
    );
    let count = feed(&format!("{LIST}/unread_count?limit=1000"), 1, 200).1;
    assert_eq!(count["count"], 180);
}

//! `POST /access`: what a person sees and ends, checked over HTTP. Credentials
//! are placeholders here. `session/access.rs` signs in with software keys.
use super::*;

const FIREFOX: &str =
    "User-Agent: Mozilla/5.0 (X11; Linux x86_64; rv:146.0) Gecko/20100101 Firefox/146.0";

pub(super) struct Seat {
    pub(super) cookies: String,
    pub(super) csrf: String,
}

impl Fixture {
    pub(super) async fn session(&mut self, agent: &str, user: i64) -> Seat {
        let page = self.send("GET", "/session", &[agent], "").await;
        let (_, value) = page.cookies[0].split_once('=').unwrap();
        let id = authenticate(&mut self.admin, &value[..64], user, VerifiedPasskey)
            .await
            .unwrap()
            .unwrap();
        Seat {
            cookies: format!("Cookie: __Host-fedis={id}"),
            csrf: format!(
                "X-CSRF-Token: {}",
                hex::encode(digest(&format!("csrf:{id}")))
            ),
        }
    }

    /// Sign in and keep the browser signed in, as the web client does.
    pub(super) async fn seat(&mut self, agent: &str, user: i64) -> (Seat, String) {
        let mut seat = self.session(agent, user).await;
        let headers = [ORIGIN, JSON, agent, &seat.cookies, &seat.csrf];
        let body = r#"{"action":"remember"}"#;
        let answer = self.send("POST", "/browser", &headers, body).await;
        assert_eq!(answer.status, 204);
        let web = answer.cookies[0].split(';').next().unwrap().to_owned();
        seat.cookies = format!("{}; {web}", seat.cookies);
        (seat, web)
    }

    async fn access(&self, seat: &Seat, body: &Value) -> Answer {
        let headers = [ORIGIN, JSON, &seat.cookies, &seat.csrf];
        self.send("POST", "/access", &headers, &body.to_string())
            .await
    }

    async fn act(&self, seat: &Seat, body: Value, status: u16) {
        let answer = self.access(seat, &body).await;
        assert_eq!(
            (answer.status, answer.body),
            (status, Value::Null),
            "{body}"
        );
    }

    async fn list(&self, seat: &Seat) -> Value {
        let answer = self.access(seat, &json!({"action":"list"})).await;
        assert_eq!(answer.status, 200);
        answer.body
    }

    pub(super) async fn stream(&self, bearer: &str) -> Stream {
        let port = self.port;
        tokio_tungstenite::connect_async(format!(
            "ws://127.0.0.1:{port}/api/v1/streaming?stream=user&access_token={bearer}"
        ))
        .await
        .unwrap()
        .0
    }
}

pub(super) type Stream =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

pub(super) async fn closed(stream: &mut Stream) {
    let end = tokio::time::timeout(LIMIT, stream.next()).await.unwrap();
    assert!(!matches!(end, Some(Ok(m)) if m.is_text() || m.is_ping()));
}

pub(super) async fn open(streams: &mut [Stream]) {
    // Longer than the second after which a stream checks its bearer again.
    let quiet = streams.iter_mut().map(|s| async {
        let next = tokio::time::timeout(Duration::from_millis(1500), s.next()).await;
        next.is_err()
    });
    assert_eq!(
        futures_util::future::join_all(quiet).await,
        vec![true; streams.len()]
    );
}

/// The list without the time that is left for changes
fn lasting(list: &Value) -> Value {
    let mut list = list.clone();
    list["confirmed"].take();
    list
}

fn ids(list: &Value) -> Vec<&str> {
    let entries = list.as_array().unwrap().iter();
    entries.map(|e| e["id"].as_str().unwrap()).collect()
}

/// Two passkeys, a security key, the authenticator app and the password.
const CREDENTIALS: &str = "DELETE FROM fedis.passkeys;
    INSERT INTO fedis.passkeys(credential_id,user_id,passkey,second_factor)
        SELECT sha256(name::bytea),u.id,'material-'||name,name='touch'
        FROM fedis.users u, (VALUES ('phone'),('laptop'),('touch')) k(name)
        WHERE u.email='alex@one.test' ORDER BY name;
    UPDATE fedis.users SET active_password='$argon2id$alex',totp=sha256('seed'),totp_step=1,
        staged_password='$argon2id$next',staged_session=sha256('elsewhere'),
        recovery_codes=ARRAY(SELECT sha256(('code'||i)::bytea) FROM generate_series(1,7) i)
        WHERE email='alex@one.test'";

fn permutations(items: &[usize]) -> Vec<Vec<usize>> {
    if items.is_empty() {
        return vec![vec![]];
    }
    let mut all = vec![];
    for &first in items {
        let rest: Vec<_> = items.iter().copied().filter(|i| *i != first).collect();
        for mut order in permutations(&rest) {
            order.insert(0, first);
            all.push(order);
        }
    }
    all
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn removal_in_every_order() {
    let mut f = fixture().await;
    let (seat, _) = f.seat(FIREFOX, f.alex).await;
    let orders = permutations(&[0, 1, 2, 3, 4]);
    assert_eq!(orders.len(), 120);
    for order in orders {
        f.run(CREDENTIALS).await;
        let list = f.list(&seat).await;
        let (passkeys, keys) = (ids(&list["passkeys"]), ids(&list["security_keys"]));
        // Two passkeys, then the second factors, then the password.
        let mut left = [true; 5];
        for (step, &item) in order.iter().enumerate() {
            let action = match item {
                0 | 1 => json!({"action":"remove_key","key":passkeys[item]}),
                2 => json!({"action":"remove_key","key":keys[0]}),
                3 => json!({"action":"remove_authenticator"}),
                _ => json!({"action":"remove_password"}),
            };
            let mut next = left;
            next[item] = false;
            if item == 4 || !(next[2] || next[3]) {
                next[2..].fill(false);
            }
            let status = match (left[item], next.contains(&true)) {
                (false, _) => 404,
                (true, false) => 409,
                (true, true) => {
                    left = next;
                    204
                }
            };
            f.act(&seat, action, status).await;
            let list = f.list(&seat).await;
            let shown = [0, 1].map(|i| ids(&list["passkeys"]).contains(&passkeys[i]));
            assert_eq!(
                (
                    shown,
                    ids(&list["security_keys"]).len(),
                    &list["authenticator"],
                    &list["password"]
                ),
                (
                    [left[0], left[1]],
                    left[2].into(),
                    &json!(left[3]),
                    &json!(left[4])
                ),
                "{order:?} after {step}"
            );
            // The invariant itself, without the model above.
            assert!(
                f.check(
                    "SELECT (active_password IS NULL)=(totp IS NULL AND NOT EXISTS(
                            SELECT FROM fedis.passkeys WHERE user_id=u.id AND second_factor))
                        AND (active_password IS NOT NULL OR EXISTS(
                            SELECT FROM fedis.passkeys WHERE user_id=u.id AND NOT second_factor))
                     FROM fedis.users u WHERE email='alex@one.test'",
                )
                .await,
                "{order:?} after {step}"
            );
        }
        if order[0] == 4 {
            assert!(
                f.check("SELECT staged_password IS NULL AND staged_session IS NULL FROM fedis.users WHERE email='alex@one.test'")
                    .await
            );
        }
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn list_and_refusals() {
    let mut f = fixture().await;
    f.run(CREDENTIALS).await;
    let jo: i64 = sqlx::query_scalar("SELECT id FROM fedis.users WHERE email='jo@one.test'")
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    // A hundred apps of Alex in three profiles, two of Jo, each with a code.
    f.run(
        "INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
            SELECT 'client'||i,sha256(('secret'||i)::bytea),'App '||i,'{https://a.test/}','{read,write,push}'
            FROM generate_series(1,100) i;
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
                grant_generation,callback,scopes,used_at)
            SELECT sha256(('token'||a.id)::bytea),sha256(('used'||a.id)::bytea),
                (SELECT m.id FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
                    WHERE u.email='alex@one.test' ORDER BY m.id OFFSET a.id%3 LIMIT 1),
                a.id,0,'https://a.test/',CASE WHEN a.id%2=0 THEN '{read}' ELSE '{read,push}' END::text[],
                CASE WHEN a.name<>'App 1' THEN timestamptz '2026-12-01 10:00Z'+a.id*interval '1 hour' END
            FROM fedis.oauth_applications a WHERE a.name LIKE 'App %';
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
                grant_generation,callback,scopes)
            SELECT sha256(('jo'||a.id)::bytea),sha256(('jo used'||a.id)::bytea),m.id,a.id,0,'https://a.test/','{read}'
            FROM fedis.oauth_applications a, fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
            WHERE a.name IN ('App 1','App 2') AND u.email='jo@one.test';
         INSERT INTO fedis.authorization_codes
            SELECT sha256('pending'||t.token_digest),t.membership_id,t.application_id,0,
                'https://a.test/','{read}',NULL,now()+interval '1 minute' FROM fedis.user_tokens t;",
    )
    .await;
    let (seat, web) = f.seat(FIREFOX, f.alex).await;
    let bearer = f.open(&web, f.members[0]).await;
    let other = f
        .session("User-Agent: Mozilla/5.0 (iPhone) Safari/604.1", f.alex)
        .await;
    let (colleague, _) = f.seat("User-Agent: curl/8.0 from 192.0.2.7", jo).await;

    let list = f.list(&seat).await;
    let keys: Vec<_> = list.as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            "apps",
            "authenticator",
            "browsers",
            "confirmed",
            "email",
            "more_apps",
            "passkeys",
            "password",
            "recovery_codes",
            "security_keys"
        ]
    );
    let browsers = list["browsers"].as_array().unwrap();
    assert_eq!(browsers.len(), 2);
    let described = |b: &Value| (b["name"].clone(), b["current"].clone());
    assert_eq!(
        described(&browsers[0]),
        (json!("Firefox (Linux)"), json!(true))
    );
    assert_eq!(
        described(&browsers[1]),
        (json!("Safari (iPhone)"), json!(false))
    );
    for browser in browsers {
        assert_eq!(browser.as_object().unwrap().len(), 4);
        assert!(browser["used_at"].as_str().unwrap().ends_with(":00:00Z"));
    }
    assert_eq!(
        (&list["password"], &list["authenticator"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(list["recovery_codes"], 7);
    for key in list["passkeys"].as_array().unwrap() {
        assert_eq!(key.as_object().unwrap().len(), 3);
        assert_eq!(key["name"], Value::Null);
    }
    let apps = list["apps"].as_array().unwrap();
    assert_eq!((apps.len(), &list["more_apps"]), (100, &json!(false)));
    assert_eq!(apps[0]["name"], "App 100");
    assert_eq!(
        (&apps[99]["name"], &apps[99]["used_at"]),
        (&json!("App 1"), &Value::Null)
    );
    for app in apps {
        assert_eq!(app.as_object().unwrap().len(), 6);
        let id: i64 = app["app"].as_str().unwrap().parse().unwrap();
        let scopes = if id % 2 == 0 {
            json!(["read"])
        } else {
            json!(["push", "read"])
        };
        assert_eq!(app["scopes"], scopes);
        let mut owned: Vec<_> = f.members[..3].to_vec();
        owned.sort();
        assert_eq!(app["membership"], owned[(id % 3) as usize].to_string());
    }
    assert_eq!(list["email"], "alex@one.test");
    let of_jo = f.list(&colleague).await;
    assert_eq!(of_jo["email"], "jo@one.test");
    assert_eq!(of_jo["apps"].as_array().unwrap().len(), 2);
    assert_eq!(of_jo["browsers"].as_array().unwrap().len(), 1);
    assert_eq!(of_jo["browsers"][0]["name"], Value::Null);
    for (field, value) in [
        ("passkeys", json!([])),
        ("security_keys", json!([])),
        ("password", json!(false)),
        ("authenticator", json!(false)),
        ("recovery_codes", json!(0)),
    ] {
        assert_eq!(of_jo[field], value, "{field}");
    }

    // Neither answer holds anything that opens or identifies a credential.
    let secrets: Vec<Vec<u8>> = sqlx::query_scalar(
        "SELECT v FROM (
            SELECT credential_id FROM fedis.passkeys UNION SELECT digest FROM fedis.browser_sessions
            UNION SELECT digest FROM fedis.browser_grants UNION SELECT digest FROM fedis.authorization_codes
            UNION SELECT token_digest FROM fedis.issued_tokens
            UNION SELECT code_digest FROM fedis.issued_tokens UNION SELECT totp FROM fedis.users
            UNION SELECT unnest(recovery_codes) FROM fedis.users
            UNION SELECT secret_digest FROM fedis.oauth_applications
            UNION SELECT uuid_send(passkey_handle) FROM fedis.users) s(v) WHERE v IS NOT NULL",
    )
    .fetch_all(&mut f.admin)
    .await
    .unwrap();
    assert!(secrets.len() > 400);
    use base64::{Engine, engine::general_purpose::*};
    for answer in [list.to_string(), of_jo.to_string()] {
        for secret in &secrets {
            for text in [
                hex::encode(secret),
                STANDARD_NO_PAD.encode(secret),
                URL_SAFE_NO_PAD.encode(secret),
            ] {
                assert!(!answer.contains(&text));
            }
        }
        for text in [
            "material", "argon2", "client", &bearer, "192.0.2", "127.0.0",
        ] {
            assert!(!answer.contains(text), "{text}");
        }
        for part in seat.cookies.split(['=', ';']).filter(|p| p.len() == 64) {
            assert!(!answer.contains(part));
        }
    }
    // The database knows no more about a browser than its short name.
    let stored: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT name FROM fedis.browser_sessions UNION SELECT name FROM fedis.browser_grants ORDER BY 1",
    )
    .fetch_all(&mut f.admin)
    .await
    .unwrap();
    assert_eq!(
        stored,
        [
            Some("Firefox (Linux)".into()),
            Some("Safari (iPhone)".into()),
            None
        ]
    );

    // Only the own origin, this session and its form token are accepted.
    let ask = r#"{"action":"list"}"#;
    let anonymous = f.send("GET", "/session", &[], "").await.cookies[0].clone();
    let id = &anonymous.split_once('=').unwrap().1[..64];
    let visitor = Seat {
        cookies: format!("Cookie: __Host-fedis={id}; {web}"),
        csrf: format!(
            "X-CSRF-Token: {}",
            hex::encode(digest(&format!("csrf:{id}")))
        ),
    };
    let only_web = format!("Cookie: {web}");
    for headers in [
        &[JSON, &seat.cookies, &seat.csrf][..],
        &[
            "Origin: https://other.test",
            JSON,
            &seat.cookies,
            &seat.csrf,
        ],
        &[
            ORIGIN,
            "Content-Type: text/plain",
            &seat.cookies,
            &seat.csrf,
        ],
        &[ORIGIN, JSON, &seat.cookies],
        &[ORIGIN, JSON, &seat.cookies, &other.csrf],
        &[ORIGIN, JSON, &only_web, &seat.csrf],
        &[ORIGIN, JSON, &visitor.cookies, &visitor.csrf],
    ] {
        assert_eq!(f.send("POST", "/access", headers, ask).await.status, 403);
    }
    let authorization = format!("Authorization: Bearer {bearer}");
    let headers = [ORIGIN, JSON, &authorization];
    assert_eq!(f.send("POST", "/access", &headers, ask).await.status, 403);
    assert_eq!(
        f.send("GET", "/access", &[&seat.cookies], "").await.status,
        405
    );
    for body in [
        json!({"action":"list","person":jo.to_string()}),
        json!({"action":"end_browsers","person":jo.to_string()}),
        json!({"action":"remove_key","key":"one"}),
        json!({"action":"remove_key"}),
        json!({"action":"revoke_app","app":"1"}),
        json!({"action":"unknown"}),
    ] {
        f.act(&seat, body, 403).await;
    }

    // Items of Alex, named by Jo, and what no list has ever shown.
    let app = |entry: &Value| json!({"action":"revoke_app","app":entry["app"],"membership":entry["membership"]});
    let mut foreign = vec![
        json!({"action":"end_browser","browser":browsers[0]["id"]}),
        json!({"action":"end_browser","browser":browsers[1]["id"]}),
        json!({"action":"end_browser","browser":"0"}),
        json!({"action":"revoke_app","app":"0","membership":f.members[0].to_string()}),
        json!({"action":"revoke_app","app":apps[0]["app"],"membership":of_jo["apps"][0]["membership"]}),
        app(&apps[0]),
        app(&apps[99]),
    ];
    for key in ids(&list["passkeys"])
        .into_iter()
        .chain(ids(&list["security_keys"]))
    {
        foreign.push(json!({"action":"name_key","key":key,"name":"mine"}));
        foreign.push(json!({"action":"remove_key","key":key}));
    }
    for body in foreign {
        f.act(&colleague, body, 404).await;
    }
    f.act(&colleague, json!({"action":"end_browsers"}), 204)
        .await;
    f.act(&colleague, json!({"action":"revoke_apps"}), 204)
        .await;
    assert_eq!(f.list(&colleague).await["apps"], json!([]));
    assert_eq!(lasting(&f.list(&seat).await), lasting(&list));

    // Five minutes after the login the list still answers and nothing changes.
    f.run(
        "UPDATE fedis.browser_sessions SET authenticated_at=authenticated_at-interval '5 minutes'",
    )
    .await;
    for body in [
        json!({"action":"name_key","key":list["passkeys"][0]["id"],"name":"late"}),
        json!({"action":"remove_key","key":list["passkeys"][0]["id"]}),
        json!({"action":"remove_authenticator"}),
        json!({"action":"remove_password"}),
        json!({"action":"end_browser","browser":browsers[1]["id"]}),
        json!({"action":"end_browsers"}),
        app(&apps[0]),
        json!({"action":"revoke_apps"}),
    ] {
        f.act(&seat, body, 403).await;
    }
    let stale = f.list(&seat).await;
    assert_eq!(lasting(&stale), lasting(&list));
    assert_eq!(stale["confirmed"], Value::Null);
    f.run("UPDATE fedis.browser_sessions SET authenticated_at=now() WHERE user_id IS NOT NULL")
        .await;

    // Names belong to one key. Spaces alone take the name away again.
    let key = &list["passkeys"][1]["id"];
    for (name, status, shown) in [
        (" Büro ".to_owned(), 204, json!("Büro")),
        ("é".repeat(51), 422, json!("Büro")),
        ("a\nb".into(), 422, json!("Büro")),
        ("é".repeat(50), 204, json!("é".repeat(50))),
        ("  ".into(), 204, Value::Null),
    ] {
        f.act(
            &seat,
            json!({"action":"name_key","key":key,"name":name}),
            status,
        )
        .await;
        let named = f.list(&seat).await["passkeys"].take();
        assert_eq!(
            (&named[0]["name"], &named[1]["name"]),
            (&Value::Null, &shown)
        );
    }

    // One app goes with its code. Then all of them, and only those of Alex.
    f.act(&seat, app(&apps[7]), 204).await;
    f.act(&seat, app(&apps[7]), 404).await;
    assert_eq!(f.list(&seat).await["apps"].as_array().unwrap().len(), 99);
    assert!(
        f.check("SELECT count(*)=99 FROM fedis.authorization_codes")
            .await
    );
    f.act(&seat, json!({"action":"revoke_apps"}), 204).await;
    let rest = f.list(&seat).await;
    assert_eq!(
        (&rest["apps"], &rest["browsers"]),
        (&json!([]), &list["browsers"])
    );
    assert!(
        f.check("SELECT count(*)=0 FROM fedis.authorization_codes")
            .await
    );
    assert_eq!(f.identity(&bearer).await.status, 200);

    // The answer stays bounded and says so. Revoking all reaches the rest.
    f.run(
        "INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
            SELECT 'more'||i,sha256(('more'||i)::bytea),'More','{https://a.test/}','{read}'
            FROM generate_series(1,501) i;
         INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
                grant_generation,callback,scopes)
            SELECT sha256(a.client_id::bytea),sha256(('used'||a.client_id)::bytea),m.id,a.id,0,'https://a.test/','{read}'
            FROM fedis.oauth_applications a, fedis.account_memberships m JOIN fedis.accounts p ON p.id=m.account_id
            WHERE a.name='More' AND p.username='alex'",
    )
    .await;
    let list = f.list(&seat).await;
    assert_eq!(
        (list["apps"].as_array().unwrap().len(), &list["more_apps"]),
        (500, &json!(true))
    );
    f.act(&seat, json!({"action":"revoke_apps"}), 204).await;
    assert_eq!(f.list(&seat).await["apps"], json!([]));

    // A browser from before it had a name gets one the next time it opens.
    f.run("UPDATE fedis.browser_grants SET name=NULL").await;
    f.run("UPDATE fedis.browser_sessions SET name=NULL").await;
    assert_eq!(f.list(&seat).await["browsers"][0]["name"], Value::Null);
    for (agent, name) in [
        (FIREFOX, "Firefox (Linux)"),
        ("User-Agent: curl/8.0", "Firefox (Linux)"),
        ("User-Agent: Firefox/150 Android", "Firefox (Android)"),
    ] {
        let headers = [ORIGIN, JSON, agent, &only_web];
        let answer = f
            .send("POST", "/browser", &headers, r#"{"action":"open"}"#)
            .await;
        assert_eq!(answer.status, 200);
        assert_eq!(f.list(&seat).await["browsers"][0]["name"], name);
    }
}

/// The web client acts for the person of its grant, whoever signs in beside it.
#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn one_person_in_one_browser() {
    let mut f = fixture().await;
    let jo: i64 = sqlx::query_scalar("SELECT id FROM fedis.users WHERE email='jo@one.test'")
        .fetch_one(&mut f.admin)
        .await
        .unwrap();
    let (first, web) = f.seat(FIREFOX, f.alex).await;
    let (other, _) = f.seat("User-Agent: curl/8.0", f.alex).await;
    let beside = |seat: Seat| Seat {
        cookies: format!("{}; {web}", seat.cookies),
        ..seat
    };
    // A login after the first session has expired joins the same entry.
    f.run("DELETE FROM fedis.browser_sessions WHERE name='Firefox (Linux)'")
        .await;
    let again = beside(f.session(FIREFOX, f.alex).await);
    let own = f.list(&again).await["browsers"].clone();
    assert_eq!((ids(&own).len(), &own[0]["current"]), (2, &json!(true)));
    let entry = json!({"action":"end_browser","browser":own[0]["id"]});
    assert_eq!(ids(&f.list(&other).await["browsers"]).len(), 2);

    // The login of Jo ends without a trace of either person in the answer.
    let foreign = beside(f.session(FIREFOX, jo).await);
    let answer = f.access(&foreign, &json!({"action":"list"})).await;
    assert_eq!((answer.status, answer.body), (403, Value::Null));
    assert!(answer.cookies[0].starts_with("__Host-fedis=;"));
    f.act(&foreign, json!({"action":"list"}), 403).await;
    assert!(
        f.check("SELECT NOT EXISTS(SELECT FROM fedis.browser_sessions s JOIN fedis.users u ON u.id=s.user_id WHERE u.email='jo@one.test')")
            .await
    );
    f.open(&web, f.members[0]).await;
    f.list(&again).await;

    // Ending the entry takes the grant and the later login along.
    f.act(&other, entry, 204).await;
    f.act(&first, json!({"action":"list"}), 403).await;
    f.act(&again, json!({"action":"list"}), 403).await;
    // The cookie that is left over names nobody any more.
    let later = beside(f.session(FIREFOX, jo).await);
    assert_eq!(f.list(&later).await["email"], "jo@one.test");
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn ending_reaches_one_grant() {
    let mut f = fixture().await;
    let [alex, band, ..] = f.members;
    f.run(
        "INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
            VALUES ('second',sha256('second'),'Second','{https://a.test/}','{read,write,push}')",
    )
    .await;
    // One app in two profiles and twice in the first, another one once.
    let mut bearers = vec![];
    for (n, (member, app)) in [
        (alex, "Other"),
        (alex, "Other"),
        (band, "Other"),
        (alex, "Second"),
    ]
    .into_iter()
    .enumerate()
    {
        let bearer = hex::encode(digest(&format!("bearer{n}")));
        sqlx::query(
            "INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
             SELECT $1,sha256($1),$2,id,0,'https://a.test/','{read,write,push}' FROM fedis.oauth_applications WHERE name=$3",
        )
        .bind(digest(&bearer))
        .bind(member)
        .bind(app)
        .execute(&mut f.admin)
        .await
        .unwrap();
        bearers.push(bearer);
    }
    let (seat, web) = f.seat(FIREFOX, f.alex).await;
    let (phone, away) = f.seat("User-Agent: Chrome/143 Android", f.alex).await;
    let old = f.session("User-Agent: Firefox/140 Windows", f.alex).await;
    bearers.push(f.open(&web, alex).await);
    bearers.push(f.open(&away, alex).await);
    let mut runtime = f.runtime().await;
    let mut streams = vec![];
    for bearer in &bearers {
        let code: i32 = sqlx::query_scalar(
            r#"SELECT code FROM fedis.push_subscription($1,'POST',repeat('x',64)::bytea,'{"policy":"all","alerts":{"follow":true}}')"#,
        )
        .bind(digest(bearer))
        .fetch_one(&mut runtime)
        .await
        .unwrap();
        assert_eq!(code, 200);
        streams.push(f.stream(bearer).await);
    }
    const PUSH: &str = "SELECT t.token_digest FROM fedis.push_subscriptions s
        JOIN fedis.issued_tokens t ON t.token_digest=s.token_digest
            OR (t.grant_id=s.grant_id AND t.membership_id=s.membership_id)";
    async fn devices(f: &mut Fixture, bearers: &[String]) -> Vec<usize> {
        let left: Vec<Vec<u8>> = sqlx::query_scalar(PUSH)
            .fetch_all(&mut f.admin)
            .await
            .unwrap();
        (0..bearers.len())
            .filter(|i| left.contains(&digest(&bearers[*i])))
            .collect()
    }

    // An open stream counts as use. A process writes it once an hour, keeps
    // no date for its own pages and does not wait for a busy token.
    let unused = "SELECT count(*) FILTER (WHERE used_at IS NULL)=2
        AND bool_and(used_at IS NULL OR used_at=date_trunc('hour',now(),'UTC')
            OR used_at=date_trunc('hour',now(),'UTC')-interval '1 hour')
        FROM fedis.issued_tokens";
    let mut noted = false;
    for _ in 0..40 {
        noted = f.check(unused).await;
        if noted {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(noted);
    let list = f.list(&seat).await;
    let apps = list["apps"].as_array().unwrap();
    assert_eq!(apps.len(), 3);
    assert!(apps.iter().all(|a| a["used_at"].is_string()));

    // Revoke the first app in one profile. Both of its sign-ins there end.
    let entry = apps
        .iter()
        .find(|a| a["name"] == "Other" && a["username"] == "alex")
        .unwrap();
    assert_eq!(entry["membership"], alex.to_string());
    let revoke = json!({"action":"revoke_app","app":entry["app"],"membership":entry["membership"]});
    f.act(&seat, revoke, 204).await;
    for mut stream in streams.drain(..2) {
        closed(&mut stream).await;
    }
    open(&mut streams).await;
    for (n, bearer) in bearers.iter().enumerate() {
        let status = f.identity(bearer).await.status;
        assert_eq!(status, if n < 2 { 401 } else { 200 }, "{n}");
    }
    assert_eq!(devices(&mut f, &bearers).await, [2, 3, 4, 5]);

    // End one browser. This one leaves by signing out instead.
    let list = f.list(&seat).await;
    let browsers = list["browsers"].as_array().unwrap();
    let find = |name: &str| {
        let entry = browsers.iter().find(|b| b["name"] == name).unwrap();
        json!({"action":"end_browser","browser":entry["id"]})
    };
    assert_eq!(browsers.len(), 3);
    f.act(&seat, find("Firefox (Linux)"), 409).await;
    f.act(&seat, find("Chrome (Android)"), 204).await;
    f.act(&seat, find("Chrome (Android)"), 404).await;
    closed(&mut streams.pop().unwrap()).await;
    open(&mut streams).await;
    let headers = [ORIGIN, JSON, &format!("Cookie: {away}")];
    let reopened = f
        .send("POST", "/browser", &headers, r#"{"action":"open"}"#)
        .await;
    ended(&reopened);
    assert_eq!(
        f.access(&phone, &json!({"action":"list"})).await.status,
        403
    );
    assert_eq!(devices(&mut f, &bearers).await, [2, 3, 4]);

    // End the others. A session on an older page counts as a browser as well.
    let (_, tablet) = f.seat("User-Agent: Safari/604.1 iPad", f.alex).await;
    f.list(&old).await;
    f.act(&seat, json!({"action":"end_browsers"}), 204).await;
    assert_eq!(f.access(&old, &json!({"action":"list"})).await.status, 403);
    ended(&f.browser(&tablet, json!({"action":"open"})).await);
    assert_eq!(f.list(&seat).await["browsers"].as_array().unwrap().len(), 1);
    f.act(&seat, json!({"action":"revoke_apps"}), 204).await;
    let mut own = streams.pop().unwrap();
    for stream in &mut streams {
        closed(stream).await;
    }
    open(std::slice::from_mut(&mut own)).await;
    assert_eq!(devices(&mut f, &bearers).await, [4]);
    assert_eq!(f.identity(&bearers[4]).await.status, 200);

    // A later sign-in of this browser on an older page is not a second one.
    let mut again = f.session(FIREFOX, f.alex).await;
    again.cookies = format!("{}; {web}", again.cookies);
    let list = f.list(&again).await["browsers"].take();
    assert_eq!(list.as_array().unwrap().len(), 1);
    f.act(
        &again,
        json!({"action":"end_browser","browser":list[0]["id"]}),
        409,
    )
    .await;
    f.act(&again, json!({"action":"end_browsers"}), 204).await;
    assert_eq!(f.identity(&bearers[4]).await.status, 200);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn last_use_never_waits() {
    let mut f = fixture().await;
    let bearer = hex::encode(digest("bearer"));
    sqlx::query(
        "INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
         VALUES ($1,sha256('code'),$2,1,0,'https://a.test/','{read}')",
    )
    .bind(digest(&bearer))
    .bind(f.members[0])
    .execute(&mut f.admin)
    .await
    .unwrap();
    const USED: &str = "SELECT bool_and(used_at IS NOT NULL) FROM fedis.issued_tokens";
    let mut busy = connect(&f.cluster.primary()).await.unwrap();
    let mut tx = busy.begin().await.unwrap();
    sqlx::query("SELECT FROM fedis.issued_tokens FOR SHARE")
        .execute(&mut *tx)
        .await
        .unwrap();
    assert_eq!(f.identity(&bearer).await.status, 200);
    assert!(!f.check(USED).await);
    let mut runtime = f.runtime().await;
    let note = sqlx::query("SELECT fedis.note_use($1)")
        .bind(digest(&bearer))
        .execute(&mut runtime);
    let refused = tokio::time::timeout(LIMIT, note)
        .await
        .unwrap()
        .unwrap_err();
    let refused = refused.as_database_error().unwrap();
    assert_eq!(refused.code().as_deref(), Some("55P03"));
    tx.commit().await.unwrap();
    // The next request makes up for it, later ones write nothing.
    assert_eq!(f.identity(&bearer).await.status, 200);
    assert!(f.check(USED).await);
    f.run("UPDATE fedis.issued_tokens SET used_at=NULL").await;
    assert_eq!(f.identity(&bearer).await.status, 200);
    assert!(!f.check(USED).await);
    // A refused request is no use.
    let wrong = hex::encode(digest("wrong"));
    assert_eq!(f.identity(&wrong).await.status, 401);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn removal_races() {
    let mut f = fixture().await;
    let mut first = f.runtime().await;
    let mut second = f.runtime().await;
    let change = |operation: &str, item: &str| {
        format!(
            "SELECT fedis.change_access(sha256('page'),NULL,'{operation}',({item}))::text AS result"
        )
    };
    let key =
        |name: &str| format!("SELECT id FROM fedis.passkeys WHERE credential_id=sha256('{name}')");
    // A login by passkey takes both steps in one transaction, as in passkey.rs.
    let login = "WITH k AS MATERIALIZED (
            SELECT person FROM fedis.login_key((SELECT passkey_handle::text FROM fedis.users
                WHERE email='alex@one.test'),sha256('phone')))
        SELECT s.fresh::text AS result FROM k, LATERAL fedis.use_session(sha256('new'),sha256('in'),k.person,'passkey') s";
    let exchange =
        "SELECT approved::text AS result FROM fedis.exchange_code(repeat('a',64),sha256('code'),
        'https://a.test/',sha256('proof'),sha256('app'))";
    let remember =
        "SELECT fedis.remember_browser(sha256('other'),NULL,sha256('web'))::text AS result";
    let laptop = change("remove_key", &key("laptop")).replace("'page'", "'other'");
    let phone = change("remove_key", &key("phone"));
    let others = change("end_browsers", "NULL");
    // Each pair runs in both orders. The second always waits for the first.
    // Name both results and what is left of keys, sessions, grants and tokens.
    for (name, one, two, results, left) in [
        (
            "login, then removal",
            login,
            &*phone,
            [Some("true"), Some("204")],
            [1, 3, 0, 0],
        ),
        (
            "removal, then login",
            &phone,
            login,
            [Some("204"), None],
            [1, 2, 0, 0],
        ),
        (
            "two last keys",
            &phone,
            &laptop,
            [Some("204"), Some("409")],
            [1, 2, 0, 0],
        ),
        (
            "two last keys, reversed",
            &laptop,
            &phone,
            [Some("204"), Some("409")],
            [1, 2, 0, 0],
        ),
        (
            "exchange, then revocation",
            exchange,
            &change("revoke_apps", "NULL"),
            [Some("{read}"), Some("204")],
            [2, 2, 0, 0],
        ),
        (
            "revocation, then exchange",
            &change("revoke_apps", "NULL"),
            exchange,
            [Some("204"), None],
            [2, 2, 0, 0],
        ),
        (
            "remembering, then the end",
            remember,
            &others,
            [Some("true"), Some("204")],
            [2, 1, 0, 0],
        ),
        (
            "the end, then remembering",
            &others,
            remember,
            [Some("204"), Some("false")],
            [2, 1, 0, 0],
        ),
        (
            "login, then the end",
            login,
            &others,
            [Some("true"), Some("204")],
            [2, 1, 0, 0],
        ),
    ] {
        f.run(
            "DELETE FROM fedis.browser_grants; DELETE FROM fedis.issued_tokens;
             DELETE FROM fedis.browser_sessions; DELETE FROM fedis.passkeys;
             DELETE FROM fedis.authorization_codes;
             SELECT fedis.start_session(sha256('new'));
             INSERT INTO fedis.browser_sessions(digest,user_id,method,authenticated_at,idle_until,ends_at)
                SELECT sha256(n::bytea),id,'passkey',now(),now()+interval '9 minutes',now()+interval '9 minutes'
                FROM fedis.users, (VALUES ('page'),('other')) s(n) WHERE email='alex@one.test';
             INSERT INTO fedis.passkeys(credential_id,user_id,passkey)
                SELECT sha256(n::bytea),id,'x' FROM fedis.users, (VALUES ('phone'),('laptop')) k(n)
                WHERE email='alex@one.test';
             INSERT INTO fedis.authorization_codes
                SELECT sha256('code'),m.id,1,0,'https://a.test/','{read}',sha256('proof'),now()+interval '1 minute'
                FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
                WHERE u.email='alex@one.test' AND m.role='editor';",
        )
        .await;
        let read = |sql: &str| {
            sqlx::query_scalar::<_, Option<String>>(sqlx::AssertSqlSafe(sql.to_owned()))
        };
        // Resolve the keys as the owner, since the runtime reads no table.
        let mut resolved = vec![];
        for sql in [one, two] {
            let mut sql = sql.to_owned();
            for n in ["phone", "laptop"] {
                let id: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(key(n)))
                    .fetch_one(&mut f.admin)
                    .await
                    .unwrap();
                sql = sql.replace(&key(n), &id.to_string());
            }
            let handle: String = sqlx::query_scalar(
                "SELECT passkey_handle::text FROM fedis.users WHERE email='alex@one.test'",
            )
            .fetch_one(&mut f.admin)
            .await
            .unwrap();
            resolved.push(sql.replace(
                "(SELECT passkey_handle::text FROM fedis.users\n                WHERE email='alex@one.test')",
                &format!("'{handle}'"),
            ));
        }
        let mut tx = first.begin().await.unwrap();
        let begun = read(&resolved[0]).fetch_optional(&mut *tx).await.unwrap();
        let mut waiting = Box::pin(read(&resolved[1]).fetch_optional(&mut second));
        let early = tokio::time::timeout(Duration::from_millis(100), &mut waiting).await;
        assert!(early.is_err(), "{name} did not wait");
        tx.commit().await.unwrap();
        let ended = waiting.await.unwrap();
        assert_eq!(
            [begun.flatten().as_deref(), ended.flatten().as_deref()],
            results,
            "{name}"
        );
        let rest: Vec<i64> = sqlx::query_scalar(
            "SELECT unnest(ARRAY[(SELECT count(*) FROM fedis.passkeys),
                (SELECT count(*) FROM fedis.browser_sessions WHERE user_id IS NOT NULL),
                (SELECT count(*) FROM fedis.browser_grants),
                (SELECT count(*) FROM fedis.issued_tokens)])",
        )
        .fetch_all(&mut f.admin)
        .await
        .unwrap();
        assert_eq!(rest, left, "{name}");
    }
}

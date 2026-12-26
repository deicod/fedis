//! `elevate` and the role on credentials: who gets a bearer for staff work,
//! what ends it and what clients learn about an appointment.
use super::access::Seat;
use super::*;

const RULES: &str = "/api/v1/admin/domain_blocks";
const RULE: &str = r#"{"domain":"peer.test","severity":"suspend"}"#;
pub(super) const ADMIN: &[(&str, &str)] = &[("instance_admin", "instance")];
const ACTING: &str = "SELECT EXISTS (SELECT FROM fedis.issued_tokens WHERE session_id IS NOT NULL)";

/// The cookie and form token that belong to the secret of a session
fn seat(secret: &str) -> Seat {
    Seat {
        cookies: format!("Cookie: __Host-fedis={secret}"),
        csrf: format!(
            "X-CSRF-Token: {}",
            hex::encode(digest(&format!("csrf:{secret}")))
        ),
    }
}

impl Fixture {
    /// A login of Alex verified just now, apart from the limit on new sessions.
    /// Its secret is the digest of the name.
    pub(super) async fn desk(&mut self, name: &str) -> Seat {
        let secret = hex::encode(digest(name));
        sqlx::query(
            "INSERT INTO fedis.browser_sessions(digest,user_id,method,authenticated_at,idle_until,ends_at)
             VALUES ($1,$2,'passkey',clock_timestamp(),now()+interval '1 minute',now()+interval '12 hours')",
        )
        .bind(digest(&secret))
        .bind(self.alex)
        .execute(&mut self.admin)
        .await
        .unwrap();
        seat(&secret)
    }

    pub(super) async fn appoint(&mut self, member: Option<i64>, grants: &[(&str, &str)]) {
        let (actions, targets): (Vec<&str>, Vec<&str>) = grants.iter().copied().unzip();
        sqlx::query("SELECT fedis.set_staff($1,$2,$3,$4)")
            .bind(self.alex)
            .bind(member)
            .bind(actions)
            .bind(targets)
            .execute(&mut self.admin)
            .await
            .unwrap();
    }

    pub(super) async fn elevate(&self, seat: &Seat, member: i64) -> Answer {
        let body = json!({"action":"elevate","membership":member.to_string()});
        let headers = [ORIGIN, JSON, &seat.cookies, &seat.csrf];
        self.send("POST", "/browser", &headers, &body.to_string())
            .await
    }

    async fn staff(&self, seat: &Seat, member: i64) -> String {
        let answer = self.elevate(seat, member).await;
        assert_eq!(answer.status, 200);
        assert_eq!(self.rules(token(&answer)).await, 200);
        token(&answer).to_owned()
    }

    async fn rules(&self, bearer: &str) -> u16 {
        self.api("GET", RULES, bearer, "").await.status
    }

    async fn role(&self, bearer: &str) -> Value {
        let answer = self.identity(bearer).await;
        assert_eq!(answer.status, 200);
        answer.body["role"].clone()
    }
}

pub(super) fn token(answer: &Answer) -> &str {
    answer.body["access_token"].as_str().unwrap()
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn a_fresh_login_of_the_appointed_profile() {
    let mut f = fixture().await;
    let [alex, band, team, jo] = f.members;

    // Owning a profile is no appointment, and a login has to follow one.
    let early = f.desk("early").await;
    assert_eq!(f.elevate(&early, alex).await.status, 403);
    f.appoint(Some(band), ADMIN).await;
    assert_eq!(f.elevate(&early, band).await.status, 403);

    let desk = f.desk("desk").await;
    for other in [alex, team, jo, 0] {
        assert_eq!(f.elevate(&desk, other).await.status, 403);
    }
    let headers = [ORIGIN, JSON, &desk.cookies, &desk.csrf];
    for body in [
        json!({"action":"elevate"}),
        json!({"action":"elevate","membership":null}),
        json!({"action":"elevate","membership":band}),
        json!({"action":"elevate","membership":"band"}),
        json!({"action":"elevate","membership":band.to_string(),"scope":"admin:write"}),
    ] {
        let answer = f
            .send("POST", "/browser", &headers, &body.to_string())
            .await;
        assert_eq!(answer.status, 403, "{body}");
    }
    let (mut client, web) = f.seat("X-Agent: 1", f.alex).await;
    let body = json!({"action":"elevate","membership":band.to_string()}).to_string();
    let anonymous = f.send("GET", "/session", &[], "").await.cookies[0].clone();
    let anonymous = seat(&anonymous.split_once('=').unwrap().1[..64]);
    let only_grant = format!("Cookie: {web}");
    for headers in [
        &[ORIGIN, JSON, &desk.cookies][..],
        &[ORIGIN, JSON, &desk.cookies, &early.csrf],
        &[ORIGIN, JSON, &only_grant, &desk.csrf],
        &[ORIGIN, JSON, &anonymous.cookies, &anonymous.csrf],
        &[JSON, &desk.cookies, &desk.csrf],
        &[
            "Origin: https://other.test",
            JSON,
            &desk.cookies,
            &desk.csrf,
        ],
        &[
            ORIGIN,
            "Content-Type: text/plain",
            &desk.cookies,
            &desk.csrf,
        ],
    ] {
        let answer = f.send("POST", "/browser", headers, &body).await;
        assert_eq!((answer.status, answer.body), (403, Value::Null));
    }
    assert!(
        f.check("SELECT NOT EXISTS (SELECT FROM fedis.issued_tokens)")
            .await
    );

    // The bearer does staff work and nothing else.
    let mut staff = f.elevate(&desk, band).await;
    assert_eq!((staff.status, staff.cookies.len()), (200, 0));
    let bearer = token(&staff).to_owned();
    assert_eq!(bearer.len(), 64);
    let left = staff.body["expires_in"].take();
    assert!((1790..=1800).contains(&left.as_i64().unwrap()));
    assert_eq!(
        staff.body,
        json!({"access_token":bearer,"token_type":"Bearer","scope":"admin:read admin:write",
            "expires_in":null,"membership":band.to_string()})
    );
    assert_eq!(f.rules(&bearer).await, 200);
    assert_eq!(f.identity(&bearer).await.status, 403);
    let post = r#"{"status":"x","visibility":"public"}"#;
    assert_eq!(
        f.api("POST", "/api/v1/statuses", &bearer, post)
            .await
            .status,
        403
    );
    assert_eq!(f.api("POST", RULES, &bearer, RULE).await.status, 200);

    // Reading and writing as a member stays with the browser grant, which never
    // reaches staff routes, not even for the designated profile.
    let opened = f
        .browser(&web, json!({"action":"open","membership":band.to_string()}))
        .await;
    assert_eq!(opened.body["scope"], "read write follow push");
    let member = token(&opened).to_owned();
    assert!(matches!(f.rules(&member).await, 401 | 403));
    assert!(matches!(
        f.api("POST", RULES, &member, RULE).await.status,
        401 | 403
    ));
    for change in [
        "scopes=ARRAY['admin:read'] WHERE session_id IS NULL",
        "scopes=scopes||ARRAY['admin:write'] WHERE session_id IS NULL",
        "scopes=scopes||ARRAY['read'] WHERE session_id IS NOT NULL",
        "session_id=(SELECT min(id) FROM fedis.browser_sessions) WHERE session_id IS NULL",
        "grant_id=(SELECT min(id) FROM fedis.browser_grants) WHERE session_id IS NOT NULL",
        "session_id=NULL WHERE session_id IS NOT NULL",
        "grant_id=NULL WHERE grant_id IS NOT NULL",
        "expires_at=NULL WHERE session_id IS NOT NULL",
    ] {
        let error = sqlx::query(sqlx::AssertSqlSafe(format!(
            "UPDATE fedis.issued_tokens SET {change}"
        )))
        .execute(&mut f.admin)
        .await
        .unwrap_err();
        let error = error.as_database_error().unwrap();
        assert_eq!(error.code().as_deref(), Some("23514"), "{change}");
    }
    let mut runtime = f.runtime().await;
    assert!(
        sqlx::query("SELECT fedis.staff_role(1)")
            .execute(&mut runtime)
            .await
            .is_err()
    );

    // Five minutes later the bearer goes on, but only another login adds one.
    f.run("UPDATE fedis.browser_sessions SET authenticated_at=clock_timestamp()-interval '5 minutes' WHERE user_id IS NOT NULL")
        .await;
    assert_eq!(f.elevate(&desk, band).await.status, 403);
    assert_eq!(f.elevate(&client, band).await.status, 403);
    assert_eq!(f.rules(&bearer).await, 200);
    let secret = authenticate(
        &mut f.admin,
        &hex::encode(digest("desk")),
        f.alex,
        VerifiedPasskey,
    )
    .await
    .unwrap()
    .unwrap();
    client = seat(&secret);
    assert_eq!(f.elevate(&desk, band).await.status, 403);
    assert_eq!(f.rules(&bearer).await, 200);
    let mut bearers = vec![bearer];
    for _ in 0..32 {
        bearers.push(token(&f.elevate(&client, band).await).to_owned());
    }
    // One login holds 32 of them. The oldest makes room.
    assert_eq!(f.rules(&bearers[0]).await, 401);
    assert_eq!(f.rules(&bearers[1]).await, 200);
    assert_eq!(f.rules(&bearers[32]).await, 200);
    assert_eq!(f.identity(&member).await.status, 200);

    // A login that ends sooner takes the bearer along.
    f.run("UPDATE fedis.browser_sessions SET ends_at=clock_timestamp()+interval '10 minutes'")
        .await;
    let short = f.elevate(&client, band).await;
    assert!((590..=600).contains(&short.body["expires_in"].as_i64().unwrap()));
    f.run("UPDATE fedis.issued_tokens SET expires_at=clock_timestamp()")
        .await;
    assert_eq!(f.rules(token(&short)).await, 401);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn every_end_reaches_the_staff_bearer() {
    let mut f = fixture().await;
    let [_, band, team, _] = f.members;
    f.appoint(Some(band), ADMIN).await;
    let (client, web) = f.seat("X-Agent: 1", f.alex).await;
    let member = f.open(&web, band).await;

    // Signing out in either way, or from another browser
    let form = "Content-Type: application/x-www-form-urlencoded";
    for (name, path, kind, body) in [
        ("form", "/logout", form, None),
        ("button", "/browser", JSON, Some(r#"{"action":"forget"}"#)),
        (
            "other",
            "/access",
            JSON,
            Some(r#"{"action":"end_browsers"}"#),
        ),
    ] {
        let desk = f.desk(name).await;
        let bearer = f.staff(&desk, band).await;
        let csrf = desk.csrf.replace("X-CSRF-Token: ", "csrf=");
        let asking = if name == "other" { &client } else { &desk };
        let headers = [ORIGIN, kind, &asking.cookies, &asking.csrf];
        let answer = f.send("POST", path, &headers, body.unwrap_or(&csrf)).await;
        assert_eq!(answer.status, 204, "{name}");
        assert_eq!(f.rules(&bearer).await, 401, "{name}");
        assert!(!f.check(ACTING).await, "{name}");
    }

    // Withdrawing or replacing the appointment leaves the member signed in.
    for (member_id, grants) in [
        (None, &[][..]),
        (Some(band), &[("read_report", "65537")]),
        (Some(team), ADMIN),
    ] {
        f.appoint(Some(band), ADMIN).await;
        let desk = f.desk(&format!("{member_id:?}")).await;
        let bearer = f.staff(&desk, band).await;
        f.appoint(member_id, grants).await;
        assert_eq!(f.rules(&bearer).await, 401);
        assert!(!f.check(ACTING).await);
        // The login is older than whatever replaced the appointment.
        for profile in [band, team] {
            assert_eq!(f.elevate(&desk, profile).await.status, 403);
        }
        assert_eq!(f.identity(&member).await.status, 200);
    }

    // Losing the profile, its suspension, a new passkey after recovery and the
    // end of the login itself. The last two end every session.
    for (name, profile, change) in [
        (
            "membership",
            team,
            "DELETE FROM fedis.account_memberships WHERE role='editor'",
        ),
        (
            "suspension",
            band,
            "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
             SELECT m.account_id,m.user_id,'suspend','test' FROM fedis.account_memberships m
             JOIN fedis.staff_profiles p ON p.membership_id=m.id",
        ),
        (
            "recovery",
            f.members[0],
            "SELECT fedis.start_session(sha256('recovery'));
             INSERT INTO fedis.recovery_interactions
                SELECT id,sha256('recovery'),now()+interval '1 minute'
                FROM fedis.users WHERE email='alex@one.test';
             SELECT fedis.replace_passkey(sha256('recovery'),id,gen_random_uuid()::text,sha256('key'),'key')
             FROM fedis.users WHERE email='alex@one.test'",
        ),
        (
            "disablement",
            f.members[0],
            "SELECT fedis.disable_user(id) FROM fedis.users WHERE email='alex@one.test'",
        ),
    ] {
        f.appoint(Some(profile), ADMIN).await;
        let desk = f.desk(name).await;
        let bearer = f.staff(&desk, profile).await;
        f.run(change).await;
        assert_eq!(f.rules(&bearer).await, 401, "{name}");
        assert!(!f.check(ACTING).await, "{name}");
        assert_eq!(f.elevate(&desk, profile).await.status, 403, "{name}");
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn withdrawal_during_a_request() {
    let mut f = fixture().await;
    let [_, band, team, _] = f.members;
    let mut runtime = f.runtime().await;
    let mut other = connect(&f.cluster.primary()).await.unwrap();
    const ELEVATE: &str = "SELECT seconds FROM fedis.elevate_browser($1,$2,sha256('bearer'))";
    const WITHDRAW: &str =
        "SELECT fedis.set_staff(user_id,NULL,NULL,NULL) FROM fedis.staff_profiles";
    let wait = Duration::from_millis(100);
    for (name, profile, revoke) in [
        ("withdrawal", band, WITHDRAW),
        (
            "sign-out",
            band,
            "SELECT fedis.sign_out((SELECT max(digest) FROM fedis.browser_sessions),NULL)",
        ),
        (
            "suspension",
            band,
            "INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
             SELECT m.account_id,m.user_id,'suspend','test' FROM fedis.account_memberships m
             JOIN fedis.staff_profiles p ON p.membership_id=m.id",
        ),
        (
            "membership",
            team,
            "DELETE FROM fedis.account_memberships WHERE role='editor'",
        ),
    ] {
        for elevate_first in [true, false] {
            f.run(
                "DELETE FROM fedis.browser_sessions;
                 UPDATE fedis.account_decisions SET reversed_at=now(),reversed_by=1 WHERE reversed_at IS NULL;
                 INSERT INTO fedis.account_memberships(account_id,user_id,role)
                    SELECT a.id,u.id,'editor' FROM fedis.accounts a, fedis.users u
                    WHERE a.username='team' AND u.email='alex@one.test' ON CONFLICT DO NOTHING",
            )
            .await;
            let profile = if profile == team {
                sqlx::query_scalar("SELECT id FROM fedis.account_memberships WHERE role='editor'")
                    .fetch_one(&mut f.admin)
                    .await
                    .unwrap()
            } else {
                profile
            };
            f.appoint(Some(profile), ADMIN).await;
            f.desk(name).await;
            let elevating = || {
                sqlx::query_scalar::<_, i32>(ELEVATE)
                    .bind(digest(&hex::encode(digest(name))))
                    .bind(profile)
            };
            if elevate_first {
                let mut tx = runtime.begin().await.unwrap();
                assert!(elevating().fetch_one(&mut *tx).await.unwrap() > 1790);
                let mut ending = Box::pin(sqlx::query(revoke).execute(&mut other));
                let early = tokio::time::timeout(wait, &mut ending).await;
                assert!(early.is_err(), "{name} did not wait");
                tx.commit().await.unwrap();
                ending.await.unwrap();
            } else {
                let mut tx = other.begin().await.unwrap();
                sqlx::query(revoke).execute(&mut *tx).await.unwrap();
                let mut asking = Box::pin(elevating().fetch_optional(&mut runtime));
                let early = tokio::time::timeout(wait, &mut asking).await;
                assert!(early.is_err(), "{name} was not awaited");
                tx.commit().await.unwrap();
                assert_eq!(asking.await.unwrap(), None, "{name}");
            }
            assert!(!f.check(ACTING).await, "{name}");
        }
    }

    // A change that meets an open withdrawal waits for it and then does nothing.
    f.appoint(Some(band), ADMIN).await;
    let desk = f.desk("change").await;
    let bearer = f.staff(&desk, band).await;
    let mut tx = other.begin().await.unwrap();
    sqlx::query(WITHDRAW).execute(&mut *tx).await.unwrap();
    let release = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        tx.commit().await.unwrap();
        std::time::Instant::now()
    };
    let change = async {
        let answer = f.api("POST", RULES, &bearer, RULE).await;
        (answer, std::time::Instant::now())
    };
    let ((answer, answered), withdrawn) = tokio::join!(change, release);
    assert!(answer.status >= 400 && answer.status < 500);
    assert!(answered > withdrawn);
    assert!(
        f.check("SELECT NOT EXISTS (SELECT FROM fedis.domain_rules)")
            .await
    );

    // The other way round the withdrawal waits for the change.
    f.appoint(Some(band), ADMIN).await;
    let desk = f.desk("last").await;
    let bearer = f.staff(&desk, band).await;
    let mut tx = runtime.begin().await.unwrap();
    let person: Option<i64> =
        sqlx::query_scalar("SELECT fedis.authorize_staff($1,NULL,'manage_instance','instance')")
            .bind(digest(&bearer))
            .fetch_one(&mut *tx)
            .await
            .unwrap();
    assert_eq!(person, Some(f.alex));
    let mut ending = Box::pin(sqlx::query(WITHDRAW).execute(&mut other));
    assert!(tokio::time::timeout(wait, &mut ending).await.is_err());
    tx.commit().await.unwrap();
    ending.await.unwrap();
    assert_eq!(f.rules(&bearer).await, 401);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn the_role_names_what_a_grant_covers() {
    let mut f = fixture().await;
    let [alex, band, team, jo] = f.members;
    // Positions of the flags in the reference's app/models/user_role.rb
    let (audit, reports, federation) = (1 << 2, 1 << 4, 1 << 5);
    let (settings, blocks, appeals, users, rules) = (1 << 6, 1 << 7, 1 << 9, 1 << 10, 1 << 12);
    let own = settings | blocks | rules;
    let bits = [
        ("read_report", reports),
        ("assign_report", reports),
        ("resolve_report", reports),
        ("moderate_post", reports),
        ("moderate_account", users),
        ("warn", users),
        ("manage_domain", federation),
        ("review_appeal", appeals),
        ("read_audit", audit),
        ("manage_instance", own),
        (
            "instance_admin",
            audit | reports | federation | appeals | users | own,
        ),
    ];
    // A new action needs a bit here as well.
    let mut stored: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT m[1] FROM pg_constraint, regexp_matches(pg_get_constraintdef(oid),'''([a-z_]+)''','g') m
         WHERE conname='staff_permissions_check' AND m[1]<>'instance'",
    )
    .fetch_all(&mut f.admin)
    .await
    .unwrap();
    let mut names = bits.map(|(name, _)| name);
    stored.sort();
    names.sort();
    assert_eq!(stored, names);

    let role = |id: &str, name: &str, permissions: i32| {
        json!({"id":id,"name":name,"color":"","permissions":permissions.to_string(),
            "highlighted":false,"collection_limit":0})
    };
    sqlx::query("CREATE TEMP TABLE roles(mask int, role jsonb)")
        .execute(&mut f.admin)
        .await
        .unwrap();
    sqlx::query("SELECT set_config('test.actions',$1,false), set_config('test.member',$2,false)")
        .bind(bits.map(|(name, _)| name).join(","))
        .bind(band.to_string())
        .execute(&mut f.admin)
        .await
        .unwrap();
    f.run(
        "DO $$
        DECLARE
            member bigint := current_setting('test.member')::bigint;
            person bigint := (SELECT user_id FROM fedis.account_memberships WHERE id=member);
            chosen text[];
        BEGIN
            FOR mask IN 1..2047 LOOP
                SELECT array_agg(name) INTO chosen
                    FROM unnest(string_to_array(current_setting('test.actions'),',')) WITH ORDINALITY a(name,i)
                    WHERE mask >> (i-1)::int & 1 = 1;
                PERFORM fedis.replace_staff(person,member,chosen,array_fill('instance'::text,ARRAY[cardinality(chosen)]));
                INSERT INTO roles SELECT mask, fedis.member_credentials(member)::jsonb->'role';
            END LOOP;
        END $$",
    )
    .await;
    let roles: Vec<(i32, String)> =
        sqlx::query_as("SELECT mask, role::text FROM roles ORDER BY mask")
            .fetch_all(&mut f.admin)
            .await
            .unwrap();
    assert_eq!(roles.len(), 2047);
    for (mask, found) in roles {
        let granted = bits.iter().enumerate().filter(|(i, _)| mask >> i & 1 == 1);
        let permissions = granted.fold(0, |all, (_, (_, bit))| all | bit);
        assert_eq!(permissions & 1, 0);
        let expected = if mask & 1 << 10 == 0 {
            role("2", "Staff", permissions)
        } else {
            role("1", "Administrator", 5876)
        };
        let found: Value = serde_json::from_str(&found).unwrap();
        assert_eq!(found, expected, "{mask:b}");
    }

    // Clients read it on every credential account. It belongs to one person in
    // one profile, so neither their other profiles nor colleagues show it.
    let web = f.remember().await;
    let everyone = role("-99", "", 0);
    f.appoint(None, &[]).await;
    let bearers = [f.open(&web, alex).await, f.open(&web, team).await];
    let colleague = "7".repeat(64);
    sqlx::query(
        "INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
         VALUES ($1,sha256('code'),$2,1,0,'https://a.test/','{read}')",
    )
    .bind(digest(&colleague))
    .bind(jo)
    .execute(&mut f.admin)
    .await
    .unwrap();
    for bearer in &bearers {
        assert_eq!(f.role(bearer).await, everyone);
    }
    f.appoint(Some(team), &[("read_report", "65537"), ("read_audit", "1")])
        .await;
    let staff = role("2", "Staff", audit | reports);
    assert_eq!(f.role(&bearers[0]).await, everyone);
    assert_eq!(f.role(&bearers[1]).await, staff);
    assert_eq!(f.role(&colleague).await, everyone);
    let opened = f
        .browser(&web, json!({"action":"open","membership":team.to_string()}))
        .await;
    assert_eq!(opened.body["account"]["role"], staff);
    assert!(!opened.body["profiles"].to_string().contains("65537"));
    let saved = f
        .api(
            "PATCH",
            "/api/v1/accounts/update_credentials",
            &bearers[1],
            r#"{"discoverable":true}"#,
        )
        .await;
    assert_eq!((saved.status, &saved.body["role"]), (200, &staff));
    f.appoint(None, &[]).await;
    assert_eq!(f.role(&bearers[1]).await, everyone);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn settings_need_their_own_action() {
    let mut f = fixture().await;
    let [_, band, ..] = f.members;
    let refused = sqlx::query("SELECT fedis.set_staff($1,$2,'{manage_instance}','{65537}')")
        .bind(f.alex)
        .bind(band)
        .execute(&mut f.admin)
        .await
        .unwrap_err();
    let refused = refused.as_database_error().unwrap();
    assert_eq!(refused.code().as_deref(), Some("23514"));
    f.run("UPDATE fedis.oauth_applications SET scopes=scopes||'{admin:read,admin:write,admin:write:reports}' WHERE id=1")
        .await;
    let mut runtime = f.runtime().await;
    for (grants, allowed) in [
        (ADMIN, true),
        (&[("manage_instance", "instance")][..], true),
        (&[("read_audit", "instance"), ("warn", "instance")], false),
    ] {
        f.appoint(Some(band), grants).await;
        let desk = f.desk(grants[0].0).await;
        let answer = f.elevate(&desk, band).await;
        let secret = hex::encode(digest(grants[0].0));
        let mut asked = vec![
            (Some(digest(token(&answer))), None, allowed),
            (None, Some(digest(&secret)), allowed),
        ];
        // The reference has no scope of its own for settings.
        for (scope, enough) in [
            ("admin:write", allowed),
            ("admin:read", false),
            ("admin:write:reports", false),
            ("write", false),
        ] {
            let name = format!("{scope}{}", grants[0].0);
            sqlx::query(
                "INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
                 VALUES ($1,$1,$2,1,0,'https://a.test/',ARRAY[$3])",
            )
            .bind(digest(&name))
            .bind(band)
            .bind(scope)
            .execute(&mut f.admin)
            .await
            .unwrap();
            asked.push((Some(digest(&name)), None, enough));
        }
        for (i, (bearer, browser, enough)) in asked.into_iter().enumerate() {
            let person: Option<i64> = sqlx::query_scalar(
                "SELECT fedis.authorize_staff($1,$2,'manage_instance','instance')",
            )
            .bind(&bearer)
            .bind(&browser)
            .fetch_one(&mut runtime)
            .await
            .unwrap();
            assert_eq!(person, enough.then_some(f.alex), "{grants:?} {i}");
        }
    }
}

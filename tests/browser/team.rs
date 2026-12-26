//! `POST /team`: what owners see and change, checked over HTTP with several
//! people at once. `session/passkey.rs` invites with software keys.
use super::access::{Seat, closed, open};
use super::*;

const AGENT: &str = "User-Agent: Firefox/146.0";

/// Alex owns @project. The others have a profile of their own and Pat shares one.
struct Crew {
    f: Fixture,
    project: String,
    alex: Seat,
    jo: Seat,
    sam: Seat,
    bea: Seat,
}

async fn crew() -> Crew {
    let mut f = fixture().await;
    f.run(
        "DELETE FROM fedis.account_memberships m USING fedis.accounts a
            WHERE a.id=m.account_id AND a.username IN ('band','team') AND m.user_id=1;
         UPDATE fedis.users SET email='founder@one.test' WHERE email='jo@one.test';
         SELECT fedis.provision_owner(n||'@one.test',n,sha256(n::bytea))
            FROM unnest('{jo,sam,bea,pat,quiet,project}'::text[]) n;
         UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL;
         INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT a.id,u.id,CASE a.username WHEN 'pat' THEN 'editor' ELSE 'owner' END
            FROM fedis.accounts a, fedis.users u
            WHERE a.username IN ('project','pat') AND u.email='alex@one.test';
         DELETE FROM fedis.account_memberships m USING fedis.users u
            WHERE u.id=m.user_id AND u.email='project@one.test';
         UPDATE fedis.users SET state='disabled' WHERE email='quiet@one.test';",
    )
    .await;
    let project = f
        .text("SELECT id::text FROM fedis.accounts WHERE username='project'")
        .await;
    let mut seats = vec![];
    for name in ["alex", "jo", "sam", "bea"] {
        let user = f.user(name).await;
        seats.push(f.session(AGENT, user).await);
    }
    let [alex, jo, sam, bea] = seats.try_into().ok().unwrap();
    Crew {
        f,
        project,
        alex,
        jo,
        sam,
        bea,
    }
}

impl Fixture {
    async fn text(&mut self, query: &str) -> String {
        sqlx::query_scalar(sqlx::AssertSqlSafe(query))
            .fetch_one(&mut self.admin)
            .await
            .unwrap()
    }

    async fn user(&mut self, name: &str) -> i64 {
        sqlx::query_scalar("SELECT id FROM fedis.users WHERE email=$1||'@one.test'")
            .bind(name)
            .fetch_one(&mut self.admin)
            .await
            .unwrap()
    }

    async fn team(&self, seat: &Seat, body: &Value) -> Answer {
        let headers = [ORIGIN, JSON, &seat.cookies, &seat.csrf];
        self.send("POST", "/team", &headers, &body.to_string())
            .await
    }

    async fn agreed(&self, seat: &Seat, body: Value) -> Value {
        let answer = self.team(seat, &body).await;
        assert_eq!(answer.status, 200, "{body}");
        answer.body
    }

    async fn refused(&self, seat: &Seat, body: Value, status: u16) {
        let answer = self.team(seat, &body).await;
        assert_eq!(
            (answer.status, answer.body),
            (status, Value::Null),
            "{body}"
        );
    }
}

impl Crew {
    fn ask(&self, action: &str, rest: Value) -> Value {
        let mut body = json!({"action":action, "profile":self.project});
        body.as_object_mut()
            .unwrap()
            .extend(rest.as_object().unwrap().clone());
        body
    }
    fn list(&self) -> Value {
        self.ask("list", json!({}))
    }
    fn leave(&self) -> Value {
        self.ask("leave", json!({}))
    }
    fn invite(&self, handle: &str, role: &str) -> Value {
        self.ask("invite", json!({"handle":handle, "role":role}))
    }
    fn change(&self, member: &str, operation: &str) -> Value {
        self.ask(
            "change",
            json!({"membership":member, "operation":operation}),
        )
    }
    fn exception(&self, member: &str, permission: &str, setting: &str) -> Value {
        self.ask(
            "exception",
            json!({"membership":member, "permission":permission, "setting":setting}),
        )
    }

    /// Invite and accept. Returns the membership.
    async fn join(&self, seat: &Seat, handle: &str, role: &str) -> String {
        let offer = self.f.agreed(&self.alex, self.invite(handle, role)).await;
        let accept = json!({"action":"accept", "invitation":offer["id"]});
        let joined = self.f.agreed(seat, accept).await;
        joined["membership"].as_str().unwrap().to_owned()
    }

    async fn own(&mut self) -> String {
        let query = "SELECT m.id::text FROM fedis.account_memberships m JOIN fedis.accounts a
            ON a.id=m.account_id WHERE a.username='project' AND m.user_id=1";
        self.f.text(query).await
    }

    /// Everything a refused request must leave alone.
    async fn state(&mut self) -> String {
        self.f
            .text(
                "SELECT concat_ws('|',(SELECT string_agg(m::text,',' ORDER BY id) FROM fedis.account_memberships m),
                    (SELECT string_agg(p::text,',' ORDER BY p) FROM fedis.membership_permissions p),
                    (SELECT string_agg(i::text,',' ORDER BY id) FROM fedis.team_invitations i),
                    (SELECT count(*) FROM fedis.owner_proofs),
                    (SELECT count(*) FROM fedis.membership_history),
                    (SELECT count(*) FROM fedis.issued_tokens))",
            )
            .await
    }

    /// A seat of its own, because a request borrows the whole crew.
    async fn seat(&mut self, name: &str) -> Seat {
        let user = self.f.user(name).await;
        self.f.session(AGENT, user).await
    }

    async fn queue(&mut self, first: (&Seat, Value), second: (&Seat, Value)) -> (u16, u16) {
        self.line_up(Work::Team(first.0, first.1), Work::Team(second.0, second.1))
            .await
    }

    /// Let two requests wait for the profile in this order, then let both go.
    async fn line_up(&mut self, first: Work<'_>, second: Work<'_>) -> (u16, u16) {
        let mut holder = connect(&self.f.cluster.primary()).await.unwrap();
        let mut watch = connect(&self.f.cluster.primary()).await.unwrap();
        let mut tx = holder.begin().await.unwrap();
        sqlx::query("SELECT FROM fedis.accounts WHERE username='project' FOR UPDATE")
            .execute(&mut *tx)
            .await
            .unwrap();
        let f = &self.f;
        let (a, b, ()) = tokio::join!(
            f.work(&first),
            async {
                waiting(&mut watch, 1).await;
                f.work(&second).await
            },
            async {
                let mut watch = connect(&f.cluster.primary()).await.unwrap();
                waiting(&mut watch, 2).await;
                tx.commit().await.unwrap();
            }
        );
        (a, b)
    }
}

enum Work<'a> {
    Team(&'a Seat, Value),
    Post(&'a str),
}

const POST: &str = r#"{"status":"Hello from the team","visibility":"public"}"#;

impl Fixture {
    async fn work(&self, work: &Work<'_>) -> u16 {
        match work {
            Work::Team(seat, body) => self.team(seat, body).await.status,
            Work::Post(bearer) => {
                let answer = self.api("POST", "/api/v1/statuses", bearer, POST).await;
                answer.status
            }
        }
    }
}

async fn waiting(db: &mut PgConnection, count: i64) {
    for _ in 0..180 {
        let now: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock' AND usename='fedis_runtime'",
        )
        .fetch_one(&mut *db)
        .await
        .unwrap();
        if now >= count {
            return;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    panic!("{count} requests should wait");
}

fn rights(entry: &Value) -> Vec<&str> {
    let list = entry["permissions"].as_array().unwrap().iter();
    list.map(|p| p.as_str().unwrap()).collect()
}

fn may(entry: &Value, action: &str) -> bool {
    rights(entry).contains(&action)
}

/// What an answer says about the one member it concerns.
fn effect(answer: &Value) -> (&Value, &Value, bool) {
    let [change] = &answer["changes"].as_array().unwrap()[..] else {
        panic!("expected one change: {answer}")
    };
    let opens = answer["opens_private_messages"].as_bool().unwrap();
    (&change["before"], &change["after"], opens)
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn jo_and_sam() {
    let mut c = crew().await;
    let own = c.own().await;

    // A preview tells the same as the change and stores nothing.
    let before = c.state().await;
    for (handle, role, opens) in [("@Jo@one.test", "editor", false), ("sam", "manager", true)] {
        let mut trial = c.invite(handle, role);
        trial["preview"] = json!(true);
        let answer = c.f.agreed(&c.alex, trial).await;
        let (old, new, opened) = effect(&answer);
        assert!(old.is_null() && new["role"] == role);
        assert_eq!((opened, may(new, "read_direct")), (opens, opens), "{role}");
    }
    assert_eq!(c.state().await, before);

    let offer =
        c.f.agreed(&c.alex, c.invite("@Jo@one.test", "editor"))
            .await;
    let roster = c.f.agreed(&c.alex, c.list()).await;
    assert_eq!(roster["invitations"][0]["id"], offer["id"]);
    assert_eq!(roster["invitations"][0]["username"], "jo");
    assert_eq!(roster["invitations"][0]["role"], "editor");
    let inbox = c.f.agreed(&c.jo, json!({"action":"inbox"})).await;
    assert_eq!(inbox[0]["username"], "project");
    assert_eq!(
        inbox[0]["expires_at"],
        roster["invitations"][0]["expires_at"]
    );
    assert!(inbox[0]["expires_at"].as_str().unwrap().contains('T'));
    // The invited person learns the same as the owner before the offer.
    assert_eq!(inbox[0]["permissions"], effect(&offer).1["permissions"]);
    let accept = json!({"action":"accept", "invitation":offer["id"]});
    let joined = c.f.agreed(&c.jo, accept).await;
    let jo = joined["membership"].as_str().unwrap().to_owned();
    let sam = c.join(&c.sam, "@sam", "manager").await;

    let answer =
        c.f.agreed(&c.alex, c.exception(&jo, "edit_profile", "allow"))
            .await;
    let (old, new, opens) = effect(&answer);
    assert!(!may(old, "edit_profile") && may(new, "edit_profile") && !opens);
    let answer =
        c.f.agreed(&c.alex, c.exception(&sam, "read_direct", "deny"))
            .await;
    let (old, new, opens) = effect(&answer);
    assert!(may(old, "read_direct") && !may(new, "read_direct") && !opens);

    // The table in docs/accounts.md, in the roster and in what each person gets.
    let roster = c.f.agreed(&c.alex, c.list()).await;
    assert_eq!(roster["invitations"], json!([]));
    assert_eq!(roster["more"], false);
    let members = roster["members"].as_array().unwrap();
    let entry = |id: &str| members.iter().find(|m| m["membership"] == id).unwrap();
    for (id, role, action, exception, expected) in [
        (&jo, "editor", "publish_public", None, true),
        (&jo, "editor", "edit_profile", Some(true), true),
        (&jo, "editor", "read_direct", None, false),
        (&sam, "manager", "read_direct", Some(false), false),
        (&sam, "manager", "manage_follows", None, true),
    ] {
        let member = entry(id);
        assert_eq!(member["role"], role);
        assert_eq!(
            member["exceptions"].get(action),
            exception.map(Value::from).as_ref()
        );
        assert_eq!(may(member, action), expected, "{role} {action}");
    }
    assert_eq!(members[0]["membership"], own);
    assert_eq!(
        (&members[0]["current"], &members[1]["current"]),
        (&json!(true), &json!(false))
    );
    assert!(members[0]["invited_as"].is_null());
    assert_eq!(entry(&jo)["invited_as"]["username"], "jo");
    for (name, member) in [("jo", &jo), ("sam", &sam)] {
        let user = c.f.user(name).await;
        let (_, web) = c.f.seat(AGENT, user).await;
        let answer =
            c.f.browser(&web, json!({"action":"open","membership":member}))
                .await;
        let profiles = answer.body["profiles"].as_array().unwrap();
        let profile = profiles
            .iter()
            .find(|p| p["membership"] == **member)
            .unwrap();
        assert_eq!(rights(profile), rights(entry(member)), "{name}");
    }

    // Everything that opens earlier private messages says so in advance.
    let before = c.state().await;
    for (body, opens) in [
        (c.change(&jo, "manager"), true),
        (c.change(&jo, "owner"), true),
        (c.change(&jo, "remove"), false),
        (c.change(&sam, "editor"), false),
        // The exception ends with the role.
        (c.change(&sam, "owner"), true),
        (c.exception(&jo, "read_direct", "allow"), true),
        (c.exception(&jo, "send_direct", "allow"), false),
        (c.exception(&jo, "read_followers_only", "allow"), false),
        (c.exception(&jo, "edit_profile", "inherit"), false),
        (c.exception(&sam, "read_direct", "allow"), true),
        (c.exception(&sam, "read_direct", "inherit"), true),
    ] {
        let mut trial = body.clone();
        trial["preview"] = json!(true);
        let answer = c.f.agreed(&c.alex, trial).await;
        assert_eq!(effect(&answer).2, opens, "{body}");
    }
    let mut trial = c.change(&jo, "transfer");
    trial["preview"] = json!(true);
    let answer = c.f.agreed(&c.alex, trial).await;
    let changes = answer["changes"].as_array().unwrap();
    assert_eq!(
        (changes.len(), &answer["opens_private_messages"]),
        (2, &json!(true))
    );
    let mine = changes.iter().find(|m| m["membership"] == own).unwrap();
    assert_eq!(
        (&mine["before"]["role"], &mine["after"]["role"]),
        (&json!("owner"), &json!("manager"))
    );

    // Nobody changes their own exceptions or gives away the powers of an owner.
    let foreign = c.f.members[0].to_string();
    for (body, status) in [
        (c.exception(&own, "read_direct", "deny"), 403),
        (c.exception(&jo, "invite", "allow"), 422),
        (c.exception(&sam, "manage_memberships", "deny"), 422),
        (c.exception(&jo, "moderate_server", "allow"), 422),
        (c.exception(&jo, "read_direct", "maybe"), 403),
        (c.exception(&foreign, "read_direct", "deny"), 404),
        (c.change(&foreign, "editor"), 404),
        (c.change(&jo, "editor"), 409),
        (c.change(&jo, "staff"), 403),
        (c.change(&own, "remove"), 409),
        (c.change(&own, "editor"), 409),
        (c.leave(), 409),
    ] {
        c.f.refused(&c.alex, body, status).await;
    }
    // Repeating a change after a lost answer changes nothing.
    let answer =
        c.f.agreed(&c.alex, c.exception(&sam, "read_direct", "deny"))
            .await;
    assert_eq!(answer["changes"], json!([]));
    assert_eq!(c.state().await, before);

    c.f.agreed(&c.alex, c.exception(&sam, "read_direct", "allow"))
        .await;
    c.f.agreed(&c.alex, c.exception(&sam, "read_direct", "inherit"))
        .await;
    c.f.agreed(&c.alex, c.change(&jo, "manager")).await;
    c.f.agreed(&c.sam, c.leave()).await;
    // Who did it, to whom, and what it was before and after.
    let history = c
        .f
        .text(
            "SELECT string_agg(concat_ws(' ',split_part(a.email,'@',1),split_part(u.email,'@',1),
                coalesce(old_role,'-'),old_overrides,coalesce(new_role,'-'),new_overrides),E'\\n' ORDER BY h.id)
             FROM fedis.membership_history h JOIN fedis.users a ON a.id=h.actor_user_id
             JOIN fedis.users u ON u.id=h.user_id",
        )
        .await;
    assert_eq!(
        history.lines().collect::<Vec<_>>(),
        [
            r#"alex jo - {} editor {}"#,
            r#"alex sam - {} manager {}"#,
            r#"alex jo editor {} editor {"edit_profile": true}"#,
            r#"alex sam manager {} manager {"read_direct": false}"#,
            r#"alex sam manager {"read_direct": false} manager {"read_direct": true}"#,
            r#"alex sam manager {"read_direct": true} manager {}"#,
            r#"alex jo editor {"edit_profile": true} manager {}"#,
            r#"sam sam manager {} - {}"#,
        ]
    );
    assert!(
        c.f.check("SELECT count(DISTINCT account_id)=1 FROM fedis.membership_history")
            .await
    );
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn roster_stays_with_the_owners() {
    let mut c = crew().await;
    let own = c.own().await;
    let jo = c.join(&c.jo, "jo", "editor").await;
    let sam = c.join(&c.sam, "sam", "manager").await;
    let offer = c.f.agreed(&c.alex, c.invite("bea", "editor")).await["id"].clone();
    let withdraw = c.ask("withdraw", json!({"invitation":offer}));
    let requests = [
        c.list(),
        c.invite("bea", "manager"),
        withdraw.clone(),
        c.change(&jo, "manager"),
        c.change(&own, "remove"),
        c.exception(&jo, "read_direct", "allow"),
    ];

    // An editor, a manager and a stranger learn the same as about no profile at all.
    let before = c.state().await;
    for body in &requests {
        for seat in [&c.jo, &c.sam, &c.bea] {
            c.f.refused(seat, body.clone(), 403).await;
        }
        let mut nowhere = body.clone();
        nowhere["profile"] = json!("1");
        c.f.refused(&c.alex, nowhere, 403).await;
        let visitor = Seat {
            cookies: "Cookie: a=b".into(),
            csrf: c.alex.csrf.clone(),
        };
        c.f.refused(&visitor, body.clone(), 403).await;
        let forged = Seat {
            cookies: c.alex.cookies.clone(),
            csrf: c.jo.csrf.clone(),
        };
        c.f.refused(&forged, body.clone(), 403).await;
    }
    c.f.refused(&c.bea, c.leave(), 403).await;

    // A login that is too old or disabled, and a suspended profile
    const STALE: &str = "UPDATE fedis.browser_sessions
        SET authenticated_at=clock_timestamp()-interval '5 minutes' WHERE user_id IS NOT NULL";
    const FRESH: &str = "UPDATE fedis.browser_sessions SET authenticated_at=clock_timestamp()
        WHERE user_id IS NOT NULL";
    c.f.run(STALE).await;
    for body in requests.iter().cloned().chain([c.leave()]) {
        c.f.refused(&c.alex, body, 403).await;
        // The same rule in the database
        let session = c.alex.cookies.rsplit_once('=').unwrap().1;
        let mut runtime = c.f.runtime().await;
        let roster: Option<String> = sqlx::query_scalar("SELECT fedis.team_roster($1,$2::bigint)")
            .bind(digest(session))
            .bind(&c.project)
            .fetch_one(&mut runtime)
            .await
            .unwrap();
        assert!(roster.is_none());
        let change = "SELECT item FROM fedis.team_change($1,$2::bigint,'exception',$3::bigint,'read_direct',NULL,true)";
        let change = sqlx::query(change)
            .bind(digest(session))
            .bind(&c.project)
            .bind(&jo);
        assert!(change.execute(&mut runtime).await.is_err());
    }
    c.f.refused(&c.jo, c.leave(), 403).await;
    c.f.run(FRESH).await;
    assert_eq!(c.state().await, before);
    c.f.run("UPDATE fedis.accounts SET suspended=true WHERE username='project'")
        .await;
    for body in [c.list(), c.leave(), c.change(&jo, "manager")] {
        c.f.refused(&c.alex, body, 403).await;
    }
    c.f.run("UPDATE fedis.accounts SET suspended=false WHERE username='project'")
        .await;
    // A suspension also ends the offer to Bea.
    c.f.refused(&c.alex, withdraw, 404).await;
    let offer = c.f.agreed(&c.alex, c.invite("bea", "editor")).await["id"].clone();
    let withdraw = c.ask("withdraw", json!({"invitation":offer}));
    c.f.run("UPDATE fedis.accounts SET suspended=true WHERE username='jo'")
        .await;

    // Another team of Alex has an offer of its own.
    let mine =
        c.f.text("SELECT id::text FROM fedis.accounts WHERE username='alex'")
            .await;
    let other = json!({"action":"invite", "profile":mine, "handle":"bea", "role":"editor"});
    c.f.agreed(&c.alex, other).await;

    // Owners see a name and nothing else about a login. The name stays.
    c.f.run("UPDATE fedis.users SET state='disabled' WHERE email='sam@one.test'")
        .await;
    let answer = c.f.agreed(&c.alex, c.list()).await;
    let entry = |id: &str| {
        let members = answer["members"].as_array().unwrap();
        members
            .iter()
            .find(|m| m["membership"] == id)
            .unwrap()
            .clone()
    };
    let shown = |list: &str, key: &str| -> Vec<Value> {
        let entries = answer[list].as_array().unwrap().iter();
        entries.map(|e| e[key].clone()).collect()
    };
    assert_eq!(
        shown("members", "membership"),
        [json!(own), json!(jo), json!(sam)]
    );
    assert_eq!(json!(shown("invitations", "id")), json!([offer]));
    assert_eq!(entry(&jo)["invited_as"]["username"], "jo");
    assert_eq!(
        (&entry(&jo)["active"], &entry(&sam)["active"]),
        (&json!(true), &json!(false))
    );
    let mut fields: Vec<_> = entry(&jo).as_object().unwrap().keys().cloned().collect();
    fields.sort();
    assert_eq!(
        fields,
        [
            "active",
            "current",
            "exceptions",
            "invited_as",
            "membership",
            "permissions",
            "role"
        ]
    );
    let text = answer.to_string();
    assert!(
        !text.contains("one.test") && !text.contains("team"),
        "{text}"
    );
    c.f.refused(&c.sam, c.list(), 403).await;
    c.f.refused(&c.sam, c.leave(), 403).await;
    c.f.run("UPDATE fedis.accounts SET suspended=false WHERE username='jo'")
        .await;

    // Withdraw. Only the own team, only once.
    let other = json!({"action":"withdraw", "profile":mine, "invitation":offer});
    c.f.refused(&c.alex, other, 404).await;
    let accept = json!({"action":"accept", "invitation":offer});
    c.f.refused(&c.jo, accept.clone(), 404).await;
    c.f.refused(&c.alex, c.invite("bea", "manager"), 409).await;
    assert_eq!(
        c.f.agreed(&c.alex, withdraw.clone()).await["changes"],
        json!([])
    );
    c.f.refused(&c.alex, withdraw, 404).await;
    c.f.refused(&c.bea, accept, 404).await;
    let inbox = c.f.agreed(&c.bea, json!({"action":"inbox"})).await;
    assert_eq!(inbox.as_array().unwrap().len(), 1);
    assert_eq!(inbox[0]["username"], "alex");

    // An expired offer is gone for both sides, and a new one takes its place.
    let expired = c.f.agreed(&c.alex, c.invite("bea", "editor")).await["id"].clone();
    c.f.run("UPDATE fedis.team_invitations SET expires_at=clock_timestamp()")
        .await;
    c.f.refused(
        &c.bea,
        json!({"action":"accept", "invitation":expired}),
        404,
    )
    .await;
    let gone = c.ask("withdraw", json!({"invitation":expired}));
    c.f.refused(&c.alex, gone, 404).await;
    assert_eq!(
        c.f.agreed(&c.alex, c.list()).await["invitations"],
        json!([])
    );
    let fresh = c.f.agreed(&c.alex, c.invite("bea", "manager")).await["id"].clone();
    assert_ne!(fresh, expired);

    // One answer for whoever cannot be invited, whatever the reason. Bea now owns a second
    // profile alone. Nobody learns that it is hers as well.
    c.f.run(
        "INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT a.id,u.id,'owner' FROM fedis.accounts a, fedis.users u
            WHERE a.username='team' AND u.email='bea@one.test';
         DELETE FROM fedis.account_memberships m USING fedis.accounts a, fedis.users u
            WHERE a.id=m.account_id AND u.id=m.user_id AND a.username='team' AND u.email='founder@one.test'",
    )
    .await;
    for offered in [true, false] {
        for handle in [
            "nobody",
            "pat",
            "quiet",
            "project",
            "team",
            "bea@two.test",
            "",
            "b ea",
        ] {
            c.f.refused(&c.alex, c.invite(handle, "editor"), 404).await;
        }
        for handle in ["bea", "@bea@one.test", "jo", "alex"] {
            c.f.refused(&c.alex, c.invite(handle, "editor"), 409).await;
        }
        if offered {
            c.f.agreed(&c.bea, json!({"action":"accept", "invitation":fresh}))
                .await;
        }
    }
    c.f.refused(&c.alex, c.invite("spare", "owner"), 403).await;

    // An owner who may not invite any more, whose offers end with that right
    let bea = c.f.agreed(&c.alex, c.list()).await["members"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["invited_as"]["username"] == "bea")
        .unwrap()["membership"]
        .as_str()
        .unwrap()
        .to_owned();
    c.f.agreed(&c.alex, c.change(&bea, "owner")).await;
    c.f.agreed(&c.alex, c.change(&sam, "remove")).await;
    c.f.run("UPDATE fedis.users SET state='active' WHERE email='sam@one.test'")
        .await;
    c.f.agreed(&c.bea, c.invite("sam", "editor")).await;
    c.f.agreed(&c.alex, c.exception(&bea, "invite", "deny"))
        .await;
    let roster = c.f.agreed(&c.bea, c.list()).await;
    assert_eq!(roster["invitations"], json!([]));
    assert!(!may(&roster["members"][0], "invite"));
    c.f.refused(&c.bea, c.invite("sam", "editor"), 403).await;
    let offer = c.f.agreed(&c.alex, c.invite("sam", "editor")).await["id"].clone();
    c.f.refused(&c.bea, c.ask("withdraw", json!({"invitation":offer})), 403)
        .await;
    c.f.run("UPDATE fedis.users SET state='disabled' WHERE email='alex@one.test'")
        .await;
    c.f.refused(&c.alex, c.list(), 403).await;
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn an_owner_always_remains() {
    let mut c = crew().await;
    let own = c.own().await;
    let bea = c.join(&c.bea, "bea", "manager").await;
    let promote = c.change(&bea, "owner");
    c.f.agreed(&c.alex, promote.clone()).await;
    const OWNERS: &str = "SELECT count(*)=1 FROM fedis.account_memberships m JOIN fedis.accounts a
        ON a.id=m.account_id WHERE a.username='project' AND m.role='owner'";

    // Both leave at once, and both take the other one's rights.
    let mut trial = c.leave();
    trial["preview"] = json!(true);
    for body in [trial.clone(), trial] {
        c.f.agreed(&c.alex, body).await;
    }
    let (alex, second) = (c.seat("alex").await, c.seat("bea").await);
    let leave = c.leave();
    assert_eq!(
        c.queue((&alex, leave.clone()), (&second, leave.clone()))
            .await,
        (200, 409)
    );
    assert!(c.f.check(OWNERS).await);
    // Alex comes back with a new membership.
    let offer = c.f.agreed(&c.bea, c.invite("alex", "manager")).await["id"].clone();
    let accept = json!({"action":"accept", "invitation":offer});
    let again = c.f.agreed(&c.alex, accept).await["membership"].clone();
    let again = again.as_str().unwrap().to_owned();
    assert_ne!(again, own);
    c.f.agreed(&c.bea, c.change(&again, "owner")).await;
    for permission in ["manage_memberships", "transfer_ownership"] {
        let (first, late) = (
            c.exception(&bea, permission, "deny"),
            c.exception(&again, permission, "deny"),
        );
        assert_eq!(c.queue((&alex, first), (&second, late)).await, (200, 403));
        // Nobody is left who could lift this, so Alex stays until it is lifted.
        for body in [
            c.leave(),
            c.change(&again, "remove"),
            c.change(&again, "editor"),
        ] {
            c.f.refused(&c.alex, body, 409).await;
        }
        c.f.refused(&c.bea, c.change(&again, "editor"), 403).await;
        c.f.agreed(&c.alex, c.exception(&bea, permission, "inherit"))
            .await;
    }
    // An exception for something else leaves an owner an owner. Leaving needs no permission.
    c.f.agreed(&c.alex, c.exception(&bea, "read_direct", "deny"))
        .await;
    c.f.agreed(&c.bea, c.exception(&again, "manage_memberships", "deny"))
        .await;
    c.f.refused(&c.alex, c.change(&bea, "editor"), 403).await;
    c.f.agreed(&c.alex, c.leave()).await;
    c.f.refused(&c.bea, c.leave(), 409).await;

    // A disabled owner is none who remains.
    let jo = c.f.agreed(&c.bea, c.invite("jo", "manager")).await["id"].clone();
    let jo =
        c.f.agreed(&c.jo, json!({"action":"accept", "invitation":jo}))
            .await["membership"]
            .clone();
    let jo = jo.as_str().unwrap().to_owned();
    c.f.refused(&c.bea, c.change(&jo, "transfer"), 403).await;
    c.f.agreed(&c.bea, c.change(&jo, "owner")).await;
    c.f.run("UPDATE fedis.users SET state='disabled' WHERE email='jo@one.test'")
        .await;
    c.f.refused(&c.bea, c.leave(), 409).await;
    c.f.run("UPDATE fedis.users SET state='active' WHERE email='jo@one.test'")
        .await;
    c.f.agreed(&c.bea, c.leave()).await;
    assert!(c.f.check(OWNERS).await);
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn departures_and_requests_in_both_orders() {
    let mut c = crew().await;
    let alex = c.seat("alex").await;
    let person = c.seat("jo").await;

    // Jo leaves while Alex hands the profile over.
    let jo = c.join(&c.jo, "jo", "editor").await;
    let (leave, transfer) = (c.leave(), c.change(&jo, "transfer"));
    assert_eq!(
        c.queue((&person, leave.clone()), (&alex, transfer)).await,
        (200, 404)
    );
    assert_eq!(
        c.f.agreed(&c.alex, c.list()).await["members"][0]["role"],
        "owner"
    );
    let jo = c.join(&c.jo, "jo", "editor").await;
    let transfer = c.change(&jo, "transfer");
    assert_eq!(
        c.queue((&alex, transfer), (&person, leave)).await,
        (200, 409)
    );
    c.f.refused(&c.alex, c.list(), 403).await;
    let own = c.own().await;
    c.f.agreed(&c.jo, c.change(&own, "transfer")).await;

    // Jo publishes while Alex takes that right away. The post counts or it does not.
    let user = c.f.user("jo").await;
    let (_, web) = c.f.seat(AGENT, user).await;
    c.f.agreed(&c.alex, c.change(&jo, "editor")).await;
    let member: i64 = jo.parse().unwrap();
    for (publish_first, status, posts) in [(true, 200, 1), (false, 403, 1)] {
        let bearer = c.f.open(&web, member).await;
        let deny = c.exception(&jo, "publish_public", "deny");
        let post = Work::Post(&bearer);
        let change = Work::Team(&alex, deny);
        let (first, second) = if publish_first {
            (post, change)
        } else {
            (change, post)
        };
        let (first, second) = c.line_up(first, second).await;
        let (published, changed) = if publish_first {
            (first, second)
        } else {
            (second, first)
        };
        assert_eq!((published, changed), (status, 200), "{publish_first}");
        assert_eq!(c.f.identity(&bearer).await.status, 401);
        let count =
            "SELECT count(*)::text FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
            WHERE a.username='project'";
        assert_eq!(c.f.text(count).await, posts.to_string());
        // A new bearer meets the rule itself.
        let bearer = c.f.open(&web, member).await;
        assert_eq!(
            c.f.api("POST", "/api/v1/statuses", &bearer, POST)
                .await
                .status,
            403
        );
        c.f.agreed(&c.alex, c.exception(&jo, "publish_public", "inherit"))
            .await;
    }
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn exceptions_end_only_their_own_grants() {
    ends_grants(true).await
}

#[tokio::test]
#[ignore = "requires local Docker with postgres:19"]
async fn roles_and_leaving_end_only_their_own_grants() {
    ends_grants(false).await
}

async fn ends_grants(exceptions: bool) {
    let mut c = crew().await;
    let jo = c.join(&c.jo, "jo", "editor").await;
    let sam = c.join(&c.sam, "sam", "manager").await;
    let own =
        c.f.text(
            "SELECT m.id::text FROM fedis.account_memberships m JOIN fedis.accounts a
        ON a.id=m.account_id WHERE a.username='jo'",
        )
        .await;
    let mut webs = vec![];
    for name in ["jo", "sam"] {
        let user = c.f.user(name).await;
        webs.push(c.f.seat(AGENT, user).await.1);
    }
    let mut runtime = c.f.runtime().await;
    // Each round grants again whatever the one before has ended.
    let steps = if exceptions {
        ["allow", "deny", "inherit"]
            .map(|setting| (c.exception(&jo, "edit_profile", setting), true))
            .to_vec()
    } else {
        vec![(c.change(&jo, "manager"), true), (c.leave(), false)]
    };
    for (step, left) in steps {
        c.f.run("DELETE FROM fedis.issued_tokens; DELETE FROM fedis.authorization_codes")
            .await;
        // Jo on @project with an app and the web client, Jo's own profile, and Sam
        let mut bearers = vec![];
        for (n, member) in [&jo, &own, &sam].into_iter().enumerate() {
            let bearer = hex::encode(digest(&format!("bearer{n}")));
            sqlx::query(
                "INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,grant_generation,callback,scopes)
                 SELECT $1,sha256($1),$2::bigint,id,0,'https://a.test/','{read,write,push}' FROM fedis.oauth_applications WHERE name='Other'",
            )
            .bind(digest(&bearer))
            .bind(member)
            .execute(&mut c.f.admin)
            .await
            .unwrap();
            sqlx::query(
                "INSERT INTO fedis.authorization_codes
                 SELECT $1,$2::bigint,id,0,'https://a.test/','{read}',NULL,now()+interval '1 minute'
                 FROM fedis.oauth_applications WHERE name='Other'",
            )
            .bind(digest(&format!("code{n}")))
            .bind(member)
            .execute(&mut c.f.admin)
            .await
            .unwrap();
            bearers.push(bearer);
        }
        bearers.insert(1, c.f.open(&webs[0], jo.parse().unwrap()).await);
        bearers.push(c.f.open(&webs[1], sam.parse().unwrap()).await);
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
            streams.push(c.f.stream(bearer).await);
        }

        let seat = if left { &c.alex } else { &c.jo };
        let mut trial = step.clone();
        trial["preview"] = json!(true);
        c.f.agreed(seat, trial).await;
        assert_eq!(c.f.identity(&bearers[0]).await.status, 200);
        assert_eq!(
            c.f.agreed(seat, step.clone()).await["changes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let mut gone: Vec<_> = streams.drain(..2).collect();
        futures_util::future::join_all(gone.iter_mut().map(closed)).await;
        open(&mut streams).await;
        for (n, bearer) in bearers.iter().enumerate() {
            let status = c.f.identity(bearer).await.status;
            assert_eq!(status, if n < 2 { 401 } else { 200 }, "{step} {n}");
        }
        // The app has to ask again. The browser keeps its alerts with the profile.
        let devices = if left {
            "SELECT count(*)=4 AND count(grant_id)=2 FROM fedis.push_subscriptions"
        } else {
            "SELECT count(*)=3 AND count(grant_id)=1 FROM fedis.push_subscriptions"
        };
        assert!(c.f.check(devices).await, "{step}");
        assert!(c.f.check("SELECT count(*)=2 AND NOT bool_or(digest=sha256('code0')) FROM fedis.authorization_codes").await);
        // The browser stays signed in and gets the new rights, unless the profile is gone.
        let body = json!({"action":"open", "membership":jo});
        assert_eq!(
            c.f.browser(&webs[0], body).await.status,
            if left { 200 } else { 404 }
        );
    }
}

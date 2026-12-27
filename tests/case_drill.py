"""Disposable data and independent protocol clients for the moderation story."""

import base64
import hashlib
import http.client
import json
import re
import secrets
import subprocess
import time
from collections import Counter
from contextlib import closing
from email.utils import formatdate
from typing import ClassVar
from urllib.parse import urlsplit

HOST = "one.test"
PEER = "case-peer.test"
PEER_NAME = "case_peer_reporter"
PEER_ACTOR = f"https://{PEER}/users/{PEER_NAME}"
PEER_POST = "75001"
OWNER = "sam"
REPORTERS = ("reporter_anna", "reporter_ben")
FOLLOWER = "case_follower"
STAFF = ("alex", "jo")
POST_WORDS = ("Remove this synthetic post", "Keep this synthetic post")
PEER_WORDS = "A synthetic post from the peer"
RULE = "Keep the discussion civil"
NEW_RULE = "Address the topic and keep the discussion civil"
REASONS = ("First local report", "Second local report", "Report from the peer")
APPEAL = "Please reconsider the profile limit."
ADMIN = "/api/v1/admin"


class LocalHTTP:
    """Send every request directly to this fixture's ephemeral loopback socket."""

    def __init__(self, port):
        self.port = port

    def send(self, method, path, data=None, *, status=200, headers=None):
        assert path.startswith("/") and not path.startswith("//")
        deadline = time.monotonic() + 15
        while True:
            with closing(
                http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
            ) as connection:
                connection.request(method, path, data, {"Host": HOST} | (headers or {}))
                response = connection.getresponse()
                body = response.read()
                if response.status != 206 or path != "/api/v1/timelines/home":
                    break
            assert time.monotonic() < deadline, (
                "Fedis did not finish preparing the home feed"
            )
            time.sleep(0.15)
        assert response.status == status, (
            f"{method} {path.partition('?')[0]} returned {response.status}, expected {status}"
        )
        content_type = response.getheader("Content-Type", "")
        return json.loads(body) if body and "json" in content_type else body

    def api(self, method, path, body=None, *, status=200, bearer=None):
        headers = {"Authorization": f"Bearer {bearer}"} if bearer else {}
        if body is not None:
            headers["Content-Type"] = "application/json"
        data = json.dumps(body).encode() if body is not None else None
        return self.send(method, path, data, status=status, headers=headers)


class MastodonAdmin:
    """REST client for the v5.0.4 admin routes used in this story."""

    routes: ClassVar = {
        "GET": r"/reports(?:/\d+)?|/accounts/\d+|/domain_blocks(?:/\d+)?",
        "POST": r"/reports/\d+/(?:assign_to_self|resolve)|/accounts/\d+/action|/domain_blocks",
    }

    def __init__(self, drill, staff, bearer):
        self.drill = drill
        self.staff = staff
        self.bearer = bearer

    def request(self, method, path, body=None):
        assert re.fullmatch(self.routes[method], urlsplit(path).path), (method, path)
        answer = self.drill.http.api(method, ADMIN + path, body, bearer=self.bearer)
        self.drill.record(self.staff, method, ADMIN + path, body)
        self.drill.anonymous(answer)
        return answer


class Peer:
    """A cached remote actor, using its own key for real ActivityPub requests."""

    def __init__(self, world, http):
        self.http = http
        self.key = world.work / "case-peer.pem"
        self.openssl("genpkey", "-algorithm", "RSA", "-out", str(self.key))
        public = self.openssl("pkey", "-in", str(self.key), "-pubout").decode()
        self.actor_id = world.sql(f"""
            SELECT fedis.cache_actor('{PEER_ACTOR}','{PEER_NAME}','{PEER}',
                '{PEER_ACTOR}#key',$key${public}$key$,'https://{PEER}/inbox',NULL)
        """)
        assert self.actor_id.isdecimal()
        world.sql(f"""
            INSERT INTO fedis.remote_profiles(subject,handle,details,refreshed,next_lookup,next_outbox)
                VALUES ({self.actor_id},'{PEER_NAME}@{PEER}','{{}}',now(),'infinity','infinity');
            INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                audience,content_html)
                VALUES ({PEER_POST},{self.actor_id},'{PEER_ACTOR}/statuses/1',
                    '{PEER_ACTOR}/statuses/1',now(),now(),'public','<p>{PEER_WORDS}</p>');
        """)

    @staticmethod
    def openssl(*command, data=None):
        return subprocess.run(
            ["openssl", *command], input=data, capture_output=True, check=True
        ).stdout

    def request(self, method, path, doc=None, *, status=200):
        headers = {
            "Accept": "application/activity+json",
            "Date": formatdate(usegmt=True),
        }
        lines = [
            ("(request-target)", f"{method.lower()} {path}"),
            ("host", HOST),
            ("date", headers["Date"]),
        ]
        body = json.dumps(doc).encode() if doc is not None else None
        if body is not None:
            digest = base64.b64encode(hashlib.sha256(body).digest()).decode()
            headers |= {
                "Content-Type": "application/activity+json",
                "Digest": f"SHA-256={digest}",
            }
            lines.append(("digest", headers["Digest"]))
        names = " ".join(name for name, _ in lines)
        message = "\n".join(f"{name}: {value}" for name, value in lines).encode()
        signature = base64.b64encode(
            self.openssl("dgst", "-sha256", "-sign", str(self.key), data=message)
        ).decode()
        headers["Signature"] = (
            f'keyId="{PEER_ACTOR}#key",algorithm="rsa-sha256",'
            f'headers="{names}",signature="{signature}"'
        )
        return self.http.send(method, path, body, status=status, headers=headers)

    def report(self, target, status=202, *, extra=False):
        self.request(
            "POST",
            "/inbox",
            {
                "@context": "https://www.w3.org/ns/activitystreams",
                "id": f"https://{PEER}/flags/{2 if extra else 1}",
                "type": "Flag",
                "actor": PEER_ACTOR,
                "object": [target],
                "content": REASONS[2],
            },
            status=status,
        )


class Drill:
    """Compare every role with the expected effects of each completed step."""

    def __init__(self, world, hide, wait):
        self.world = world
        self.sql = world.sql
        self.wait = wait
        self.http = LocalHTTP(world.api_port)
        self.audit = Counter()
        self.stream_alerts = Counter()
        self.state = {
            "removed": False,
            "limited": False,
            "appeal": None,
            "blocked": False,
            "edited": False,
        }
        for name in (*REPORTERS, FOLLOWER):
            world.invite(name, name, staff=False)
        self.sql("""
            UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL
                WHERE email LIKE '%@one.test';
        """)
        appointments = self.sql("""
            SELECT u.email FROM fedis.staff_profiles p JOIN fedis.users u ON p.user_id=u.id
            ORDER BY u.email
        """).splitlines()
        assert appointments == [world.people[name].email for name in STAFF], (
            appointments
        )
        actors = json.loads(
            self.sql("""
            SELECT jsonb_object_agg(u.email,jsonb_build_array(m.account_id::text,u.id::text))
            FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
        """)
        )
        self.accounts = {
            name: actors[person.email][0] for name, person in world.people.items()
        }
        self.users = {
            name: actors[person.email][1] for name, person in world.people.items()
        }
        self.peer = Peer(world, self.http)
        self.owner = self.accounts[OWNER]
        self.actor = f"https://{HOST}/users/{OWNER}"
        self.reporters = (
            *REPORTERS,
            PEER_NAME,
            *(self.accounts[name] for name in REPORTERS),
            self.peer.actor_id,
        )
        self.rule_id = self.sql(f"""
            INSERT INTO fedis.report_rules(description) VALUES ('{RULE}') RETURNING id
        """)
        self.sql(f"""
            INSERT INTO fedis.local_follows(follower, followed, active)
            VALUES ({self.accounts[FOLLOWER]},{self.owner},true),
                   ({self.accounts[FOLLOWER]},{self.peer.actor_id},true);
        """)
        self.bearers = {
            name: self.token(name, "read write", hide)
            for name in (OWNER, *REPORTERS, FOLLOWER)
        }
        self.posts = [
            self.member(
                OWNER, "POST", "/statuses", {"status": words, "visibility": "public"}
            )
            for words in POST_WORDS
        ]

    def token(self, person, scopes, hide):
        app = self.http.api(
            "POST",
            "/api/v1/apps",
            {
                "client_name": "Case drill",
                "redirect_uris": "urn:ietf:wg:oauth:2.0:oob",
                "scopes": scopes,
            },
        )
        client = hide(app["client_id"])
        hide(app["client_secret"])
        token = hide(secrets.token_hex(32))
        digest = hashlib.sha256(token.encode()).hexdigest()
        self.sql(f"""
            INSERT INTO fedis.issued_tokens(token_digest,code_digest,membership_id,
                application_id,grant_generation,callback,scopes)
                SELECT decode('{digest}','hex'),sha256('{digest}'),m.id,a.id,
                    a.grant_generation,a.callbacks[1],a.scopes
                FROM fedis.oauth_applications a CROSS JOIN fedis.account_memberships m
                WHERE a.client_id='{client}' AND m.user_id={self.users[person]};
        """)
        return token

    def member(self, role, method, path, body=None, *, status=200):
        return self.http.api(
            method,
            "/api/v1" + path,
            body,
            status=status,
            bearer=None if role == "visitor" else self.bearers[role],
        )

    def saved_reports(self, count):
        self.wait(
            lambda: (
                self.sql(
                    f"SELECT count(*) FROM fedis.reports WHERE target={self.owner}"
                )
                == str(count)
            )
        )
        cases = json.loads(
            self.sql(f"""
            SELECT jsonb_agg(jsonb_build_array(id::text,comment) ORDER BY id)
            FROM fedis.reports WHERE target={self.owner}
        """)
        )
        assert [comment for _, comment in cases] == list(REASONS[:count]), cases
        return [case for case, _ in cases]

    def anonymous(self, content):
        text = content if isinstance(content, str) else json.dumps(content)
        for marker in self.reporters:
            pattern = re.escape(marker)
            if marker.isdecimal():
                pattern = rf"(?<!\d){pattern}(?!\d)"
            assert not re.search(pattern, text), "A staff view named a reporter"

    def record(self, staff, method, path, body):
        """Associate each successful staff request with its committed audit event."""
        path = urlsplit(path).path
        if not path.startswith(ADMIN + "/"):
            return
        collection, *parts = path.removeprefix(ADMIN + "/").split("/")
        case, action = None, None
        match collection:
            case "reports":
                case = parts[0] if parts else None
                action = (
                    parts[1]
                    if len(parts) > 1
                    else "read_report"
                    if case
                    else "list_reports"
                )
            case "accounts":
                action = (
                    "account_action"
                    if method == "POST"
                    else ("read_account" if parts else "list_accounts")
                )
            case "statuses":
                action = "post_action"
            case "appeals":
                action = body["action"] if parts else "list_appeals"
            case "domain_blocks":
                action = (
                    "manage_domain"
                    if method == "POST"
                    else (
                        "preview_domain"
                        if parts == ["preview"]
                        else "read_domain"
                        if parts
                        else "list_domains"
                    )
                )
            case "rules":
                action = "manage_rule" if method == "PATCH" else None
            case "email_domain_blocks":
                action = "list_email_domain_blocks"
            case "action_logs":
                action = "list_audit"
        if action is not None:
            self.audit[(self.users[staff], action, case)] += 1

    def record_staff_badge(self, staff, count):
        # The staff accounts receive only the one report alert in this drill.
        assert count in (0, 1)
        if count:
            self.audit[(self.users[staff], "staff_alerts", "group_count")] += 1

    def record_staff_stream(self, staff):
        self.stream_alerts[staff] += 1
        self.audit[(self.users[staff], "staff_alerts", "show")] += 1

    def checked_audit(self):
        actual = Counter(
            map(
                tuple,
                json.loads(
                    self.sql("""
            SELECT coalesce(jsonb_agg(jsonb_build_array(
                actor_user_id::text, action, CASE
                    WHEN action IN ('read_report','assign_to_self','resolve') THEN case_id::text
                    WHEN action='staff_alerts' THEN new_state->>'operation' END
                )),'[]')
            FROM fedis.audit_events WHERE action NOT IN ('set_staff')
        """)
                ),
            )
        )
        assert actual == self.audit, (actual - self.audit, self.audit - actual)

    def compare(self, step, **changes):
        """Assert the full visibility matrix against expected policy after a step."""
        self.state.update(changes)
        removed, limited = self.state["removed"], self.state["limited"]
        blocked, appeal = self.state["blocked"], self.state["appeal"]
        removed_post, kept_post = self.posts
        notice_count = int(removed) + int(limited or appeal == "approved")
        self.wait(
            lambda: (
                self.sql(f"""
            SELECT count(*) FROM fedis.notifications
            WHERE kind='moderation_warning' AND recipient_id={self.owner}
        """)
                == str(notice_count)
            )
        )
        for viewer in (*REPORTERS, OWNER, FOLLOWER, "visitor"):
            direct = self.member(
                viewer,
                "GET",
                f"/statuses/{removed_post['id']}",
                status=404 if removed else 200,
            )
            if not removed:
                assert POST_WORDS[0] in direct["content"], (step, viewer)
            kept = self.member(viewer, "GET", f"/statuses/{kept_post['id']}")
            assert POST_WORDS[1] in kept["content"], (step, viewer)
            self.member(
                viewer, "GET", f"/statuses/{PEER_POST}", status=404 if blocked else 200
            )
            profile = self.member(viewer, "GET", f"/accounts/{self.owner}")
            assert bool(profile.get("limited")) == limited, (step, viewer)
            public = Counter(
                one["id"] for one in self.member(viewer, "GET", "/timelines/public")
            )
            owner_visible = not limited or viewer in (OWNER, FOLLOWER)
            assert (
                public[removed_post["id"]],
                public[kept_post["id"]],
                public[PEER_POST],
            ) == (
                int(not removed and owner_visible),
                int(owner_visible),
                int(not blocked),
            ), (step, viewer, public)
            if viewer == FOLLOWER:
                home = self.member(viewer, "GET", "/timelines/home")
                assert sum(one["id"] == kept_post["id"] for one in home) == 1, step
            if viewer == "visitor":
                continue
            notices = self.member(
                viewer, "GET", "/notifications?types[]=moderation_warning"
            )
            wanted = []
            if viewer == OWNER:
                if removed:
                    wanted.append(("delete_statuses", None))
                if limited or appeal == "approved":
                    wanted.append(("silence", appeal))
            assert sorted(
                (
                    one["moderation_warning"]["action"],
                    (one["moderation_warning"]["appeal"] or {}).get("state"),
                )
                for one in notices
            ) == sorted(wanted), (step, viewer)
            self.anonymous(notices)

        for post, exists in zip(self.posts, (not removed, True), strict=True):
            status = 401 if blocked else 200 if exists else 404
            note = self.peer.request("GET", urlsplit(post["uri"]).path, status=status)
            if status == 200:
                assert note["id"] == post["uri"], step
        (rule,) = self.member("visitor", "GET", "/instance/rules")
        assert rule["id"] == self.rule_id and rule["text"] == (
            NEW_RULE if self.state["edited"] else RULE
        ), step

    def checked_decisions(self, *, post, limit, approved):
        """Every decision, appeal inbox entry, notification and write has one row."""
        counts = json.loads(
            self.sql(f"""
            SELECT jsonb_build_array(
                (SELECT count(*) FROM fedis.post_decisions),
                (SELECT count(*) FROM fedis.account_decisions),
                (SELECT count(*) FROM fedis.appeals),
                (SELECT count(*) FROM fedis.appeals WHERE approved),
                (SELECT count(*) FROM fedis.decision_inbox),
                (SELECT count(*) FROM fedis.notifications WHERE kind='moderation_warning'
                    AND recipient_id={self.owner}),
                (SELECT count(*) FROM fedis.domain_rules WHERE domain='{PEER}'),
                (SELECT count(*) FROM fedis.reports WHERE target={self.owner} AND resolved_at IS NOT NULL)
            )
        """)
        )
        assert counts == [
            post,
            limit,
            post + limit,
            approved,
            post + limit,
            post + limit,
            1,
            3,
        ], counts
        alerts = json.loads(
            self.sql("""
            SELECT jsonb_agg(jsonb_build_array(recipient_id::text,source_event_id::text))
            FROM fedis.notifications WHERE kind='admin.report'
        """)
        )
        first = self.sql(f"SELECT min(id) FROM fedis.reports WHERE target={self.owner}")
        assert Counter(map(tuple, alerts or [])) == Counter(
            (self.accounts[who], first) for who in STAFF
        ), alerts

    def checked_writes(self, expected):
        events = json.loads(
            self.sql("""
            SELECT jsonb_agg(jsonb_build_array(actor_user_id::text,action,case_id::text) ORDER BY id)
            FROM fedis.audit_events WHERE action IN ('assign_to_self','resolve','post_action',
                'account_action','approve','manage_domain','manage_rule')
        """)
        )
        assert events == [
            [self.users[who], action, case] for who, action, case in expected
        ], events

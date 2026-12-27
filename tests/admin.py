"""Linux release-image drill. Run with uv run --with playwright tests/admin.py IMAGE [--crash]."""

import base64
import contextlib
import email
import email.policy
import hashlib
import http.client
import http.server
import json
import os
import queue
import re
import secrets
import select
import signal
import socket
import socketserver
import ssl
import subprocess
import sys
import tempfile
import threading
import time
from contextlib import ExitStack
from pathlib import Path
from urllib.parse import parse_qs, urlencode, urlsplit

from playwright.sync_api import expect, sync_playwright

HOST = "127.0.0.1"
STOPS = (signal.SIGINT, signal.SIGTERM, signal.SIGHUP)
# Every container of this run carries the label, so sweep() finds them all.
LABEL = "fedis.drill=" + secrets.token_hex(8)
mailboxes = {"alex@one.test"}
received = queue.Queue()
redirects = queue.Queue()
stages = queue.Queue()
password = secrets.token_hex(16)


class Receiver(socketserver.StreamRequestHandler):
    def handle(self):
        def reply(line):
            self.wfile.write(line.encode() + b"\r\n")

        mode = stages.get(timeout=10)
        if mode == "outage":
            received.put("outage")
            return
        reply("220 smtp.test")
        authenticated = False
        for line in self.rfile:
            if line.startswith(b"EHLO "):
                reply("250-smtp.test")
                reply("250 AUTH PLAIN")
            elif line.startswith(b"AUTH PLAIN "):
                authenticated = (
                    base64.b64decode(line.split()[2]) == b"\0test\0" + password.encode()
                )
                reply("235 ok" if authenticated else "535 denied")
            elif line.startswith(b"QUIT"):
                if mode == "accepted":
                    received.put("accepted")
                    self.rfile.read(1)
                    return
                reply("221 bye")
                return
            elif not authenticated:
                reply("530 denied")
            elif line.startswith(b"DATA"):
                if mode == "leased":
                    received.put("leased")
                    self.rfile.read(1)
                    return
                reply("354 go")
                lines = []
                for part in self.rfile:
                    if part == b".\r\n":
                        break
                    lines.append(part)
                else:
                    return
                raw = b"".join(lines)
                msg = email.message_from_bytes(raw, policy=email.policy.default)
                if msg["Subject"] == "Create your Fedis account":
                    assert msg["To"] in ("sam@one.test", "lee@one.test")
                else:
                    assert msg["To"] in mailboxes
                if msg["Subject"] == "Passkey replaced":
                    assert "Account recovered" in msg.get_content()
                    proof = "notice"
                else:
                    if msg["Subject"] == "Decisions and appeals":
                        assert (
                            "https://one.test/appeal within 15 minutes"
                            in msg.get_content()
                        )
                    proof = re.search(r"[0-9a-f]{64}", msg.get_content()).group()
                received.put((msg["Message-ID"], proof))
                reply(
                    {"retry": "451 busy", "reject": "550 denied"}.get(
                        mode, "250 accepted"
                    )
                )
            else:
                reply("250 ok")


class MailServer(socketserver.ThreadingTCPServer):
    daemon_threads = True

    def handle_error(self, request, client_address):
        # A worker that is removed during cleanup hangs up in the middle of a mail.
        if not isinstance(sys.exception(), ConnectionError):
            super().handle_error(request, client_address)


def tunnel(left, right):
    """Relay bytes both ways until one side closes or both stay quiet."""
    for sock in (left, right):
        sock.settimeout(5)
    while ready := select.select([left, right], [], [], 180)[0]:
        for source in ready:
            # Larger than a TLS record, so nothing stays behind unseen by select.
            data = source.recv(65536)
            if not data:
                return
            (right if source is left else left).sendall(data)


class Proxy(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    intercept_consent = True

    def upstream(self):
        return http.client.HTTPConnection(HOST, self.server.app_port, timeout=5)

    def upgrade(self, port):
        """Relay a WebSocket unchanged, including its subprotocols."""
        with socket.create_connection((HOST, port), timeout=5) as peer:
            peer.sendall(
                self.raw_requestline
                + b"".join(
                    f"{k}: {v}\r\n".encode("latin1") for k, v in self.headers.items()
                )
                + b"\r\n"
            )
            tunnel(peer, self.connection)

    def do_GET(self):
        conn = self.upstream()
        conn.request(
            self.command,
            self.path,
            self.rfile.read(int(self.headers.get("content-length", 0))),
            dict(self.headers),
        )
        res = conn.getresponse()
        # Capture the app handoff before desktop Chromium tries to launch it.
        if (
            self.intercept_consent
            and res.status == 303
            and self.path.startswith("/oauth/consent/")
        ):
            redirects.put(
                (
                    res.getheader("Location"),
                    self.headers.get("Origin"),
                    self.headers.get("Referer"),
                )
            )
            self.send_response(204)
            self.end_headers()
            conn.close()
            return
        self.send_response(res.status)
        for key, value in res.getheaders():
            if key.lower() not in ("connection", "transfer-encoding"):
                self.send_header(key, value)
        # A reverse proxy can append this even when Fedis set a policy.
        self.send_header("Referrer-Policy", "no-referrer")
        self.end_headers()
        self.write_response(res)
        conn.close()

    def write_response(self, res):
        self.wfile.write(res.read())

    do_POST = do_GET


@contextlib.contextmanager
def uninterrupted():
    """Finish a step that creates something before a signal unwinds the run."""
    late = []
    before = {
        number: signal.signal(number, lambda *args: late.append(args))
        for number in STOPS
        if signal.getsignal(number) != signal.SIG_IGN
    }
    try:
        yield
    finally:
        for number, handler in before.items():
            signal.signal(number, handler)
        if late:
            raise KeyboardInterrupt


def docker(*args, env=None, stdin=None, fail=False):
    if args[0] == "run":
        args = ("run", "--label", LABEL, *args[1:])
    # A new session keeps Ctrl+C in the terminal away from the Docker client.
    with uninterrupted():
        result = subprocess.run(
            ["docker", *args],
            check=False,
            capture_output=True,
            text=True,
            input=stdin,
            env={**os.environ, **(env or {})},
            start_new_session=True,
        )
    if bool(result.returncode) != fail:
        raise RuntimeError("unexpected Docker command result: " + args[0])
    return result.stdout + result.stderr if args[0] == "logs" else result.stdout.strip()


def sweep():
    """Remove containers that an interruption kept from being registered."""
    if left := docker("ps", "-aq", "--filter", "label=" + LABEL).split():
        docker("rm", "-fv", *left)


def wait_for(check):
    for _ in range(100):
        if check():
            return
        time.sleep(0.15)
    raise RuntimeError("condition timed out")


def signup_post(page, body):
    return page.evaluate(
        """async body => (await fetch("/passkeys", {
        method:"POST", headers:{"Content-Type":"application/json","X-CSRF-Token":await session()},
        body: JSON.stringify(body)
    })).status""",
        body,
    )


def public_signup(page, sql):
    email = "sam@one.test"
    stages.put("ok")
    page.fill("#email", email)
    page.click("#signup-send")
    expect(page.locator("#verify")).to_be_visible()
    proof = received.get(timeout=15)[1]
    wait_for(lambda: sql("SELECT count(*) FROM fedis.signup_outbox") == "0")
    assert sql("SELECT count(*) FROM fedis.users") == "1"
    assert (
        sql("SELECT count(*) FROM fedis.account_ids WHERE actor_uri LIKE '%/sam'")
        == "0"
    )
    body = {
        "action": "signup_register",
        "email": email,
        "confirmation": proof,
        "username": "sam",
    }
    with contextlib.closing(
        page.context.browser.new_page(ignore_https_errors=True)
    ) as other:
        assert other.goto("https://one.test/signup").status == 200
        assert signup_post(other, {"action": "signup_mail", "email": email}) == 204
        assert sql("SELECT count(*) FROM fedis.signup_requests") == "1"
        assert signup_post(other, body) == 403
    assert signup_post(page, body | {"confirmation": "a" * 64}) == 403
    for name in ("alex", "admin", "bad/name"):
        assert signup_post(page, body | {"username": name}) == 403
    assert signup_post(page, body) == 200
    assert signup_post(page, {"action": "finish", "credential": {}}) == 403
    assert sql("SELECT count(*) FROM fedis.users") == "1"
    assert (
        sql(
            "SELECT count(*) FROM fedis.passkey_challenges WHERE ceremony LIKE 'signup:%'"
        )
        == "0"
    )
    page.fill("#confirmation", proof)
    page.fill("#username", "sam")
    page.click("#signup-register")
    expect(page.locator("#status")).to_contain_text("account is active")
    assert signup_post(page, body) == 403
    assert signup_post(page, {"action": "signup_mail", "email": "alex@one.test"}) == 204
    assert sql("SELECT count(*) FROM fedis.signup_requests") == "0"
    assert (
        sql("SELECT count(*) FROM fedis.browser_sessions WHERE user_id IS NOT NULL")
        == "0"
    )
    assert (
        sql("""SELECT count(*) FROM fedis.users u JOIN fedis.passkeys p ON p.user_id=u.id
        WHERE u.email='sam@one.test' AND u.state='active' AND u.handoff_digest IS NULL
          AND NOT EXISTS (SELECT FROM fedis.staff_permissions WHERE user_id=u.id)""")
        == "1"
    )


def close_signup(page, sql):
    stages.put("ok")
    assert signup_post(page, {"action": "signup_mail", "email": "lee@one.test"}) == 204
    proof = received.get(timeout=15)[1]
    body = {
        "action": "signup_register",
        "email": "lee@one.test",
        "confirmation": proof,
        "username": "lee",
    }
    credential = page.evaluate(
        """async body => {
        const {publicKey} = await post(body);
        const key = await navigator.credentials.create({
            publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey)
        });
        return key.toJSON();
    }""",
        body,
    )
    sql("UPDATE fedis.instance SET public_signup=false")
    assert sql("SELECT count(*) FROM fedis.signup_requests") == "0"
    assert page.evaluate("async () => (await fetch('/signup')).status") == 404
    sql("UPDATE fedis.instance SET public_signup=true")
    assert signup_post(page, {"action": "finish", "credential": credential}) == 403
    assert signup_post(page, body) == 403
    assert sql("SELECT count(*) FROM fedis.users") == "2"
    sql("UPDATE fedis.instance SET public_signup=false")


def android_login(page, port, signup=None):
    """Replay the Android 4f503d6 requests around a real browser ceremony."""
    callback = "org.joinmastodon.android-auth://callback"
    scopes = "read write follow push"
    account_path = "/api/v1/accounts/verify_credentials?allow_nonfunctional=true"

    def api(path, body=None, token=None, status=200):
        headers = {"Host": "one.test", "User-Agent": "MastodonAndroid/2.13.8"}
        if token:
            headers["Authorization"] = "Bearer " + token
        if body is not None:
            headers["Content-Type"] = "application/json"
            body = json.dumps(body)
        with contextlib.closing(
            http.client.HTTPConnection(HOST, port, timeout=5)
        ) as conn:
            conn.request("GET" if body is None else "POST", path, body, headers)
            response = conn.getresponse()
            assert response.status == status, (path.split("?")[0], response.status)
            return json.load(response)

    instance = api("/api/v2/instance")
    assert instance["api_versions"]["mastodon"] == 3
    assert isinstance(instance["description"], str)
    assert instance["registrations"]["enabled"] == bool(signup)
    assert instance["registrations"]["oauth"] == bool(signup)
    prompts = api("/.well-known/oauth-authorization-server")["prompt_values_supported"]
    assert ("create" in prompts) == bool(signup)
    username = "sam" if signup else "alex"
    app = api(
        "/api/v1/apps",
        {
            "client_name": "Mastodon for Android",
            "redirect_uris": callback,
            "scopes": scopes,
            "website": "https://app.joinmastodon.org/android",
        },
    )
    assert app["redirect_uris"] == [callback]
    verifier = secrets.token_urlsafe(32)
    challenge = base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
    params = {
        "response_type": "code",
        "client_id": app["client_id"],
        "redirect_uri": callback,
        "scope": scopes,
    }
    if signup:
        params["prompt"] = "create"
    authorize = "/oauth/authorize?"
    api(authorize + urlencode(params), status=400)
    params.update(
        code_challenge=challenge.decode().rstrip("="), code_challenge_method="S256"
    )
    for change in (
        {"redirect_uri": callback + "/"},
        {"code_challenge_method": "plain"},
    ):
        api(authorize + urlencode(params | change), status=400)

    api(authorize + urlencode(params | {"invite_code": "ignored"}), status=400)
    if not signup:
        api(authorize + urlencode(params | {"prompt": "create"}), status=400)
    page.goto("https://one.test" + authorize + urlencode(params))
    if signup:
        signup(page)
    page.click("#login")
    expect(page.get_by_text("Mastodon for Android")).to_be_visible()
    expect(page.get_by_text(callback)).to_be_visible()
    page.get_by_label("@" + username).check()
    page.get_by_role("button", name="Approve").click()
    location, origin, referrer = redirects.get(timeout=5)
    assert origin == "https://one.test"
    assert referrer == "https://one.test/"
    assert location.startswith(callback + "?code=")
    code = parse_qs(urlsplit(location).query)["code"][0]
    client = {"client_id": app["client_id"], "client_secret": app["client_secret"]}
    grant = dict(
        client,
        grant_type="authorization_code",
        code=code,
        redirect_uri=callback,
        code_verifier=verifier,
    )
    for change in ({"code_verifier": "z" * 43}, {"redirect_uri": callback + "/"}):
        assert (
            api("/oauth/token", grant | change, status=400)["error"] == "invalid_grant"
        )
    api(
        "/oauth/token",
        {k: v for k, v in grant.items() if k != "code_verifier"},
        status=400,
    )
    result = api("/oauth/token", grant)
    assert result["scope"] == scopes
    token = result["access_token"]
    account = api(account_path, token=token)
    assert account["acct"] == username
    for field in (
        "id",
        "username",
        "url",
        "display_name",
        "note",
        "avatar",
        "header",
        "created_at",
    ):
        assert isinstance(account[field], str)
    api("/oauth/revoke", dict(client, token=token))
    api(account_path, token=token, status=401)
    page.goto("https://one.test/enroll")
    assert (
        page.evaluate("""async () => (await fetch("/logout", {
        method:"POST", headers:{"Content-Type":"application/x-www-form-urlencoded"},
        body:"csrf=" + await session()
    })).status""")
        == 204
    )
    print(
        "Android OAuth, passkey, credential account and revocation passed", flush=True
    )


def fixture(
    stack, proxy_handler=Proxy, origin=None, *, media_volume=None, lifetime="600"
):
    image = sys.argv[1]
    work = Path(stack.enter_context(tempfile.TemporaryDirectory()))
    ca = work / "ca.pem"

    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=work, check=True, capture_output=True)

    openssl(
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-subj",
        "/CN=Test CA",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-days",
        "1",
    )
    openssl(
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-subj",
        "/CN=smtp.test",
        "-keyout",
        "server.key",
        "-out",
        "server.csr",
    )
    (work / "san").write_text(
        "subjectAltName=DNS:smtp.test,DNS:one.test,DNS:elk.test\n"
    )
    openssl(
        "x509",
        "-req",
        "-in",
        "server.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-extfile",
        "san",
        "-out",
        "server.pem",
        "-days",
        "1",
    )
    ca.chmod(0o644)
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(work / "server.pem", work / "server.key")
    with socket.socket() as sock:
        sock.bind((HOST, 0))
        port = sock.getsockname()[1]
    proxy = http.server.ThreadingHTTPServer((HOST, 0), proxy_handler)
    proxy.app_port = port
    smtp = MailServer((HOST, 0), Receiver)
    for server in (proxy, smtp):
        server.socket = tls.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        stack.callback(server.server_close)
        stack.callback(server.shutdown)

    db = docker(
        "run",
        "-d",
        "--user",
        "postgres",
        "-p",
        "127.0.0.1::5432",
        "--tmpfs",
        "/tmp:mode=1777,size=512m",
        "-e",
        "PGDATA=/tmp/primary",
        "-e",
        "PGHOST=/tmp",
        "postgres:19",
        "sleep",
        lifetime,
    )
    stack.callback(docker, "rm", "-fv", db)
    docker(
        "exec",
        db,
        "bash",
        "-ec",
        """initdb --no-locale --encoding=UTF8 --auth-local=trust --auth-host=reject >/dev/null
echo "host postgres fedis_migrator,fedis_runtime,operator all scram-sha-256" >> "$PGDATA/pg_hba.conf"
pg_ctl -o "-k /tmp -h 0.0.0.0" -l /tmp/server.log -w start""",
    )
    address = docker("port", db, "5432")

    def sql(statement):
        return docker(
            "exec",
            "-i",
            db,
            "psql",
            "-XqAt",
            "-v",
            "ON_ERROR_STOP=1",
            "postgres",
            stdin=statement,
        )

    roles = {
        role: secrets.token_hex(24)
        for role in ["fedis_migrator", "fedis_runtime", "operator"]
    }
    sql(
        "CREATE ROLE fedis_operator NOLOGIN;"
        + "".join(
            f"CREATE ROLE {role} LOGIN PASSWORD '{secret}';"
            for role, secret in roles.items()
        )
        + "GRANT fedis_operator TO operator; CREATE SCHEMA fedis AUTHORIZATION fedis_migrator;"
    )
    config = {
        "FEDIS_MAIL_KEY": secrets.token_hex(32),
        "FEDIS_SMTP_FROM": "sender@one.test",
        "FEDIS_SMTP_HOST": "smtp.test",
        "FEDIS_SMTP_PORT": str(smtp.server_address[1]),
        "FEDIS_SMTP_USER": "test",
        "FEDIS_SMTP_PASSWORD": password,
        "FEDIS_SMTP_CA": "/ca.pem",
        "FEDIS_LISTEN_ADDR": f"{HOST}:{port}",
    }
    if origin:
        config["FEDIS_ELK_ORIGIN"] = origin
    if media_volume:
        config["FEDIS_MEDIA_ROOT"] = "/media/files"
    services = []

    def run(*args, role="operator", fail=False):
        env = {
            "FEDIS_DOMAIN": "one.test",
            "DATABASE_URL": f"postgres://{role}:{roles[role]}@{address}/postgres",
        }
        flags = ["--rm", "--log-driver=none"]
        if args[0] in ("serve", "worker"):
            env.update(config)
            flags = [
                "-d",
                *(["--log-driver=none"] if origin else []),
                "--add-host",
                "smtp.test:127.0.0.1",
                # Fedis looks this name up when a device registers. Nothing is
                # sent there, because no worker has the private VAPID key.
                *(
                    ["--add-host", "push.test.:93.184.216.34"]
                    if "FEDIS_PUSH_KEY" in config
                    else []
                ),
                "-v",
                f"{ca}:/ca.pem:ro",
                *(["-v", f"{media_volume}:/media"] if media_volume else []),
            ]
        return docker(
            "run",
            *flags,
            "--network",
            "host",
            *(arg for name in env for arg in ("-e", name)),
            image,
            *args,
            env=env,
            fail=fail,
        )

    run("migrate", role="fedis_migrator")

    def service(name):
        container = run(name, role="fedis_runtime")
        services.append(container)
        stack.callback(docker, "rm", "-fv", container)
        if name == "serve":

            def ready():
                with socket.socket() as sock:
                    return sock.connect_ex((HOST, port)) == 0

            wait_for(ready)
        return container

    return work, proxy, db, sql, config, services, run, service


def browser_page(stack, rules, *, home=None):
    playwright = stack.enter_context(sync_playwright())
    browser = playwright.chromium.launch(
        executable_path="/usr/bin/chromium",
        env={**os.environ, "HOME": str(home)} if home else None,
        args=[
            "--no-proxy-server",
            f"--host-resolver-rules={rules}",
        ],
    )
    stack.callback(browser.close)
    page = browser.new_page(ignore_https_errors=home is None)
    return page, *virtual_passkeys(page)


def virtual_passkeys(page):
    """Give a Chromium page an authenticator that approves every request."""
    cdp = page.context.new_cdp_session(page)
    cdp.send("WebAuthn.enable")
    authenticator = cdp.send(
        "WebAuthn.addVirtualAuthenticator",
        {
            "options": {
                "protocol": "ctap2",
                "transport": "internal",
                "hasResidentKey": True,
                "hasUserVerification": True,
                "isUserVerified": True,
                "automaticPresenceSimulation": True,
            }
        },
    )
    return cdp, authenticator


def drill(stack):
    _, proxy, db, sql, config, services, run, service = fixture(stack)
    rules = f"MAP one.test:443 127.0.0.1:{proxy.server_port}"
    port = proxy.app_port
    create = ("admin", "create", "--username", "alex", "--email", "alex@one.test")
    run(*create, role="fedis_runtime", fail=True)
    handoff = run(*create).splitlines()[-1]
    run(*create, fail=True)
    assert "pending\talex\ttrue" in run("admin", "list")
    print("Operator checks passed", flush=True)
    web = service("serve")
    page, cdp, authenticator = browser_page(stack, rules)
    page.goto("https://one.test/enroll")
    page.fill("#email", "alex@one.test")
    page.fill("#handoff", handoff)

    def send(status=204):
        with page.expect_response("**/passkeys") as req:
            page.click("#send")
        assert req.value.status == status

    count = "SELECT count(*) FROM fedis.mail_outbox"
    if "--crash" in sys.argv:
        # Leave time to kill after HTTP commit before any worker can claim.
        sql(
            "ALTER TABLE fedis.jobs ALTER COLUMN run_at SET DEFAULT clock_timestamp()+interval '2 seconds'"
        )
        stages.put("leased")
        send()
        docker("kill", web)
        assert sql(count) == "1"
        print("Restarting after commit", flush=True)
        worker = service("worker")
        assert received.get(timeout=75) == "leased"
        docker("kill", worker)
        assert sql(count) == "1"
        # More stale handoffs than one batch. No HTTP traffic during the next lease wait.
        sql("""INSERT INTO fedis.users(email,handoff_digest,handoff_expires_at)
            SELECT n||'@one.test',sha256('expired'),now() FROM generate_series(1,80) n""")
        print("Restarting during lease", flush=True)
        stages.put("accepted")
        web = service("serve")
        first = received.get(timeout=75)
        assert received.get(timeout=5) == "accepted"
        docker("kill", web)
        assert sql(count) == "1"
        assert sql("SELECT count(handoff_digest) FROM fedis.users WHERE id>1") == "0"
        print("Restarting after SMTP acceptance", flush=True)
        stages.put("ok")
        service("worker")
        web = service("serve")
    else:
        sql("ALTER TABLE fedis.mail_outbox ADD CONSTRAINT unavailable CHECK (false)")
        send(503)
        sql("ALTER TABLE fedis.mail_outbox DROP CONSTRAINT unavailable")
        assert sql("SELECT mail_digest IS NULL FROM fedis.users") == "t"
        assert sql("SELECT count(*) FROM fedis.jobs WHERE kind='mail'") == "0"

        stages.put("reject")
        send()
        old = received.get(timeout=10)
        wait_for(lambda: sql(count) == "0")
        assert sql("SELECT mail_digest IS NOT NULL FROM fedis.users WHERE id=1") == "t"
        stages.put("outage")
        send()
        assert received.get(timeout=10) == "outage"
        wait_for(
            lambda: sql("SELECT run_at>now() FROM fedis.jobs WHERE kind='mail'") == "t"
        )
        handoff = run("admin", "reissue", "1").splitlines()[-1]
        assert sql(count) == "0"
        send()  # Superseded handoff
        assert sql(count) == "0"
        page.fill("#handoff", handoff)
        page.fill("#confirmation", old[1])
        with page.expect_response("**/passkeys") as req:
            page.click("#register")
        assert req.value.status == 403
        stages.put("retry")
        stages.put("ok")
        send()
        first = received.get(timeout=10)
        service("worker")
    assert sql(count) == "1"

    def private():
        dump = docker("exec", db, "pg_dump", "--data-only", "postgres")
        logs = "".join(docker("logs", container) for container in services)
        for value in (handoff, first[1], password, config["FEDIS_MAIL_KEY"]):
            assert value not in dump + logs and value.encode().hex() not in dump

    private()
    assert received.get(timeout=75) == first
    wait_for(lambda: sql(count) == "0")
    assert sql("SELECT count(*) FROM fedis.jobs WHERE kind='mail'") == "0"
    assert sql("SELECT mail_digest IS NOT NULL FROM fedis.users WHERE id=1") == "t"
    print("Delivery recovery passed", flush=True)
    page.fill("#confirmation", first[1])
    page.click("#register")
    expect(page.locator("#status")).to_contain_text("Passkey created")
    assert (
        sql("SELECT count(*) FROM fedis.browser_sessions WHERE user_id IS NOT NULL")
        == "0"
    )
    if "--crash" not in sys.argv:
        android_login(page, port)
    page.click("#login")
    expect(page.locator("#status")).to_contain_text("Signed in")
    page.fill("#user", "1")
    page.click("#inspect")
    expect(page.locator("#result")).to_contain_text("instance_admin")
    run("admin", "revoke", "1")
    page.click("#inspect")
    expect(page.locator("#status")).to_contain_text("unavailable")
    run("admin", "grant", "1")
    page.click("#inspect")
    expect(page.locator("#status")).to_contain_text("unavailable")
    page.click("#logout")
    expect(page.locator("#send")).to_be_visible()
    page.click("#login")
    expect(page.locator("#status")).to_contain_text("Signed in")
    page.fill("#user", "1")
    page.click("#inspect")
    expect(page.locator("#result")).to_contain_text("instance_admin")
    if "--crash" not in sys.argv:
        code = page.evaluate(
            "async () => (await post({action:'codes'}, '/recovery')).codes[0]"
        )
        page.click("#logout")
        expect(page.locator("#send")).to_be_visible()
        stages.put("ok")
        page.evaluate("() => post({action:'link',email:'alex@one.test'}, '/recovery')")
        link = received.get(timeout=10)[1]
        wait_for(lambda: sql(count) == "0")
        # Simulate loss of the original authenticator.
        cdp.send("WebAuthn.clearCredentials", authenticator)
        stages.put("ok")
        page.evaluate(
            """async ([link,code]) => {
            await post({action:'redeem',email:'alex@one.test',link,code}, '/recovery');
            const registration=await post({action:'replace'});
            const key=await navigator.credentials.create({
                publicKey:PublicKeyCredential.parseCreationOptionsFromJSON(registration.publicKey)});
            const confirm=await post({action:'finish',credential:key.toJSON()});
            const assertion=await navigator.credentials.get({
                publicKey:PublicKeyCredential.parseRequestOptionsFromJSON(confirm.publicKey)});
            await post({action:'finish',credential:assertion.toJSON()});
        }""",
            [link, code],
        )
        assert received.get(timeout=10)[1] == "notice"
        wait_for(lambda: sql(count) == "0")
        print("Recovery and replacement notice passed", flush=True)
    run("admin", "disable", "1")
    assert "disabled" in run("admin", "list")
    assert (
        sql("SELECT count(*) FROM fedis.browser_sessions WHERE user_id IS NOT NULL")
        == "0"
    )
    if "--crash" not in sys.argv:
        sql("""INSERT INTO fedis.appeals(decision,account_id,action,deadline,retain_until)
            SELECT 11,account_id,'disable',now()+interval '20 days',now()+interval '30 days'
            FROM fedis.provisioning_history WHERE user_id=1;
            INSERT INTO fedis.decision_inbox VALUES(1,11,NULL);""")
        stages.put("ok")
        page.evaluate("() => post({action:'link',email:'alex@one.test'}, '/appeals')")
        appeal = received.get(timeout=10)[1]
        wait_for(lambda: sql(count) == "0")
        assert (
            page.evaluate(
                "async proof => (await post({action:'inbox',proof}, '/appeals'))[0].id",
                appeal,
            )
            == "11"
        )
        print("Disabled account appeal passed", flush=True)
        page.context.clear_cookies()
        cdp.send("WebAuthn.clearCredentials", authenticator)
        assert page.evaluate("async () => (await fetch('/signup')).status") == 404
        page.goto("https://one.test/enroll")
        assert (
            signup_post(page, {"action": "signup_mail", "email": "sam@one.test"}) == 403
        )
        sql("UPDATE fedis.instance SET public_signup=true")
        android_login(page, port, lambda p: public_signup(p, sql))
        assert "active\tsam\tfalse" in run("admin", "list")
        close_signup(page, sql)
        print(
            "Public signup, mailbox binding, activation and Android consent passed",
            flush=True,
        )
    private()
    print("Chromium enrollment, fresh login, audit, revocation and disablement passed")


if __name__ == "__main__":
    with ExitStack() as stack:
        drill(stack)

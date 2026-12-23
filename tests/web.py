"""Web client rehearsal. Run with uv run --with playwright tests/web.py IMAGE [ENGINE | --dev]."""

import argparse
import base64
import hashlib
import hmac
import http.client
import http.server
import importlib.metadata
import os
import re
import secrets
import signal
import socket
import socketserver
import subprocess
import sys
import tempfile
import threading
import time
import traceback
from contextlib import ExitStack
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import urlsplit

import admin
import playwright
from playwright.sync_api import expect, sync_playwright

FEDIS = "https://one.test"
WEB = Path(__file__).resolve().parent.parent / "web"
ENGINES = ("chromium", "firefox", "webkit")
VERSION = importlib.metadata.version("playwright")
BROWSERS = f"mcr.microsoft.com/playwright/python:v{VERSION}-noble"
# Paths of Vite's own modules. None of them is an address of Fedis.
MODULES = ("/src/", "/node_modules/", "/@vite/", "/@fs/", "/@id/")
REQUEST = "request to another origin"
# Seen by the gateway. It notices what a page event cannot show.
CONNECTION = "connection to another origin"
# The recipient of a direct post can deadlock with the worker that still sorts an
# earlier post into home. Publish it first until M11-04a settles that.
AUDIENCES = ("direct", "public", "unlisted", "private")
# Where the browsers' container finds the gateway.
PORT = 8080

# Run in the page and thus under its policy, like the client's own requests.
CALL = """async ([method, path, body, headers]) => {
    const response = await fetch(path, {
        method, body: body && JSON.stringify(body),
        headers: {...(body && {"Content-Type": "application/json"}), ...headers},
    });
    const text = await response.text();
    const json = response.headers.get("Content-Type")?.startsWith("application/json");
    return [response.status, json ? JSON.parse(text) : text];
}"""
CREATE = """async options => (await navigator.credentials.create({
    publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(options)})).toJSON()"""
GET = """async options => (await navigator.credentials.get({
    publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(options)})).toJSON()"""

hidden = set()


def hide(secret):
    """Remember a secret of this run for the search through the logs."""
    hidden.add(secret)
    return secret


def say(text):
    # Everything secret here is longer than any word worth reading.
    print(re.sub(r"[\w+/=-]{24,}", "…", text), flush=True)


class Relay(socketserver.BaseRequestHandler):
    """Terminate TLS in front of Fedis and change nothing else."""

    def handle(self):
        with socket.create_connection(
            (admin.HOST, self.server.app_port), timeout=5
        ) as peer:
            admin.tunnel(self.request, peer)


class Workshop(admin.Proxy):
    """Take the client from Vite and everything else from Fedis."""

    intercept_consent = False
    policy = None

    def do_GET(self):
        if self.headers.get("Upgrade", "").lower() != "websocket":
            return super().do_GET()
        # Vite reloads through a socket of its own.
        vite = self.headers.get("Sec-WebSocket-Protocol", "").startswith("vite-")
        if vite:
            self.headers.replace_header("Host", "localhost")
        self.upgrade(self.server.vite if vite else self.server.app_port)

    do_DELETE = do_HEAD = do_OPTIONS = do_PATCH = do_POST = do_PUT = admin.Proxy.do_GET

    def upstream(self):
        if self.headers.get("Sec-Fetch-Dest") == "document":
            self.policy = self.client_policy()
        if not self.policy and not self.path.startswith(MODULES):
            return super().upstream()
        if self.policy:
            self.path = "/"
        self.headers.replace_header("Host", "localhost")
        return http.client.HTTPConnection(admin.HOST, self.server.vite, timeout=30)

    def client_policy(self):
        """Return the page's policy if Fedis serves the client at this address."""
        answers = []
        for path in ("/", self.path):
            conn = super().upstream()
            conn.request("HEAD", path, headers={"Host": "one.test"})
            answers.append(conn.getresponse())
            conn.close()
        page, asked = answers
        if page.getheader("ETag") and page.getheader("ETag") == asked.getheader("ETag"):
            return page.getheader("Content-Security-Policy")

    def end_headers(self):
        if self.policy:
            # Vite adds the styles of a component as elements.
            self.send_header(
                "Content-Security-Policy",
                self.policy.replace(
                    "style-src 'self'", "style-src 'self' 'unsafe-inline'"
                ),
            )
        super().end_headers()


class LocalServer(socketserver.ThreadingUnixStreamServer):
    daemon_threads = True
    # A full queue refuses a Unix connection at once instead of delaying it.
    request_queue_size = 128


class Gateway(http.server.BaseHTTPRequestHandler):
    """The browser's only way out. It leads to the instance and nowhere else."""

    def log_message(self, *args):
        pass

    def do_CONNECT(self):
        if self.path != "one.test:443":
            self.server.report(CONNECTION, self.path)
            self.send_error(403)
            return
        with socket.create_connection(
            (admin.HOST, self.server.instance), timeout=5
        ) as peer:
            self.send_response(200)
            self.end_headers()
            admin.tunnel(self.connection, peer)

    do_GET = do_POST = do_CONNECT


def watch(context, report):
    """Report what no page of the client may cause."""

    def request(event):
        if not event.url.startswith((FEDIS + "/", f"blob:{FEDIS}/")):
            url = urlsplit(event.url)
            report(REQUEST, f"{url.scheme}://{url.netloc}")

    context.expose_binding(
        "reportViolation",
        lambda _, directive, blocked: report(
            "policy violation", f"{directive} {blocked.partition('?')[0]}"
        ),
    )
    context.add_init_script("""addEventListener("securitypolicyviolation",
        event => reportViolation(event.effectiveDirective, event.blockedURI), true)""")
    context.on("weberror", lambda event: report("uncaught error", str(event.error)))
    context.on("request", request)


def free_port():
    with socket.socket() as sock:
        sock.bind((admin.HOST, 0))
        return sock.getsockname()[1]


def listening(port):
    with socket.socket() as sock:
        return sock.connect_ex((admin.HOST, port)) == 0


def start_browsers(stack, gateway):
    """Run Playwright's driver next to the engines, with no network but the gateway."""
    driver = Path(playwright.__file__).parent / "driver"
    container = admin.docker(
        "run",
        "-d",
        "--init",
        "--network=none",
        "--log-driver=none",
        "--shm-size=1g",
        "--user=pwuser",
        "-v",
        f"{driver}:{driver}:ro",
        "-v",
        f"{gateway.parent}:/gateway",
        BROWSERS,
        f"{driver}/node",
        "-e",
        f"""require("node:net").createServer(browser => {{
            const gateway = require("node:net").connect("/gateway/{gateway.name}");
            browser.on("error", () => gateway.destroy());
            gateway.on("error", () => browser.destroy());
            browser.pipe(gateway).pipe(browser);
        }}).listen({PORT}, "{admin.HOST}")""",
    )
    stack.callback(admin.docker, "rm", "-fv", container)
    # Playwright speaks to its driver through pipes. Lead them into the container.
    node = gateway.parent.parent / "node"
    node.write_text(f"""#!/bin/sh
exec setsid docker exec -i {container} {driver}/node "$@"
""")
    node.chmod(0o700)
    os.environ["PLAYWRIGHT_NODEJS_PATH"] = str(node)


def start_vite(stack):
    port = free_port()
    command = ["npm", "run", "dev", "--", f"--host={admin.HOST}", f"--port={port}"]
    with admin.uninterrupted():
        vite = subprocess.Popen(
            [*command, "--strictPort"], cwd=WEB, start_new_session=True
        )
        stack.callback(vite.wait)
        stack.callback(os.killpg, vite.pid, signal.SIGTERM)
    admin.wait_for(lambda: listening(port))
    return port


def start(stack, report, develop):
    """Start an empty instance with its members and the browser's gateway."""
    work, proxy, _, sql, config, services, run, service = admin.fixture(
        stack,
        Workshop if develop else Relay,
        lifetime="infinity" if develop else "600",
    )
    config["FEDIS_TOTP_KEY"] = secrets.token_hex(32)
    hidden.update(
        config[key]
        for key in ("FEDIS_MAIL_KEY", "FEDIS_SMTP_PASSWORD", "FEDIS_TOTP_KEY")
    )
    if develop:
        gateway = http.server.ThreadingHTTPServer((admin.HOST, 0), Gateway)
        port = gateway.server_port
    else:
        path = work / "gateway/socket"
        path.parent.mkdir()
        gateway, port = LocalServer(str(path), Gateway), PORT
        # Only the way through this run's private folder leads here.
        path.chmod(0o666)
        start_browsers(stack, path)
    gateway.instance = proxy.server_port
    gateway.report = report
    for server in (proxy, gateway):
        # A browser may drop any connection. Never print a traceback for it.
        server.handle_error = lambda *args: None
    threading.Thread(target=gateway.serve_forever, daemon=True).start()
    stack.callback(gateway.server_close)
    stack.callback(gateway.shutdown)
    if develop:
        proxy.vite = start_vite(stack)
    people = {}
    for name, profile in (("alex", "alex"), ("jo", "team"), ("sam", "sam")):
        email = f"{name}@one.test"
        admin.mailboxes.add(email)
        handoff = run("admin", "create", "--username", profile, "--email", email)
        people[name] = SimpleNamespace(
            email=email,
            profile=profile,
            handoff=hide(handoff.splitlines()[-1]),
            password=hide(secrets.token_hex(16)),
            passkey=None,
            step=0,
        )
    service("serve")
    service("worker")
    return SimpleNamespace(
        sql=sql,
        services=services,
        people=people,
        gateway=gateway,
        proxy=f"http://{admin.HOST}:{port}",
    )


def new_context(world, browser):
    context = browser.new_context(
        ignore_https_errors=True, proxy={"server": world.proxy}
    )
    watch(context, world.gateway.report)
    return context


def call(page, method, path, body=None, *, status=200, bearer=None, form=False):
    headers = {"Authorization": "Bearer " + bearer} if bearer else {}
    if form:
        # An ended session answers once with 403 and clears its cookie.
        for _ in range(2):
            code, html = page.evaluate(CALL, ["GET", "/session", None, {}])
            if code == 200:
                break
        headers["X-CSRF-Token"] = re.search('name="csrf" value="([^"]+)"', html)[1]
    code, answer = page.evaluate(CALL, [method, path, body, headers])
    assert code == status, f"{method} {path.partition('?')[0]} returned {code}"
    return answer


def post(page, path, body, status=200):
    return call(page, "POST", path, body, status=status, form=True)


def one_time_code(person):
    """Return a code of a period that this person has not used yet."""
    while (step := int(time.time() + 2) // 30) <= person.step or step != int(
        time.time() - 1
    ) // 30:
        time.sleep(0.2)
    person.step = step
    mac = hmac.digest(base64.b32decode(person.seed), step.to_bytes(8), hashlib.sha1)
    offset = mac[-1] & 15
    number = int.from_bytes(mac[offset : offset + 4]) & 0x7FFFFFFF
    return f"{number % 1_000_000:06}"


def enroll(page, person):
    """Create a passkey, then add a password with an authenticator app."""
    admin.stages.put("ok")
    proof = {"email": person.email, "handoff": person.handoff}
    post(page, "/passkeys", {"action": "mail", **proof}, 204)
    proof["confirmation"] = hide(admin.received.get(timeout=30)[1])
    options = post(page, "/passkeys", {"action": "register", **proof})["publicKey"]
    credential = page.evaluate(CREATE, options)
    post(page, "/passkeys", {"action": "finish", "credential": credential}, 204)
    use_passkey(page)
    post(page, "/password", {"action": "stage", "password": person.password}, 204)
    person.seed = hide(post(page, "/totp", {"action": "enroll"})["secret"])
    post(page, "/totp", {"action": "confirm", "code": one_time_code(person)}, 204)


def use_passkey(page):
    options = post(page, "/passkeys", {"action": "login"})["publicKey"]
    credential = page.evaluate(GET, options)
    post(page, "/passkeys", {"action": "finish", "credential": credential}, 204)


def sign_in(page, person):
    """Sign in with a passkey where the page has one, else with password and code."""
    if person.passkey:
        cdp, authenticator = admin.virtual_passkeys(page)
        cdp.send(
            "WebAuthn.addCredential", authenticator | {"credential": person.passkey}
        )
        use_passkey(page)
    else:
        login = {"email": person.email, "password": person.password}
        post(page, "/password", {"action": "verify", **login}, 202)
        post(page, "/totp", {"action": "complete", "code": one_time_code(person)}, 204)
    remember(page)


def remember(page):
    """Keep this browser signed in."""
    post(page, "/browser", {"action": "remember"}, 204)
    hidden.update(cookie["value"] for cookie in page.context.cookies())


def act(page, membership=None):
    """Obtain a bearer for one profile. Without one return only the choice."""
    body = {"action": "open"} | ({"membership": membership} if membership else {})
    answer = call(page, "POST", "/browser", body)
    if "access_token" in answer:
        hide(answer["access_token"])
    return answer


def membership(answer, name):
    (found,) = (
        profile["membership"]
        for profile in answer["profiles"]
        if profile["account"]["username"] == name
    )
    return found


def seed(world, browser):
    """Enroll everybody in Chromium, connect them and publish for each audience."""
    # Fedis must never ask for a server that does not exist.
    world.sql("""INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT a.id,u.id,'editor' FROM fedis.accounts a, fedis.users u
            WHERE a.username='team' AND u.email='alex@one.test';
        SELECT fedis.cache_actor('https://peer.test/users/carol','carol','peer.test',
            'https://peer.test/users/carol#key','unused','https://peer.test/inbox',NULL);
        INSERT INTO fedis.remote_profiles(subject,handle,details,refreshed,next_lookup,next_outbox)
            SELECT account_id,handle,'{"display_name":"Carol","note":"Reads from peer.test"}',
                now(),'infinity','infinity' FROM fedis.remote_actors;
        INSERT INTO fedis.local_follows(follower,followed,active)
            SELECT f.id,t.id,true FROM fedis.accounts f, fedis.accounts t
            WHERE (f.username,t.username) IN
                (('alex','carol'),('sam','carol'),('sam','alex'),('sam','team'));""")
    page = new_context(world, browser).new_page()
    cdp, authenticator = admin.virtual_passkeys(page)
    bearers = {}
    for person in world.people.values():
        page.context.clear_cookies()
        cdp.send("WebAuthn.clearCredentials", authenticator)
        page.goto(FEDIS)
        enroll(page, person)
        (person.passkey,) = cdp.send("WebAuthn.getCredentials", authenticator)[
            "credentials"
        ]
        hide(person.passkey["privateKey"])
        remember(page)
        answer = act(page)
        bearers[person.profile] = act(page, membership(answer, person.profile))[
            "access_token"
        ]
    # Home gathers posts only for members who are active by then.
    world.posts = {}
    sam = world.sql("SELECT id FROM fedis.accounts WHERE username='sam'")
    for profile, audiences in (("alex", AUDIENCES), ("team", ("public",))):
        for audience in audiences:
            body = {"status": f"{profile} writes {audience}", "visibility": audience}
            if audience == "direct":
                body["recipient_ids"] = [sam]
            status = call(
                page, "POST", "/api/v1/statuses", body, bearer=bearers[profile]
            )
            world.posts[profile, audience] = status["id"]
    world.sql("""INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
            received_at,audience,content_html)
        SELECT 65536,account_id,'https://peer.test/notes/1','https://peer.test/@carol/1',
            now(),now(),'public','<p>carol writes from afar</p>' FROM fedis.remote_actors;""")
    world.posts["carol", "public"] = "65536"
    admin.wait_for(
        lambda: world.sql("SELECT count(*) FROM fedis.jobs WHERE kind='home'") == "0"
    )
    page.context.close()


def prove_watch(world, browser):
    """Provoke each kind of finding. A blind watch would pass any client."""
    provocations = {
        "document.body.append(Object.assign(document.createElement('style'), "
        "{textContent: 'p { color: red }'}))": ["policy violation"],
        "setTimeout(() => { throw new Error('provoked'); })": ["uncaught error"],
        "location.assign('https://elsewhere.test/')": [CONNECTION, REQUEST],
    }
    report = world.gateway.report
    for script, expected in provocations.items():
        found = {}
        world.gateway.report = lambda *finding, found=found: found.update({finding: 1})
        context = new_context(world, browser)
        # The client is not on this page, so its own faults show up later.
        context.route(
            FEDIS + "/watch",
            lambda route: route.fulfill(
                content_type="text/html",
                headers={
                    "Content-Security-Policy": "default-src 'none'; img-src 'self'"
                },
                body="<!doctype html>",
            ),
        )
        page = context.new_page()
        page.goto(FEDIS + "/watch")
        page.evaluate(f"() => {{ {script}; }}")
        for _ in range(50):
            if len(found) == len(expected):
                break
            page.wait_for_timeout(100)
        kinds = sorted(kind for kind, _ in found)
        assert kinds == expected, f"expected {expected}, found {kinds}"
        context.close()
    world.gateway.report = report


def readable(world, page, bearer=None):
    """Return which posts this reader may open."""
    headers = {"Authorization": "Bearer " + bearer} if bearer else {}
    return {
        post
        for post, number in world.posts.items()
        if page.evaluate(CALL, ["GET", "/api/v1/statuses/" + number, None, headers])[0]
        == 200
    }


def home(page, bearer):
    headers = {"Authorization": "Bearer " + bearer}
    for _ in range(50):
        # Fedis answers 206 until it has prepared the whole page.
        code, answer = page.evaluate(
            CALL, ["GET", "/api/v1/timelines/home", None, headers]
        )
        if code != 206:
            break
        page.wait_for_timeout(100)
    assert code == 200, f"home returned {code}"
    return {status["id"] for status in answer}


def rehearse(world, browser):
    """Visit, sign in, act for two profiles and leave this browser."""
    context = new_context(world, browser)
    page = context.new_page()
    sessions = "SELECT count(*) FROM fedis.browser_sessions"
    before = world.sql(sessions)
    page.goto(FEDIS)
    expect(page.get_by_role("heading", level=1)).to_be_visible()
    call(page, "POST", "/browser", {"action": "open"}, status=204)
    assert world.sql(sessions) == before and not context.cookies()

    public = {post for post in world.posts if post[1] in ("public", "unlisted")}
    assert readable(world, page) == public

    sign_in(page, world.people["alex"])
    page.reload()
    choice = act(page)
    assert "access_token" not in choice and len(choice["profiles"]) == 2
    own = act(page, membership(choice, "alex"))["access_token"]
    other = context.new_page()
    other.goto(FEDIS + "/home")
    team = act(other, membership(choice, "team"))["access_token"]
    assert readable(world, page, own) == set(world.posts)
    assert readable(world, other, team) == public
    assert home(page, own) == {
        number for post, number in world.posts.items() if post[0] != "team"
    }

    reader = new_context(world, browser)
    follower = reader.new_page()
    follower.goto(FEDIS)
    sign_in(follower, world.people["sam"])
    # Sam has one profile and need not choose.
    bearer = act(follower)["access_token"]
    assert home(follower, bearer) == set(world.posts.values())
    reader.close()

    call(other, "POST", "/browser", {"action": "forget"}, status=204)
    call(page, "POST", "/browser", {"action": "open"}, status=204)
    for ended in (own, team):
        call(page, "GET", "/api/v1/timelines/home", status=401, bearer=ended)
    context.close()


def search_logs(world):
    logs = "".join(admin.docker("logs", container) for container in world.services)
    assert not any(secret in logs for secret in hidden), "a log contains a secret"


def run_engine(stack, engine):
    findings = []

    def report(*finding):
        findings.append(": ".join(finding))

    say(f"{engine}: starting an empty instance")
    world = start(stack, report, develop=False)
    driver = stack.enter_context(sync_playwright())
    chromium = driver.chromium.launch()
    try:
        seed(world, chromium)
        browser = chromium
        if engine != "chromium":
            browser = getattr(driver, engine).launch()
            for person in world.people.values():
                person.passkey = None
        say(f"{engine} {browser.version}: rehearsing")
        prove_watch(world, browser)
        rehearse(world, browser)
    finally:
        for finding in dict.fromkeys(findings):
            say(f"{engine}: {finding}")
    assert not findings, "the client caused findings"
    search_logs(world)
    say(f"{engine}: passed")


def develop(stack):
    """Keep an instance running and show the client from Vite."""

    def report(kind, detail):
        # A desktop Chromium also contacts Google on its own. The gateway refuses.
        if kind != CONNECTION:
            say(f"{kind}: {detail}")

    say("Starting an instance for development")
    world = start(stack, report, develop=True)
    driver = stack.enter_context(sync_playwright())
    browser = driver.chromium.launch(
        executable_path="/usr/bin/chromium",
        headless=not (os.getenv("DISPLAY") or os.getenv("WAYLAND_DISPLAY")),
    )
    seed(world, browser)
    page = new_context(world, browser).new_page()
    page.goto(FEDIS)
    sign_in(page, world.people["alex"])
    page.goto(FEDIS)
    say(f"Signed in as Alex at {FEDIS} through the proxy {world.proxy}")
    say("Close the page or press Ctrl+C to remove the instance")
    page.wait_for_event("close", timeout=0)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("image")
    parser.add_argument("engine", nargs="?", choices=ENGINES)
    parser.add_argument("--dev", action="store_true", help="keep running with Vite")
    options = parser.parse_args()
    if not __debug__ or os.getenv("DEBUG") or os.getenv("PWDEBUG"):
        sys.exit("Run with assertions enabled and debugging disabled")
    for image in (options.image,) if options.dev else (options.image, BROWSERS):
        # Show the progress of a long first download.
        if subprocess.run(
            ["docker", "image", "inspect", image], check=False, capture_output=True
        ).returncode:
            subprocess.run(["docker", "pull", image], check=True)
    for number in admin.STOPS:
        signal.signal(number, signal.default_int_handler)
    steps = (
        [develop]
        if options.dev
        else [
            lambda stack, engine=engine: run_engine(stack, engine)
            for engine in ([options.engine] if options.engine else ENGINES)
        ]
    )
    shared = tempfile.gettempdir()
    for step in steps:
        with ExitStack() as stack:
            # Certificates and browser profiles end up in here as well.
            work = stack.enter_context(tempfile.TemporaryDirectory(dir=shared))
            tempfile.tempdir = os.environ["TMPDIR"] = work
            stack.callback(admin.sweep)
            try:
                step(stack)
            finally:
                # Another signal must not stop the cleanup.
                for number in admin.STOPS:
                    signal.signal(number, signal.SIG_IGN)
        for number in admin.STOPS:
            signal.signal(number, signal.default_int_handler)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        say("Interrupted")
        sys.exit(130)
    except Exception as error:  # noqa: BLE001 - redact every failure
        # The first line names the problem. The rest can quote a page or a request.
        say(f"{type(error).__name__}: {(str(error).splitlines() or [''])[0]}")
        for frame in traceback.extract_tb(error.__traceback__):
            if Path(frame.filename).parent == Path(__file__).parent:
                say(f"  {Path(frame.filename).name}:{frame.lineno} {frame.name}")
        sys.exit(1)

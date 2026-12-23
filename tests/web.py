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
# The lockfile of the client pins it.
AXE = WEB / "node_modules/axe-core/axe.min.js"
VERSION = importlib.metadata.version("playwright")
BROWSERS = f"mcr.microsoft.com/playwright/python:v{VERSION}-noble"
# Paths of Vite's own modules. None of them is an address of Fedis.
MODULES = ("/src/", "/node_modules/", "/@vite/", "/@fs/", "/@id/")
REQUEST = "request to another origin"
# Seen by the gateway. It notices what a page event cannot show.
CONNECTION = "connection to another origin"
AUDIENCES = ("public", "unlisted", "private", "direct")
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
INSPECT = """async () => {
    const controls = [...document.querySelectorAll("a, button, input, select")]
        .filter(node => node.checkVisibility());
    const name = node => `${node.localName} ${node.textContent.trim()}`;
    const small = controls
        .filter(node => node.matches("nav > a, button, select"))
        .filter(node => Math.min(node.offsetWidth, node.offsetHeight) < 44)
        .map(node => `small ${name(node)}`);
    // The page does not grow with a bar that is too wide.
    const outside = controls.filter(node => {
        const {left, right} = node.getBoundingClientRect();
        return left < 0 || right > innerWidth;
    }).map(node => `outside ${name(node)}`);
    const cut = controls.filter(node => node.matches("nav > a"))
        .filter(node => node.scrollWidth > node.offsetWidth)
        .map(node => `cut ${name(node)}`);
    const wide = document.scrollingElement.scrollWidth > innerWidth;
    const {violations} = await axe.run({preload: false, resultTypes: ["violations"]});
    return [...small, ...outside, ...cut, ...(wide ? ["scrolls sideways"] : []),
        ...violations.map(({id, nodes}) => `${id} at ${nodes[0].target}`)];
}"""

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
            key=None,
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


def add_security_key(page, cdp, person):
    """Confirm the password with a key that knows nobody by itself."""
    key = connect_key(cdp)
    post(page, "/password", {"action": "stage", "password": person.password}, 204)
    options = post(page, "/passkeys", {"action": "register_key"})["publicKey"]
    # Chromium refuses this wish next to a verification that is only preferred.
    del options["extensions"]["credentialProtectionPolicy"]
    for ceremony, status in ((CREATE, 200), (GET, 204)):
        credential = page.evaluate(ceremony, options)
        finish = {"action": "finish", "credential": credential}
        answer = post(page, "/passkeys", finish, status)
        options = status == 200 and answer["publicKey"]
    (person.key,) = cdp.send("WebAuthn.getCredentials", key)["credentials"]
    hide(person.key["privateKey"])
    cdp.send("WebAuthn.removeVirtualAuthenticator", key)


def connect_key(cdp, credential=None):
    options = {
        "protocol": "ctap2",
        "transport": "usb",
        "automaticPresenceSimulation": True,
    }
    key = cdp.send("WebAuthn.addVirtualAuthenticator", {"options": options})
    if credential:
        cdp.send("WebAuthn.addCredential", key | {"credential": credential})
    return key


def use_passkey(page):
    options = post(page, "/passkeys", {"action": "login"})["publicKey"]
    credential = page.evaluate(GET, options)
    post(page, "/passkeys", {"action": "finish", "credential": credential}, 204)


def press(page, name):
    page.get_by_role("button", name=name, exact=True).press("Enter")


def enter_password(page, email, password):
    form = page.get_by_role("form", name="Sign in")
    expect(form).to_be_visible()
    if form.get_by_role("button", name="Use a password instead").is_visible():
        press(form, "Use a password instead")
        expect(form.get_by_label("Email address")).to_be_focused()
    form.get_by_label("Email address").fill(email)
    form.get_by_label("Password").fill(password)
    form.get_by_label("Password").press("Enter")


def enter_code(page, code):
    field = page.get_by_label("Code from your authenticator app")
    expect(field).to_be_focused()
    # Apps show the digits in two groups.
    field.fill(f"{code[:3]} {code[3:]}")
    field.press("Enter")


def sign_in(page, person):
    """Sign in with a passkey where the page has one, else with password and code."""
    if person.passkey:
        cdp, authenticator = admin.virtual_passkeys(page)
        cdp.send(
            "WebAuthn.addCredential", authenticator | {"credential": person.passkey}
        )
        press(page, "Sign in with a passkey")
    else:
        enter_password(page, person.email, person.password)
        enter_code(page, one_time_code(person))
    signed_in(page)


def signed_in(page):
    """Wait until another page has taken the place of the sign-in."""
    expect(page.get_by_role("form", name="Sign in")).to_have_count(0)
    page.get_by_role("button", name="You").or_(
        page.get_by_role("navigation").get_by_role("button", name="@")
    ).wait_for()
    hidden.update(cookie["value"] for cookie in page.context.cookies())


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
        if person.profile == "alex":
            add_security_key(page, cdp, person)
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


def at(page, path, title):
    """Expect one page with its address, its window title and its heading."""
    expect(page).to_have_url(FEDIS + path)
    expect(page).to_have_title(title if title == "Fedis" else f"{title} · Fedis")
    column = page.locator("#detail" if path.startswith("/@") else "#list")
    heading = column.get_by_role("heading", level=1)
    expect(heading).to_have_text(title)
    expect(heading).to_be_visible()
    return heading


def inspect(page):
    """Check what is on screen against WCAG 2.2 in each layout and color scheme."""
    size = page.viewport_size
    page.evaluate(AXE.read_text())
    # A phone, a window of 1280 px at 200% zoom and the two columns.
    for width, height in ((320, 568), (640, 360), (1280, 720)):
        page.set_viewport_size({"width": width, "height": height})
        for scheme in ("light", "dark"):
            page.emulate_media(color_scheme=scheme, reduced_motion="reduce")
            for direction in ("ltr", "rtl"):
                page.evaluate("dir => { document.dir = dir; }", direction)
                found = page.evaluate(INSPECT)
                path = urlsplit(page.url).path
                assert not found, f"{path} {width} {scheme} {direction}: {found}"
    page.evaluate("() => { document.dir = ''; }")
    page.emulate_media(color_scheme="null", reduced_motion="null")
    page.set_viewport_size(size)


def walk(context, kept):
    """Move between pages. Only without the Navigation API does each one load."""
    page = context.new_page()
    page.goto(FEDIS + "/home")
    at(page, "/home", "Home")
    assert page.evaluate("'navigation' in window") == kept
    page.evaluate("() => { window.kept = true; }")

    page.get_by_role("link", name="Search").press("Enter")
    heading = at(page, "/search", "Search")
    assert page.evaluate("window.kept === true") == kept
    if kept:
        expect(heading).to_be_focused()
    page.get_by_role("link", name="Inbox").click()
    at(page, "/notifications", "Inbox")
    expect(page.locator("nav [aria-current]")).to_have_text("Inbox")
    page.go_back()
    at(page, "/search", "Search")
    page.go_back()
    at(page, "/home", "Home")
    page.go_forward()
    at(page, "/search", "Search")
    for gesture in ({"modifiers": ["ControlOrMeta"]}, {"button": "middle"}):
        with context.expect_page() as opened:
            page.get_by_role("link", name="Write").click(**gesture)
        at(opened.value, "/publish", "Write")
        opened.value.close()
    at(page, "/search", "Search")
    page.keyboard.press("g")
    page.keyboard.press("h")
    at(page, "/home", "Home")
    page.goto(FEDIS + "/settings/nowhere")
    at(page, "/settings/nowhere", "There is no page here")
    page.get_by_role("link", name="Go to the start page").click()
    at(page, "/", "Home")
    # The server owns every other address.
    page.evaluate("location.assign('/signup')")
    page.wait_for_url(FEDIS + "/signup")
    page.close()


def open_beside(page):
    """Open a profile next to a list that keeps its place."""
    page.goto(FEDIS + "/settings")
    at(page, "/settings", "Settings")
    page.set_viewport_size({"width": 1280, "height": 300})
    page.evaluate("scrollTo(0, 100)")
    you = page.get_by_role("button", name="@sam")
    you.press("Enter")
    page.get_by_role("link", name="Profile").press("Enter")
    place = "[scrollY, document.querySelector('#list').checkVisibility()]"
    expect(at(page, "/@sam", "@sam")).to_be_focused()
    assert page.evaluate(place) == [100, True]
    page.go_back()
    at(page, "/settings", "Settings")
    expect(page.locator("#detail")).to_have_count(0)
    expect(you).to_be_focused()
    assert page.evaluate(place) == [100, True]
    page.go_forward()
    expect(at(page, "/@sam", "@sam")).to_be_focused()
    assert page.evaluate(place) == [100, True]
    moving = "getComputedStyle(document.querySelector('#detail')).animationName"
    assert page.evaluate(moving) != "none"
    page.emulate_media(reduced_motion="reduce")
    assert page.evaluate(moving) == "none"
    page.emulate_media(reduced_motion="null")
    page.reload()
    at(page, "/@sam", "@sam")
    expect(page.locator("#list h1")).to_have_text("Settings")
    # With space for one column the detail covers the list.
    page.set_viewport_size({"width": 390, "height": 300})
    expect(page.locator("#list")).to_be_hidden()
    page.go_back()
    at(page, "/settings", "Settings")
    expect(page.locator("#detail")).to_have_count(0)
    page.evaluate("scrollTo(0, 60)")
    # WebKit needs a moment to remember the position. People take longer.
    page.wait_for_timeout(400)
    you.press("Enter")
    page.get_by_role("link", name="Profile").press("Enter")
    expect(at(page, "/@sam", "@sam")).to_be_focused()
    assert page.evaluate("scrollY") == 0
    page.go_back()
    at(page, "/settings", "Settings")
    for _ in range(50):
        # wait_for_function would need eval, which the policy forbids.
        if page.evaluate("scrollY") == 60:
            break
        page.wait_for_timeout(100)
    assert page.evaluate("scrollY") == 60
    page.set_viewport_size({"width": 1280, "height": 720})
    # Without a list the detail takes the first column.
    page.goto(FEDIS + "/@sam/42")
    at(page, "/@sam/42", "@sam")
    expect(page.locator("#list")).to_have_count(0)


def use_parts(page):
    """Operate every shared part by keyboard and check what it exposes."""
    page.goto(FEDIS + "/settings")
    heading = at(page, "/settings", "Settings")
    expect(page.locator("body")).to_match_aria_snapshot("""
        - link "Skip to the page"
        - navigation "Main":
          - link "Home"
          - link "Search"
          - link "Inbox"
          - link "Lists"
          - link "Write"
          - button "@sam"
        - main:
          - region "Settings":
            - heading "Settings" [level=1]
            - combobox "Language"
            - combobox "Colors"
            - checkbox "Single-key shortcuts" [checked]
        - status
    """)
    inspect(page)

    you = page.get_by_role("button", name="@sam")
    menu = page.get_by_role("group", name="You")
    you.press("Enter")
    expect(menu).to_be_visible()
    inspect(page)
    page.keyboard.press("Tab")
    expect(menu.get_by_role("link", name="Profile")).to_be_focused()
    page.keyboard.press("Escape")
    expect(menu).to_be_hidden()
    expect(you).to_be_focused()

    dialog = page.get_by_role("dialog", name="Keyboard shortcuts")
    # It leaves the page a moment after it has closed.
    gone = page.locator("dialog")
    you.press("Enter")
    menu.get_by_role("button", name="Keyboard shortcuts").press("Enter")
    expect(dialog).to_be_visible()
    inspect(page)
    page.keyboard.press("n")
    page.keyboard.press("Escape")
    expect(gone).to_have_count(0)
    expect(you).to_be_focused()
    page.keyboard.press("?")
    dialog.get_by_role("button", name="Close").press("Enter")
    expect(gone).to_have_count(0)

    language = page.get_by_role("combobox", name=re.compile("Language|Sprache"))
    notice = page.get_by_role("status")
    language.press("D")
    expect(notice).to_have_text("Fedis spricht jetzt Deutsch.")
    expect(page.locator("html")).to_have_attribute("lang", "de")
    inspect(page)
    # A letter in a field is no shortcut.
    language.press("u")
    expect(language).to_have_value("de")
    page.get_by_role("button", name="Rückgängig").press("Enter")
    expect(notice).to_be_empty()
    expect(heading).to_have_text("Settings")
    language.select_option("de")
    expect(heading).to_have_text("Einstellungen")
    heading.press("u")
    expect(heading).to_have_text("Settings")

    page.get_by_role("combobox", name="Colors").press("D")
    page.get_by_role("checkbox").press("Space")
    page.reload()
    at(page, "/settings", "Settings")
    expect(page.locator("html")).to_have_css("color-scheme", "dark")
    expect(page.get_by_role("checkbox")).not_to_be_checked()
    page.keyboard.press("n")
    page.keyboard.press("?")
    at(page, "/settings", "Settings")
    expect(gone).to_have_count(0)
    page.get_by_role("checkbox").press("Space")
    page.get_by_role("combobox", name="Colors").press("S")

    page.keyboard.press("Tab")
    page.reload()
    at(page, "/settings", "Settings")
    page.get_by_role("link", name="Skip to the page").press("Enter")
    expect(page.get_by_role("main")).to_be_focused()


def lose_connection(page):
    """Fail to load the code of a page or the profile. Both can be repeated."""
    for path in ("/assets/Settings-*.js", "/browser"):
        page.route(FEDIS + path, lambda route: route.abort())
        page.goto(FEDIS + "/settings")
        heading = page.get_by_role("heading", level=1)
        expect(heading).to_have_text("This page didn't load")
        inspect(page)
        page.unroute(FEDIS + path)
        page.get_by_role("button", name="Try again").press("Enter")
        at(page, "/settings", "Settings")


def explore(page):
    """Visit the shell as a member with one profile."""
    # WebKit would take a file it has seen from memory.
    lose_connection(page)
    use_parts(page)
    open_beside(page)
    for path, title in (
        ("/", "Home"),
        ("/settings/nowhere", "There is no page here"),
    ):
        page.goto(FEDIS + path)
        at(page, path, title)
        inspect(page)
    walk(page.context, kept=True)
    page.context.add_init_script("delete window.navigation")
    walk(page.context, kept=False)


def knock(world, page):
    """Look around as a visitor. Nothing of it starts a session."""
    sessions = "SELECT count(*) FROM fedis.browser_sessions"
    before = world.sql(sessions)
    page.goto(FEDIS)
    at(page, "/", "one.test")
    inspect(page)
    link = page.get_by_role("link", name="Create an account")
    expect(link).to_have_count(0)
    world.sql("UPDATE fedis.instance SET public_signup=true")
    page.reload()
    expect(link).to_have_attribute("href", "/signup")
    world.sql("UPDATE fedis.instance SET public_signup=false")
    call(page, "POST", "/browser", {"action": "open"}, status=204)
    page.goto(FEDIS + "/home")
    at(page, "/home", "Sign in")
    inspect(page)
    assert world.sql(sessions) == before and not page.context.cookies()


def stumble(page, person):
    """Meet everything that can go wrong before the sign-in succeeds."""
    form = page.get_by_role("form", name="Sign in")
    alert = form.get_by_role("alert")
    if person.passkey:
        cdp, authenticator = admin.virtual_passkeys(page)
        waiting = "WebAuthn.setAutomaticPresenceSimulation"
        cdp.send(waiting, authenticator | {"enabled": False})
        press(form, "Sign in with a passkey")
        # The prompt stays open until the person takes the password instead.
        expect(form.get_by_role("status")).to_be_visible()
        press(form, "Use a password instead")
        expect(form.get_by_label("Email address")).to_be_focused()
        expect(form.get_by_role("status")).to_have_count(0)
        expect(alert).to_have_count(0)
        cdp.send(waiting, authenticator | {"enabled": True})
        press(form, "Use a passkey instead")
    if form.get_by_role("button", name="Sign in with a passkey").is_visible():
        # The authenticator is empty. Firefox distrusts the certificate.
        press(form, "Sign in with a passkey")
        expect(alert).to_have_text("No passkey was used. Try again or use a password.")
        inspect(page)
    for _ in range(8):
        enter_password(page, "nobody@one.test", "synthetic password")
        expect(alert).to_contain_text("This email address and password don't match.")
        expect(form.get_by_label("Password")).to_be_focused()
        expect(form.get_by_label("Password")).to_have_attribute("aria-invalid", "true")
    inspect(page)
    enter_password(page, "nobody@one.test", "synthetic password")
    expect(alert).to_contain_text("That was a lot in one minute.")

    enter_password(page, person.email, person.password)
    enter_code(page, "000000" if one_time_code(person) != "000000" else "000001")
    expect(alert).to_contain_text("This code doesn't work.")
    inspect(page)
    press(form, "Back")
    enter_password(page, person.email, person.password)
    code = one_time_code(person)
    # This tab still waits for its first answer when it hears of the sign-in.
    late, held = page.context.new_page(), []
    late.route(FEDIS + "/browser", held.append, times=1)
    late.goto(FEDIS + "/home")
    enter_code(page, code)
    signed_in(page)
    held[0].fulfill(status=204)
    at(late, "/home", "Choose a profile")
    late.close()
    return code


def choose(world, page, other):
    """Choose a profile once. Afterwards each tab keeps its own."""
    you = page.get_by_role("navigation").get_by_role("button")
    theirs = other.get_by_role("navigation").get_by_role("button")
    at(page, "/home", "Choose a profile")
    at(other, "/search", "Choose a profile")
    inspect(page)
    page.reload()
    at(page, "/home", "Choose a profile")
    other.goto(FEDIS + "/settings")
    at(other, "/settings", "Choose a profile")
    page.get_by_role("main").get_by_role("button", name="@alex").press("Enter")
    expect(at(page, "/home", "Home")).to_be_focused()
    expect(page.get_by_role("status")).to_have_text("You now act for @alex.")
    other.get_by_role("main").get_by_role("button", name="@team").press("Enter")
    at(other, "/settings", "Settings")

    for profile in ("alex", "team"):
        theirs.press("Enter")
        menu = other.get_by_role("group", name="Act for")
        inspect(other)
        menu.get_by_role("button", name="@" + profile).press("Enter")
        expect(theirs).to_have_text("@" + profile)
        expect(at(other, "/settings", "Settings")).to_be_focused()
        notice = other.get_by_role("status")
        expect(notice).to_have_text(f"You now act for @{profile}.")
    for tab, button, profile in ((page, you, "@alex"), (other, theirs, "@team")):
        expect(button).to_have_text(profile)
        tab.reload()
        expect(button).to_have_text(profile)
    # The phone shows it as well, however long it is. German has longer words.
    page.set_viewport_size({"width": 320, "height": 568})
    expect(you).to_have_text("@alex")
    world.sql("UPDATE fedis.accounts SET username=repeat('w',30) WHERE username='alex'")
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.reload()
    at(page, "/home", "Start")
    expect(you).to_have_text("@" + "w" * 30)
    inspect(page)
    page.evaluate("localStorage.removeItem('fedis-language')")
    world.sql("UPDATE fedis.accounts SET username='alex' WHERE username=repeat('w',30)")
    page.set_viewport_size({"width": 1280, "height": 720})
    page.reload()
    expect(you).to_have_text("@alex")


def sign_out(page):
    page.get_by_role("navigation").get_by_role("button").first.press("Enter")
    press(page, "Sign out")
    expect(at(page, "/", "one.test")).to_be_visible()


def leave(page, other):
    """Sign out in one tab. No tab and no step back shows a profile."""
    # There each step loads a page.
    other.add_init_script("delete window.navigation")
    for tab in (page, other):
        tab.goto(FEDIS + "/home")
        tab.get_by_role("link", name="Search").click()
        at(tab, "/search", "Search")
    sign_out(other)
    at(page, "/search", "Sign in")
    expect(page.get_by_role("main")).to_contain_text("You're signed out.")
    other.go_back()
    at(other, "/search", "Sign in")
    for tab in (page, other):
        tab.go_back()
        for _ in range(2):
            at(tab, "/home", "Sign in")
            expect(tab.get_by_role("button", name="You")).to_be_visible()
            expect(tab.locator("body")).not_to_contain_text("@")
            tab.reload()


def rehearse(world, browser):
    """Visit, sign in, act for two profiles and leave this browser."""
    context = new_context(world, browser)
    page = context.new_page()
    knock(world, page)
    public = {post for post in world.posts if post[1] in ("public", "unlisted")}
    assert readable(world, page) == public

    alex, sam = world.people["alex"], world.people["sam"]
    # A tab of the visitor learns of the sign-in by itself.
    other = context.new_page()
    other.goto(FEDIS + "/search")
    at(other, "/search", "Sign in")
    code = stumble(page, alex)
    choose(world, page, other)
    choice = act(page)
    assert "access_token" not in choice and len(choice["profiles"]) == 2
    own = act(page, membership(choice, "alex"))["access_token"]
    team = act(other, membership(choice, "team"))["access_token"]
    assert readable(world, page, own) == set(world.posts)
    assert readable(world, other, team) == public
    assert home(page, own) == {
        number for post, number in world.posts.items() if post[0] != "team"
    }

    leave(page, other)
    call(page, "POST", "/browser", {"action": "open"}, status=204)
    for ended in (own, team):
        call(page, "GET", "/api/v1/timelines/home", status=401, bearer=ended)
    enter_password(page, alex.email, alex.password)
    enter_code(page, code)
    expect(page.get_by_role("alert")).to_contain_text("Each one works only once")
    if alex.key:
        cdp = context.new_cdp_session(page)
        cdp.send("WebAuthn.enable")
        connect_key(cdp, alex.key)
        press(page, "Use a security key instead")
        signed_in(page)
        at(page, "/home", "Choose a profile")
    context.close()

    reader = new_context(world, browser)
    follower = reader.new_page()
    follower.goto(FEDIS)
    sign_in(follower, sam)
    # Sam has one profile and need not choose.
    at(follower, "/", "Home")
    bearer = act(follower)["access_token"]
    assert home(follower, bearer) == set(world.posts.values())
    explore(follower)
    lock_out(world, follower, sam)
    reader.close()


def lock_out(world, page, person):
    """Disable a login. The page says no more than for a wrong password."""
    page.goto(FEDIS + "/home")
    at(page, "/home", "Home")
    world.sql(
        f"SELECT fedis.disable_user(id) FROM fedis.users WHERE email='{person.email}'"
    )
    page.reload()
    at(page, "/home", "Sign in")
    expect(page.get_by_role("main")).to_contain_text("You're signed out.")
    if person.passkey:
        press(page, "Sign in with a passkey")
        alert = page.get_by_role("alert")
        expect(alert).to_contain_text("This passkey doesn't work here.")
    enter_password(page, person.email, person.password)
    alert = page.get_by_role("alert")
    expect(alert).to_contain_text("This email address and password don't match.")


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
                person.passkey = person.key = None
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
    page.get_by_role("main").get_by_role("button", name="@alex").click()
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
    if not AXE.exists():
        sys.exit("Install the client's packages with npm --prefix web ci")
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

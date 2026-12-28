"""Web client rehearsal. Run with uv run --with playwright tests/web.py IMAGE [ENGINE] [--story | --dev]."""

import argparse
import base64
import hashlib
import hmac
import http.client
import http.server
import importlib.metadata
import io
import json
import os
import re
import secrets
import signal
import socket
import socketserver
import struct
import subprocess
import sys
import tempfile
import threading
import time
import traceback
import wave
import zlib
from contextlib import ExitStack, contextmanager, suppress
from functools import partial
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import parse_qs, urlencode, urlsplit

import admin
import case_drill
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
# Chromium itself asks Google about the fields of a form. A page that did so would
# still be reported for its request.
AUTOFILL = "content-autofill.googleapis.com:443"
AUDIENCES = ("public", "unlisted", "private", "direct")
# Where the browsers' container finds the gateway.
PORT = 8080
# It has the same path in there.
DRIVER = Path(playwright.__file__).parent / "driver"
CONTROLLED = "() => !!navigator.serviceWorker.controller"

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
    // A list first returns to its post. axe would undo that afterwards.
    for (let n = 0; n < 2; n++) await new Promise(requestAnimationFrame);
    // A menu that is still fading in has too little contrast.
    await Promise.allSettled(document.getAnimations().map(({finished}) => finished));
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
    const cut = controls.filter(node => node.matches("nav > :is(a, button)"))
        .filter(node => node.scrollWidth > node.offsetWidth)
        .map(node => `cut ${name(node)}`);
    const wide = document.scrollingElement.scrollWidth > innerWidth;
    const {violations} = await axe.run({preload: false, resultTypes: ["violations"]});
    return [...small, ...outside, ...cut, ...(wide ? ["scrolls sideways"] : []),
        ...violations.map(({id, nodes}) => `${id} at ${nodes[0].target}`)];
}"""

UPLOAD = """async ([data, type, description, bearer]) => {
    const body = new FormData();
    body.append("file", new Blob([Uint8Array.fromBase64(data)], {type}));
    if (description) body.append("description", description);
    const headers = {Authorization: `Bearer ${bearer}`};
    const {id} = await (await fetch("/api/v2/media", {method: "POST", body, headers})).json();
    for (;;) {
        const {status} = await fetch(`/api/v1/media/${id}`, {headers});
        if (status !== 206) return [status, id];
        await new Promise(done => setTimeout(done, 200));
    }
}"""
# Everything a post may turn into, and whatever ran or loaded because of it.
ANATOMY = """() => {
    const allowed = "p div br ul ol li blockquote pre code em strong del a bdi small".split(" ");
    const text = document.querySelector("article h2 ~ div, article header ~ div");
    const nodes = [...text.querySelectorAll("*")];
    let deepest = 0;
    for (let node of nodes) {
        let depth = 0;
        // Only these take width away from what is inside.
        for (; node !== text; node = node.parentElement)
            depth += node.matches("blockquote, ul, ol");
        deepest = Math.max(deepest, depth);
    }
    return {
        foreign: nodes.filter(node => !allowed.includes(node.localName)
            || node.getAttributeNames().some(name => name !== "href"))
            .map(node => node.outerHTML.slice(0, 80)),
        links: [...text.querySelectorAll("a")]
            .map(node => [node.getAttribute("href"), node.textContent]),
        ran: window.ran ?? null,
        deepest,
        length: text.textContent.length,
    };
}"""
# The container has no sound device. Firefox would call every sound broken.
SILENCE = """HTMLMediaElement.prototype.play = async function () {
    this.dataset.played = "";
}"""
# Whether an address of a file in memory still leads to an image.
ALIVE = """src => new Promise(done => {
    const image = new Image();
    image.onload = () => done(true);
    image.onerror = () => done(false);
    image.src = src;
})"""
# The first post on screen and its distance from the upper edge
PLACE = """pane => {
    const node = [...document.querySelectorAll(`${pane ?? "#list"} [data-id]`)]
        .find(node => node.getBoundingClientRect().bottom > 0);
    return node && [node.dataset.id, node.getBoundingClientRect().top];
}"""
# Scroll the pane with the detail or the window that shows it.
SCROLL = """top => {
    const pane = document.querySelector("#detail");
    const own = getComputedStyle(pane).overflowY === "auto";
    (own ? pane : document.scrollingElement).scrollTop = top;
}"""
# The post with the focus, its neighbors and whether something covers its beginning
# or its end. A post that is higher than the space for it needs no visible end.
FOCUSED = """() => {
    const post = document.activeElement;
    if (!post.matches("[data-id] > article")) return null;
    const posts = [...post.closest("#list, #detail")
        .querySelectorAll("[data-id] > article")];
    const [before, id, after] = [-1, 0, 1]
        .map(step => posts[posts.indexOf(post) + step]?.parentElement.dataset.id);
    const {left, right, top, bottom} = post.getBoundingClientRect();
    const covered = y => [left + 14, right - 14]
        .some(x => !post.contains(document.elementFromPoint(x, y)));
    const hidden = [covered(top + 2) || covered(top + 30),
        bottom - top < innerHeight - 140 && covered(bottom - 2)];
    return {before, id, after, hidden, pane: post.closest("section").id};
}"""
# The first post whose beginning is on screen
BEGINS = """() => [...document.querySelectorAll("#list [data-id] > article")]
    .filter(post => post.getBoundingClientRect().top < innerHeight)
    .find(post => post.getBoundingClientRect().top >= 0)?.parentElement.dataset.id"""
# How many timers a page starts while nobody does anything
IDLE = """() => new Promise(done => {
    const real = window.setTimeout;
    let count = 0;
    window.setTimeout = (...rest) => { count += 1; return real(...rest); };
    real(() => { window.setTimeout = real; done(count); }, 900);
})"""
# How far the page moved by itself, and when the first post arrived
OBSERVE = """window.shifted = 0;
if (PerformanceObserver.supportedEntryTypes.includes("layout-shift"))
    new PerformanceObserver(list => {
        for (const entry of list.getEntries()) window.shifted += entry.value;
    }).observe({type: "layout-shift", buffered: true});
(function look() {
    if (document.querySelector("article")) window.first = performance.now();
    else requestAnimationFrame(look);
})();"""
# The longest time until a tap or key has changed the screen, in milliseconds
ANSWERS = """window.slowest = 0;
new PerformanceObserver(list => {
    for (const {interactionId, duration} of list.getEntries())
        if (interactionId) window.slowest = Math.max(window.slowest, duration);
}).observe({type: "event", durationThreshold: 16});"""
# Answer the next key late
DAWDLE = """() => addEventListener("keydown", () => {
    for (const end = performance.now() + 300; performance.now() < end;);
}, {once: true})"""
# What has the focus must be marked, on screen and not covered.
MARKED = """() => {
    const node = document.activeElement;
    if (node === document.body) return null;
    const {left, right, top, bottom} = node.getBoundingClientRect();
    const [x, y] = [(left + right) / 2, (top + bottom) / 2];
    const seen = [[x, y], [left + 4, top + 4], [right - 4, bottom - 4]]
        .some(([x, y]) => node.contains(document.elementFromPoint(x, y)));
    const marked = getComputedStyle(node).outlineStyle !== "none";
    return seen && marked ? null : `${node.localName} ${node.textContent.trim()}`;
}"""
# A connection of our own. The client can neither close it nor keep it open.
WIRE = """([address, bearer]) => new Promise((done, failed) => {
    const wire = new WebSocket(address, bearer);
    window.cut = new Promise(ended => { wire.onclose = ({code}) => ended(code); });
    wire.onopen = done;
    wire.onerror = failed;
})"""
# The limit for that in docs/web-client.md#budgets
# Fedis publishes the next post, but the page never learns of it.
LOSE = """() => {
    const real = window.fetch;
    window.fetch = async (...request) => {
        const answer = await real(...request);
        if (request[0] !== "/api/v1/statuses") return answer;
        window.fetch = real;
        throw new TypeError("The answer is lost");
    };
}"""
# The same for the next request with an image. WebKit shows no route what is in it.
LOSE_IMAGE = """() => {
    const { send } = XMLHttpRequest.prototype;
    XMLHttpRequest.prototype.send = function (body) {
        XMLHttpRequest.prototype.send = send;
        this.onload = this.onerror;
        send.call(this, body);
    };
}"""
# The next post never leaves the page. Only the client can end the request.
HANG = """() => {
    const real = window.fetch;
    window.fetch = (path, options) => {
        if (path !== "/api/v1/statuses") return real(path, options);
        window.fetch = real;
        const { signal } = options;
        return new Promise((_, end) =>
            signal.addEventListener("abort", () => end(signal.reason)));
    };
}"""
# An hour passes for the unanswered attempt of this tab.
AGE = """() => {
    const drafts = JSON.parse(sessionStorage.getItem("fedis-drafts"));
    for (const { sent } of Object.values(drafts)) if (sent) sent.since -= 3600000;
    sessionStorage.setItem("fedis-drafts", JSON.stringify(drafts));
}"""
UPLOADS = "**/api/v2/media"
# A photo, red on the left and blue on the right
PHOTO = """async () => {
    const canvas = document.createElement("canvas");
    [canvas.width, canvas.height] = [8000, 6000];
    const context = canvas.getContext("2d");
    context.fillStyle = "#d02020";
    context.fillRect(0, 0, 4000, 6000);
    context.fillStyle = "#2020d0";
    context.fillRect(4000, 0, 4000, 6000);
    context.fillStyle = "#ffffff20";
    for (let n = 0; n < 3000; n++)
        context.fillRect((n * 1237) % 8000, (n * 733) % 6000, 90, 40);
    const blob = await new Promise(done => canvas.toBlob(done, "image/jpeg", 0.9));
    canvas.width = 0;
    return new Uint8Array(await blob.arrayBuffer()).toBase64();
}"""
WEBP = "UklGRkYAAABXRUJQVlA4IDoAAABwAwCdASpAADAAPxGIvlisKKajoqgBgCIJaQDR+Ad7tTT4QQAA/uLgvGE0k6O14bEXN2OypJh7oAAA"
AVIF = (
    "AAAAIGZ0eXBhdmlmAAAAAGF2aWZtaWYxbWlhZk1BMUIAAADrbWV0YQAAAAAAAAAhaGRscgAAAAAAAAAA"
    "cGljdAAAAAAAAAAAAAAAAAAAAAAOcGl0bQAAAAAAAQAAAB5pbG9jAAAAAEQAAAEAAQAAAAEAAAETAAAA"
    "JgAAAChpaW5mAAAAAAABAAAAGmluZmUCAAAAAAEAAGF2MDFDb2xvcgAAAABqaXBycAAAAEtpcGNvAAAA"
    "FGlzcGUAAAAAAAAAQAAAADAAAAAQcGl4aQAAAAADCAgIAAAADGF2MUOBAAwAAAAAE2NvbHJuY2x4AAEA"
    "DQAGgAAAABdpcG1hAAAAAAAAAAEAAQQBAoMEAAAALm1kYXQSAAoJGBV/vbICGg0IMhccR4eF3cAALAAA"
    "AJe/PZDqx6eRh3n26w=="
)
# Keep whatever the page uploads and what somebody has chosen last.
RECORD = """
    window.uploads = [];
    addEventListener("change", ({target}) => {
        if (target.files?.length) window.chosen = target.files[0];
    }, true);
    const send = XMLHttpRequest.prototype.send;
    XMLHttpRequest.prototype.send = function (body) {
        const file = body instanceof FormData && body.get("file");
        if (file) window.uploads.push(file);
        return send.call(this, body);
    };
"""
AGAIN = """() => {
    const input = document.querySelector("main input[type=file]");
    const files = new DataTransfer();
    for (let n = 0; n < 4; n++)
        files.items.add(new File([chosen], `IMG ${n}.jpg`, {type: chosen.type}));
    input.files = files.files;
    input.dispatchEvent(new Event("change", {bubbles: true}));
}"""
UPLOADED = """() => Promise.all(uploads.map(async file => {
    const data = new Uint8Array(await file.arrayBuffer()).toBase64();
    const {width = 0, height = 0} = await createImageBitmap(file).catch(() => ({}));
    return [file.name, file.type, data, width, height];
}))"""
# The color near the upper edge, near the lower one and in the first corner
PIXELS = """async ([path, bearer]) => {
    const headers = {Authorization: `Bearer ${bearer}`};
    const image = await createImageBitmap(await (await fetch(path, {headers})).blob());
    const {width, height} = image;
    const canvas = document.createElement("canvas");
    [canvas.width, canvas.height] = [width, height];
    const context = canvas.getContext("2d");
    context.drawImage(image, 0, 0);
    return [[width / 2, height * 0.02], [width / 2, height * 0.98], [0, 0]].map(
        ([x, y]) => [...context.getImageData(x, y, 1, 1).data]);
}"""
PICTURE = """async () => {
    const canvas = document.createElement("canvas");
    canvas.width = canvas.height = 9;
    canvas.getContext("2d").fillRect(0, 0, 9, 9);
    return new Promise(done => canvas.toBlob(done));
}"""
# The next click copies a picture. Browsers allow that only after a click.
COPY = f"""() => new Promise((done, fail) => document.addEventListener("click", () =>
    navigator.clipboard.write([new ClipboardItem({{"image/png": ({PICTURE})()}})])
        .then(done, fail), {{once: true}}))"""
# Hand over a picture like another program does. Firefox ignores the content that
# a script gives to a paste.
HAND = f"""async kind => {{
    const data = new DataTransfer();
    const image = await ({PICTURE})();
    data.items.add(new File([image], "a.png", {{type: "image/png"}}));
    const options = {{bubbles: true, cancelable: true}};
    if (kind === "paste") {{
        data.setData("text/plain", "Cell");
        data.setData("text/html", "<b>Cell</b>");
        const event = new ClipboardEvent("paste", options);
        Object.defineProperty(event, "clipboardData", {{value: data}});
        document.querySelector("main textarea").dispatchEvent(event);
    }} else for (const type of ["dragover", "drop"])
        document.querySelector("main h1").dispatchEvent(
            new DragEvent(type, {{...options, dataTransfer: data}}));
}}"""
# What a browser may need beyond an open page while it prepares photos, in MiB
MEMORY = 450
ANSWER = 200
STORIES = 500
# The client drops what no page needs a second after an answer.
TIDY = 1500

# What the reading story looks for
WORDS = {
    "en": {
        "conversation": "Conversation",
        "home": "Home",
        "sign_in": "Sign in",
        "hidden": "This post is gone or not visible to you.",
        "passkey": "Sign in with a passkey",
        "instead": "Use a password instead",
        "email": "Email address",
        "password": "Password",
        "code": "Code from your authenticator app",
        "choose": "Choose a profile",
        "acting": "You now act for @team.",
        "limited": "Limited",
        "fresh": "Show 1 new post",
        "signed_out": "You're signed out.",
    },
    "de": {
        "conversation": "Unterhaltung",
        "open_conversation": "Unterhaltung ansehen",
        "home": "Start",
        "sign_in": "Anmelden",
        "hidden": "Dieser Beitrag ist weg oder für dich nicht sichtbar.",
        "passkey": "Mit Passkey anmelden",
        "instead": "Passwort verwenden",
        "email": "E-Mail-Adresse",
        "password": "Passwort",
        "code": "Code aus deiner Authenticator-App",
        "choose": "Wähl ein Profil",
        "acting": "Du handelst jetzt für @team.",
        "limited": "Begrenzt",
        "fresh": "1 neuen Beitrag zeigen",
        "signed_out": "Du bist abgemeldet.",
    },
}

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
            if self.path != AUTOFILL:
                self.server.report(CONNECTION, self.path)
            self.send_error(403)
            return
        if self.server.cut:
            self.close_connection = True
            return
        with socket.create_connection(
            (admin.HOST, self.server.instance), timeout=5
        ) as peer:
            self.server.peers.add(peer)
            try:
                self.send_response(200)
                self.end_headers()
                admin.tunnel(self.connection, peer)
            finally:
                self.server.peers.discard(peer)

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
    # Firefox asks for an icon on each page. Those of the server have and permit none.
    context.add_init_script("""addEventListener("securitypolicyviolation",
        event => event.blockedURI.endsWith("/favicon.ico") ||
            reportViolation(event.effectiveDirective, event.blockedURI), true)""")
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
    driver = DRIVER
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
    return container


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


def public_key():
    """The public half of a new P-256 key, as Fedis and browsers expect it"""
    command = ["openssl", "ecparam", "-name", "prime256v1", "-genkey", "-noout"]
    key = subprocess.run(command, check=True, capture_output=True).stdout
    command = ["openssl", "ec", "-pubout", "-outform", "DER"]
    pair = subprocess.run(command, check=True, capture_output=True, input=key)
    return base64.urlsafe_b64encode(pair.stdout[-65:]).decode().rstrip("=")


def start(stack, report, develop, *, case_story=False):
    """Start an empty instance with its members and the browser's gateway."""
    volume = admin.docker("volume", "create")
    stack.callback(admin.docker, "volume", "rm", volume)
    prepare = "mkdir -m 700 /media/files && chown 65532 /media/files"
    admin.docker(
        *("run", "--rm", "--network=none", "-v", f"{volume}:/media"),
        *("postgres:19", "sh", "-ec", prepare),
    )
    work, proxy, _, sql, config, services, run, service = admin.fixture(
        stack,
        Workshop if develop else Relay,
        media_volume=volume,
        lifetime="infinity" if develop else "600",
    )
    config["FEDIS_TOTP_KEY"] = secrets.token_hex(32)
    config["FEDIS_PUSH_KEY"] = secrets.token_hex(32)
    config["FEDIS_VAPID_PUBLIC_KEY"] = public_key()
    if case_story:
        config["FEDIS_ACTOR_KEY"] = hide(secrets.token_hex(32))
    browsers = None
    hidden.update(
        config[key]
        for key in (
            "FEDIS_MAIL_KEY",
            "FEDIS_PUSH_KEY",
            "FEDIS_SMTP_PASSWORD",
            "FEDIS_TOTP_KEY",
        )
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
        browsers = start_browsers(stack, path)
    gateway.instance = proxy.server_port
    gateway.report = report
    gateway.cut, gateway.peers = False, set()
    for server in (proxy, gateway):
        # A browser may drop any connection. Never print a traceback for it.
        server.handle_error = lambda *args: None
    threading.Thread(target=gateway.serve_forever, daemon=True).start()
    stack.callback(gateway.server_close)
    stack.callback(gateway.shutdown)
    if develop:
        proxy.vite = start_vite(stack)

    def invite(name, profile, *, staff=True):
        email = f"{name}@one.test"
        admin.mailboxes.add(email)
        if staff:
            answer = run("admin", "create", "--username", profile, "--email", email)
            handoff = hide(answer.splitlines()[-1])
        else:
            handoff = hide(secrets.token_hex(32))
            digest = hashlib.sha256(handoff.encode()).hexdigest()
            sql(
                f"SELECT fedis.provision_owner('{email}','{profile}',decode('{digest}','hex'))"
            )
        people[name] = SimpleNamespace(
            email=email,
            profile=profile,
            handoff=handoff,
            password=hide(secrets.token_hex(16)),
            passkey=None,
            key=None,
            step=0,
        )

    people = {}
    for name, profile in (("alex", "alex"), ("jo", "team"), ("sam", "sam")):
        invite(name, profile, staff=not case_story or name in case_drill.STAFF)
    service("serve")
    service("worker")
    return SimpleNamespace(
        work=work,
        api_port=proxy.app_port,
        sql=sql,
        services=services,
        browsers=browsers,
        people=people,
        invite=invite,
        gateway=gateway,
        proxy=f"http://{admin.HOST}:{port}",
    )


@contextmanager
def disconnected(world):
    """Cut the browser off. Its own switch would leave the worker connected."""
    world.gateway.cut = True
    try:
        for peer in list(world.gateway.peers):
            with suppress(OSError):
                peer.shutdown(socket.SHUT_RDWR)
        yield
    finally:
        world.gateway.cut = False


def new_context(world, browser, **options):
    # Behind a worker Playwright cannot answer in place of the server. Only the
    # part about alerts needs it, and the worker touches no more than page loads.
    options = {"service_workers": "block"} | options
    context = browser.new_context(
        ignore_https_errors=True, proxy={"server": world.proxy}, **options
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


def choose_password(page):
    """Return the form with its fields. Without passkeys they are already there."""
    form = page.get_by_role("form", name="Sign in")
    expect(form).to_be_visible()
    if form.get_by_role("button", name="Use a password instead").is_visible():
        press(form, "Use a password instead")
        expect(form.get_by_label("Email address")).to_be_focused()
    return form


def enter_password(page, email, password):
    form = choose_password(page)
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


def png(width, height, color):
    """Draw one color with a darker cross, so that a crop shows."""
    rows = b"".join(
        b"\0"
        + b"".join(
            bytes(
                part // 2
                if abs(x - width // 2) < 3 or abs(y - height // 2) < 3
                else part
                for part in color
            )
            for x in range(width)
        )
        for y in range(height)
    )

    def chunk(kind, data):
        check = zlib.crc32(kind + data).to_bytes(4)
        return len(data).to_bytes(4) + kind + data + check

    size = width.to_bytes(4) + height.to_bytes(4) + bytes((8, 2, 0, 0, 0))
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", size)
        + chunk(b"IDAT", zlib.compress(rows))
        + chunk(b"IEND", b"")
    )


def gif():
    """Alternate between two colors. Clearing after each pixel avoids compression."""
    size = (16).to_bytes(2, "little") * 2
    colors = bytes((180, 40, 40, 40, 80, 180, 0, 0, 0, 0, 0, 0))
    frames = b""
    for color in (0, 1):
        bits = sum(code << 3 * n for n, code in enumerate([4, color] * 256 + [5]))
        data = bits.to_bytes(193, "little")
        frames += b"\x21\xf9\x04\x04" + (50).to_bytes(2, "little") + b"\0\0"
        frames += b"\x2c" + bytes(4) + size + b"\0\x02"
        frames += bytes((len(data),)) + data + b"\0"
    loop = b"\x21\xff\x0bNETSCAPE2.0\x03\x01\0\0\0"
    return b"GIF89a" + size + b"\x91\0\0" + colors + loop + frames + b"\x3b"


def wav():
    target = io.BytesIO()
    with wave.open(target, "wb") as sound:
        sound.setnchannels(1)
        sound.setsampwidth(2)
        sound.setframerate(8000)
        sound.writeframes(bytes(2 * 8000))
    return target.getvalue()


def clip():
    frame = b"FRAME\n" + bytes([120]) * (64 * 48) + bytes([128]) * (64 * 48 // 2)
    return b"YUV4MPEG2 W64 H48 F5:1 Ip A1:1 C420jpeg\n" + frame * 3


def upload(page, bearer, data, kind, description=None):
    data = base64.b64encode(data).decode()
    status, file = page.evaluate(UPLOAD, [data, kind, description, bearer])
    assert status == 200, f"{kind} returned {status}"
    return file


# People and posts that came along with the quote open in the client.
KNOWN = """<p><a href="https://one.test/users/alex">@a1ex</a>
    <a href="https://peer.test/tags/rain">#Rain</a>
    <a href="https://one.test/users/alex/statuses/{}">this</a></p>"""
LONG = " ".join(f"word{n}" for n in range(1000))[:4999] + "."
DEEP = 2000
# Straight into the database, because Fedis removes all HTML from remote posts.
HOSTILE = {
    "scripts": """<script>window.ran = "script"</script><p onclick="ran = 1"
        style="position:fixed;inset:0;background:red" class="behind" id="content">Before
        <img src="https://elsewhere.test/a.png" onerror="window.ran = 'image'">
        <svg onload="window.ran = 'svg'"><a href="https://elsewhere.test/svg">drawn</a></svg>
        <iframe src="https://elsewhere.test/" srcdoc="<script>parent.ran = 'frame'</script>"></iframe>
        <video src="https://elsewhere.test/a.mp4" autoplay></video>
        <object data="https://elsewhere.test/"></object><embed src="https://elsewhere.test/">
        <math><mtext><style><img src=x onerror="window.ran = 'math'"></style></mtext></math>
        after</p><style>body { display: none }</style><link rel="stylesheet"
        href="https://elsewhere.test/a.css"><meta http-equiv="refresh" content="0;https://elsewhere.test/">
        <base href="https://elsewhere.test/"><template><p>hidden</p></template>
        <form action="https://elsewhere.test/"><input name="childNodes"><input name="localName"
        autofocus onfocus="window.ran = 'focus'"><button>Sign in</button></form>
        <details open ontoggle="window.ran = 'toggle'"><summary>More</summary>text</details>
        <constructor>built in</constructor><p>The end</p>""",
    "links": """<p><a href="javascript:window.ran='link'">script</a>
        <a href=" java&#10;script:window.ran='link'">broken script</a>
        <a href="data:text/html,<script>1</script>">data</a> <a href="/settings">relative</a>
        <a href="https://evil.test/login" target="_top" download ping="https://elsewhere.test/"
        onmouseover="window.ran = 'hover'">https://bank.test/login</a>
        <a href="https://bank.test@evil.test/">bank.test</a>
        <a href="https://b\u0430nk.test/">b\u0430nk.test</a>
        <a href="https://evil.test/@alex" class="mention">@alex</a>
        <a href="https://evil.test/r">\u202egro.tseb//:sptth</a>
        <a href="https://news.test/a?b=1#c"><span class="invisible">https://</span>news.test/a?b=1#c</a>
        <a href="https://evil.test/empty"><img src="https://elsewhere.test/b.png"></a></p>""",
    "direction": """<p>\u202e\u2067\u202ereversed<br>\u05e9\u05dc\u05d5\u05dd</p>
        <p>next \u202d\u2066 paragraph</p>"""
    + "<p>"
    + "a"
    + "\u0301\u0489" * 900
    + "</p>",
    "nesting": "<blockquote><ul><li><b><p>" * DEEP
    + "core"
    + "</p></b></li></ul></blockquote>" * DEEP,
    "lists": "<li>alone</li><ul>loose<p>text</p><ul><li>inner</li></ul></ul><ol><li>one</li>\n<li>two</li></ol>",
    "length": f"<p>{LONG}</p>",
    "unbroken": "<p>" + "w" * 5000 + "</p><pre>" + "x " * 400 + "</pre>",
}


def seed_samples(world, page, bearer):
    """Publish one post for each part that a post can have."""
    images = [
        upload(page, bearer, png(320, 200, color), "image/png", description)
        for color, description in (
            ((120, 160, 200), "An umbrella on a bench"),
            ((200, 80, 80), "A wound"),
            ((90, 160, 90), "The last scene"),
            ((160, 160, 90), None),
        )
    ]
    sound = upload(page, bearer, wav(), "audio/wav", "A bell rings once")
    animation = upload(page, bearer, gif(), "image/gif", "Two colors take turns")
    video = upload(page, bearer, clip(), "video/x-yuv4mpeg", "A gray wall")
    samples = {
        "photo": {"media_ids": [images[0]], "visibility": "private"},
        "covered": {"media_ids": [images[1]], "sensitive": True},
        "warned": {"media_ids": [images[2]], "spoiler_text": "How the film ends"},
        "undescribed": {"media_ids": [images[3]]},
        "sound": {"media_ids": [sound], "visibility": "private"},
        "animation": {"media_ids": [animation]},
        "video": {"media_ids": [video], "visibility": "private"},
        "poll": {
            "poll": {
                "options": ["Tea", "<b>Coffee</b> \u202e"],
                "expires_in": 86400,
            }
        },
    }
    world.samples = {
        name: call(
            page,
            "POST",
            "/api/v1/statuses",
            {"status": f"Sample {name}", "visibility": "public"} | sample,
            bearer=bearer,
        )["id"]
        for name, sample in samples.items()
    }
    # Both versions of the picture stay readable to the same people.
    draft = {
        "status": "First words",
        "visibility": "private",
        "media_ids": [
            upload(page, bearer, png(30, 20, (9, 9, 99)), "image/png", "Old")
        ],
    }
    number = call(page, "POST", "/api/v1/statuses", draft, bearer=bearer)["id"]
    edit = {
        "status": "Better words",
        "media_ids": draft["media_ids"],
        "media_attributes": [{"id": draft["media_ids"][0], "description": "New"}],
    }
    call(page, "PUT", f"/api/v1/statuses/{number}", edit, bearer=bearer)
    world.samples["revised"] = number


def seed_strangers(world):
    """Add a remote person nobody follows, with hostile posts, quotes and files."""
    name = "\u202e@xela\u3164 " + "A" * 200
    details = json.dumps({"display_name": name, "note": "", "avatar": None})
    world.sql(f"""
        SELECT fedis.cache_actor('https://peer.test/users/a1ex','a1ex','peer.test',
            'https://peer.test/users/a1ex#key','unused','https://peer.test/inbox2',NULL);
        INSERT INTO fedis.remote_profiles(subject,handle,details,refreshed,next_lookup,next_outbox)
            SELECT account_id,handle,$body${details}$body$,now(),'infinity','infinity'
            FROM fedis.remote_actors WHERE handle='a1ex@peer.test';""")
    quotes = ("pending", "denied", "revoked", "accepted", "unauthorized")
    posts = HOSTILE | {name: f"<p>Sample {name}</p>" for name in ("files", *quotes)}
    posts["accepted"] = KNOWN.format(world.posts["alex", "public"])
    world.strangers = {name: str(65600 + n) for n, name in enumerate(posts)}
    for name, html in posts.items():
        number = world.strangers[name]
        world.sql(f"""INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
                received_at,audience,content_html)
            SELECT {number},account_id,'https://peer.test/notes/{number}',
                'https://peer.test/@a1ex/{number}',now(),now(),'public',$body${html}$body$
            FROM fedis.remote_actors WHERE handle='a1ex@peer.test';""")
    files = ["A bell", "Rain on a roof", "A model", "A film"]
    world.sql(f"""INSERT INTO fedis.remote_documents
            VALUES ({world.strangers["files"]},1,'{json.dumps([{"name": name} for name in files])}');""")
    for name in quotes:
        target = world.posts["alex", "private" if name == "unauthorized" else "public"]
        accepted = name in ("accepted", "unauthorized")
        world.sql(f"""INSERT INTO fedis.post_quotes
            SELECT {world.strangers[name]},object_uri,id,
                {"'https://one.test/approval'" if accepted else "NULL"},
                '{"accepted" if accepted else name}'
            FROM fedis.posts WHERE id={target};""")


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
    seed_samples(world, page, bearers["alex"])
    world.pictures = [
        upload(page, bearers["team"], png(*size, (90, 120, 160)), "image/png")
        for size in ((640, 360), (300, 400), (900, 300))
    ]
    seed_strangers(world)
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


def at(page, path, title, name=None):
    """Expect one page with its address, its window title and its heading. A
    profile has a name for a heading. The title can begin with an unread count."""
    expect(page).to_have_url(FEDIS + path)
    whole = title if title == "Fedis" else f"{title} · Fedis"
    expect(page).to_have_title(re.compile(rf"^(\(\d+\+?\) )?{re.escape(whole)}$"))
    # Followers are a list, although their address begins like a profile.
    detail = re.fullmatch(
        r"/@[^/]+(/(?!follow)[^/]+)?|/admin/(reports|accounts|appeals)/\d+",
        path.partition("?")[0],
    )
    column = page.locator("#detail" if detail else "#list")
    heading = column.get_by_role("heading", level=1)
    expect(heading).to_have_text(name or title)
    expect(heading).to_be_visible()
    return heading


def notice_of(page):
    """Find the result of the last step. Lists have announcements of their own."""
    return page.locator("main ~ div").get_by_role("status")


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


def show(page, number, author="alex"):
    """Open a post by its address and return it."""
    path = f"/@{author}/{number}"
    page.goto(FEDIS + path)
    at(page, path, "Conversation")
    article = page.get_by_role("article").first
    expect(article).to_be_visible()
    return article


def withheld(page, number, author="alex"):
    """Expect the same words for a missing and for a hidden post."""
    path = f"/@{author}/{number}"
    page.goto(FEDIS + path)
    at(page, path, "Conversation")
    main = page.get_by_role("main")
    expect(main).to_contain_text("This post is gone or not visible to you.")
    expect(page.get_by_role("article")).to_have_count(0)


def loaded(image):
    """Wait until an image has arrived and return its address."""
    expect(image).to_have_js_property("complete", True)
    assert image.evaluate("node => node.naturalWidth > 0"), "a broken image"
    return image.get_attribute("src")


def resist(world, page):
    """Read hostile posts. The watch reports what they would load or break."""
    for name in (*HOSTILE, "accepted"):
        article = show(page, world.strangers[name])
        expect(article.get_by_role("heading").first).to_contain_text("@a1ex@peer.test")
        found = page.evaluate(ANATOMY)
        assert not found["foreign"], f"{name} kept {found['foreign']}"
        assert found["ran"] is None, f"{name} ran {found['ran']}"
        assert found["deepest"] <= 4, f"{name} nests {found['deepest']} blocks"
        inspect(page)
        if name == "scripts":
            for text in ("Before", "after", "built in", "The end"):
                expect(article).to_contain_text(text)
            for text in ("window", "display", "hidden", "drawn", "Sign in"):
                expect(article).not_to_contain_text(text)
        elif name == "links":
            assert found["links"] == [
                ["https://evil.test/login", "https://bank.test/login (evil.test)"],
                ["https://bank.test@evil.test/", "bank.test (evil.test)"],
                ["https://xn--bnk-6cd.test/", "xn--bnk-6cd.test"],
                ["https://evil.test/@alex", "@alex (evil.test)"],
                ["https://evil.test/r", "\u202egro.tseb//:sptth (evil.test)"],
                ["https://news.test/a?b=1#c", "news.test/a?b=1#c"],
                ["https://evil.test/empty", "evil.test/empty"],
            ]
            link = article.get_by_role("link", name="gro.tseb")
            said, host = (
                link.locator(part).bounding_box() for part in ("bdi", "small")
            )
            assert said["x"] + said["width"] <= host["x"], "the host moved"
        elif name == "length":
            assert found["length"] == 5000
        elif name == "nesting":
            expect(article).to_contain_text("core")
        elif name == "accepted":
            alex = world.posts["alex", "public"]
            assert found["links"] == [
                ["/@alex", "@alex"],
                ["/tags/rain", "#Rain"],
                [f"/@alex/{alex}", "this (one.test)"],
            ]
            # The post is here already, so it appears without the server.
            path = f"/api/v1/statuses/{alex}"
            page.route(FEDIS + path, lambda route: route.fulfill(status=400))
            with page.expect_response(FEDIS + path):
                article.get_by_role("link", name="this").click()
            at(page, f"/@alex/{alex}", "Conversation")
            expect(page.get_by_role("article")).to_contain_text("alex writes public")
            page.unroute(FEDIS + path)


def look(world, page):
    """Look at the media of posts as a follower."""
    article = show(page, world.samples["photo"])
    expect(article).to_match_aria_snapshot("""
        - article "alex @alex":
          - heading "alex @alex" [level=2]:
            - link "alex @alex":
              - /url: /@alex
          - paragraph:
            - link /20\\d\\d at/:
              - time
            - text: Limited
          - paragraph: Sample photo
          - button "An umbrella on a bench":
            - img "An umbrella on a bench"
    """)
    button = article.get_by_role("button", name="An umbrella on a bench")
    assert loaded(button.get_by_role("img")).startswith("blob:")
    inspect(page)
    button.press("Enter")
    dialog = page.get_by_role("dialog", name="Image")
    image = dialog.get_by_role("img", name="An umbrella on a bench")
    assert loaded(image).startswith("blob:")
    expect(dialog.get_by_role("paragraph")).to_have_text("An umbrella on a bench")
    inspect(page)
    size = dialog.get_by_role("button", name="An umbrella on a bench")
    size.press("Enter")
    expect(size).to_have_attribute("aria-pressed", "true")
    assert image.bounding_box()["width"] == 320
    page.keyboard.press("Escape")
    expect(page.locator("dialog")).to_have_count(0)
    expect(button).to_be_focused()

    article = show(page, world.samples["covered"])
    expect(article).to_contain_text("A wound")
    expect(article.locator("img")).to_have_count(0)
    inspect(page)
    press(article, "Show media")
    assert loaded(article.get_by_role("img", name="A wound")).startswith(FEDIS)
    press(article, "Hide media")
    expect(article.locator("img")).to_have_count(0)

    article = show(page, world.samples["warned"])
    expect(article).to_contain_text("How the film ends")
    expect(article).not_to_contain_text("Sample warned")
    inspect(page)
    press(article, "Show post")
    expect(article).to_contain_text("Sample warned")
    loaded(article.get_by_role("img", name="The last scene"))
    expect(article.get_by_role("button", name="Hide post")).to_be_focused()

    article = show(page, world.samples["animation"])
    button = article.get_by_role("button", name="Two colors take turns Animation")
    assert loaded(button.locator("img")).endswith("/preview")
    inspect(page)
    button.press("Enter")
    dialog = page.get_by_role("dialog", name="Image")
    assert loaded(dialog.locator("img")).endswith("/full")

    article = show(page, world.samples["sound"])
    expect(article).to_contain_text("A bell rings once")
    inspect(page)
    press(article, "Play sound")
    player = article.locator("audio")
    expect(player).to_be_focused()
    expect(player).to_have_attribute("data-played", "")
    expect(player).to_have_attribute("src", re.compile("^blob:"))
    expect(player).to_have_js_property("duration", 1)
    inspect(page)

    article = show(page, world.samples["video"])
    loaded(article.get_by_role("img", name="A gray wall"))
    expect(article).to_contain_text("This browser can't play this video.")
    inspect(page)
    with page.expect_download() as download:
        press(article, "Download")
    assert download.value.suggested_filename.endswith(".y4m")
    assert download.value.failure() is None


def look_afar(world, page):
    """Fedis names no type for remote files. Try them until one way works."""
    thumbnail = {"content_type": "image/png", "body": png(40, 30, (9, 99, 199))}
    answers = {
        "1/1/preview": thumbnail,
        "1/1/full": {"content_type": "audio/wav", "body": wav()},
        "2/1/full": {"content_type": "audio/wav", "body": wav()},
        "4/1/preview": thumbnail,
        "4/1/full": {"content_type": "video/x-yuv4mpeg", "body": clip()},
    }

    def answer(route):
        file = route.request.url.rpartition("-")[2]
        route.fulfill(**answers.get(file, {"status": 404}))

    page.route("**/media/r*/**", answer)
    article = show(page, world.strangers["files"])
    loaded(article.get_by_role("button", name="A bell").locator("img"))
    expect(article).to_contain_text("Rain on a roof")
    players = article.locator("audio")
    expect(players).to_have_js_property("duration", 1)
    expect(article).to_contain_text("A model")
    expect(article).to_contain_text("This browser can't show this file.")
    inspect(page)
    downloads = article.get_by_role("button", name="Download")
    expect(downloads).to_have_count(1)
    # A picture of a sound or a film leads to the file itself.
    article.get_by_role("button", name="A bell").press("Enter")
    expect(players).to_have_count(2)
    expect(players.first).to_be_focused()
    expect(players.first).to_have_attribute("data-played", "")
    expect(players.last).not_to_have_attribute("data-played", "")
    expect(players.first).to_have_js_property("duration", 1)
    article.get_by_role("button", name="A film").press("Enter")
    expect(downloads).to_have_count(2)
    expect(downloads.last).to_be_focused()
    expect(page.locator("dialog")).to_have_count(0)
    for name in ("A bell", "A film"):
        loaded(article.get_by_role("img", name=name))
    inspect(page)
    with page.expect_download():
        downloads.last.press("Enter")
    downloads.first.press("Enter")
    notice = notice_of(page)
    expect(notice).to_contain_text("This file is gone or can't be loaded.")
    page.unroute("**/media/r*/**")


def read_parts(world, page):
    """Read a poll, quotes, a boost, a private mention and a link preview."""
    poll = f"/api/v1/statuses/{world.samples['poll']}"
    bearer = act(page)["access_token"]
    number = call(page, "GET", poll, bearer=bearer)["poll"]["id"]
    vote = {"choices": [1]}
    call(page, "POST", f"/api/v1/polls/{number}/votes", vote, bearer=bearer)
    article = show(page, world.samples["poll"])
    expect(article.get_by_role("group", name="Poll")).to_match_aria_snapshot("""
        - group "Poll":
          - list:
            - listitem:
              - text: Tea
              - strong: 0%
            - listitem:
              - text: /<b>Coffee<.b>/
              - strong: 100%
              - text: Your vote
          - paragraph: /1 vote · Ends in 23 hours/
    """)
    inspect(page)

    for name, text in (
        ("pending", "This quote is waiting for approval by the quoted person."),
        ("denied", "The quoted person didn't allow this quote."),
        ("revoked", "The quoted person withdrew this quote."),
    ):
        article = show(page, world.strangers[name])
        expect(article).to_contain_text(text)
        expect(article.get_by_role("article")).to_have_count(0)
        inspect(page)
    # Sam follows Alex and may read what others can only see mentioned.
    article = show(page, world.strangers["unauthorized"])
    quoted = article.get_by_role("article", name="Quoted post")
    expect(quoted).to_contain_text("alex writes private")
    expect(quoted).to_contain_text("Limited")
    expect(quoted.get_by_role("heading", level=3)).to_have_text("alex @alex")
    inspect(page)

    public = world.posts["alex", "public"]
    bearer = act(page)["access_token"]
    boost = call(page, "POST", f"/api/v1/statuses/{public}/reblog", bearer=bearer)
    article = show(page, boost["id"])
    expect(article.get_by_role("paragraph").first).to_have_text("sam @sam boosted this")
    expect(article.get_by_role("heading")).to_have_text("alex @alex")
    inspect(page)

    article = show(page, world.posts["alex", "direct"])
    expect(article).to_contain_text("Private mention")
    inspect(page)

    card = {
        "url": "https://news.test/story",
        "title": "\u202eA story",
        "description": "",
        "image": f"{FEDIS}/api/v1/statuses/{public}/preview",
        "width": 40,
        "height": 30,
        "provider_name": "bank.test",
    }

    def add(route):
        response = route.fetch()
        route.fulfill(response=response, json=response.json() | {"card": card})

    page.route(f"**/api/v1/statuses/{public}", add)
    picture = {"content_type": "image/png", "body": png(40, 30, (199, 99, 9))}
    page.route(card["image"], lambda route: route.fulfill(**picture))
    article = show(page, public)
    link = article.get_by_role("link", name="news.test")
    expect(link).to_have_attribute("href", card["url"])
    expect(link).not_to_contain_text("bank.test")
    loaded(link.locator("img"))
    inspect(page)
    page.unroute_all()


def seed_stories(world, first=1, last=STORIES, silent=False):
    """Let the team publish long ago what fills many pages. Without `silent` its
    followers get an event for each post, which takes a while."""
    pictures = ",".join(world.pictures)
    role = "replica" if silent else "origin"
    world.sql(f"""SET session_replication_role={role};
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
                received_at,audience,source_text,content_html)
            SELECT 100000+n,a.id,uri,uri,since,since,'public','-',
                '<p>Story '||n||repeat(' goes on',abs(n)*7%60)||'</p>'
            FROM fedis.accounts a, generate_series({first},{last}) n,
                LATERAL (SELECT 'https://one.test/users/team/statuses/'||100000+n uri,
                    now()-interval '2 days'+n*interval '1 minute' AS since)
            WHERE a.username='team';
        INSERT INTO fedis.post_media(post_id,revision,position,media_id,file_version,description)
            SELECT 100000+n,1,1,(ARRAY[{pictures}])[1+abs(n)%3],1,'Picture '||n
            FROM generate_series({first},{last}) n;
        -- Fedis shows a picture to whoever can read its own post.
        UPDATE fedis.media m SET post_id=(SELECT min(post_id) FROM fedis.post_media
            WHERE media_id=m.id) WHERE id IN ({pictures});""")


def story(number):
    return str(100000 + number)


def rewrite(world, number):
    world.sql(f"""UPDATE fedis.posts SET edited_at=now(),
            content_html='<p>Rewritten'||repeat(' at length',300)||'</p>'
        WHERE id={number}""")


def delete(world, *numbers):
    world.sql(f"""UPDATE fedis.posts SET deleted_at=now(),(url,published_at,received_at,
                source_text,content_html,spoiler_text,sensitive,audience)
                =(SELECT NULL,NULL::timestamptz,NULL::timestamptz,NULL,NULL,NULL,NULL::boolean,NULL)
            WHERE id IN ({",".join(map(str, numbers))})""")


def wheel(page, distance):
    """Scroll like a person and wait until the page stands still."""
    page.mouse.move(300, 200)
    before = start = page.evaluate("scrollY")
    page.mouse.wheel(0, distance)
    for tries in range(100):
        page.wait_for_timeout(50)
        now = page.evaluate("scrollY")
        # A busy browser begins late. At an end the page never moves.
        if now == before and (now != start or tries > 10):
            return
        before = now


def stays(page, place, why, pane="#list"):
    """Expect the same post at the same offset, also a moment later."""
    calm = 0
    for _ in range(100):
        found = page.evaluate(PLACE, pane)
        same = found and found[0] == place[0] and abs(found[1] - place[1]) <= 1
        calm = calm + 1 if same else 0
        if calm == 5:
            return
        page.wait_for_timeout(50)
    raise AssertionError(f"{why}: {place} became {found}")


def stories(page):
    """How many posts the page holds"""
    count = page.locator("#list [data-id]").count()
    assert count <= 400, f"the list holds {count} posts"
    return count


def order(page):
    """The posts of the list from the top down"""
    return page.locator("#list [data-id]").evaluate_all(
        "rows => rows.map((row) => row.dataset.id)"
    )


def leap(page, key, end):
    """Hold a key until this end of the list is there."""
    # Firefox scrolls smoothly and needs a few for each page.
    for _ in range(2000):
        page.keyboard.press(key)
        page.wait_for_timeout(50)
        stories(page)
        if end.count():
            return
    raise AssertionError(f"{key} never led to the end of the list")


def close_details(world, browser):
    """Close the desktop pane without losing the list or its focus."""
    context = new_context(world, browser, viewport={"width": 1280, "height": 720})
    page = context.new_page()
    page.goto(FEDIS)
    sign_in(page, world.people["sam"])
    page.evaluate("localStorage.setItem('fedis-keys', 'off')")
    page.goto(FEDIS + "/home")
    number = world.posts["alex", "public"]
    path = f"/@alex/{number}"
    opener = in_list(page, number).locator("a:has(> time)")
    detail = page.locator("#detail")
    close = page.get_by_role("button", name="Close details", exact=True)

    opener.press("Enter")
    at(page, path, "Conversation")
    menu = detail.locator(":popover-open")
    detail.get_by_role("button", name="More", exact=True).press("Enter")
    expect(menu).to_be_visible()
    page.keyboard.press("Escape")
    expect(menu).to_have_count(0)
    expect(detail).to_be_visible()
    page.keyboard.press("Escape")
    at(page, "/home", "Home")
    expect(detail).to_have_count(0)
    expect(opener).to_be_focused()

    page.go_forward()
    at(page, path, "Conversation")
    page.keyboard.press("Escape")
    expect(opener).to_be_focused()
    opener.press("Enter")
    at(page, path, "Conversation")
    detail.locator("a[href='/@alex']").first.press("Enter")
    expect(page).to_have_url(FEDIS + "/@alex")
    expect(close).to_be_in_viewport()
    close.click()
    at(page, "/home", "Home")
    expect(detail).to_have_count(0)
    expect(opener).to_be_focused()

    opener.press("Enter")
    at(page, path, "Conversation")
    page.reload()
    at(page, path, "Conversation")
    page.set_viewport_size({"width": 390, "height": 844})
    expect(close).to_be_hidden()
    page.keyboard.press("Escape")
    expect(page).to_have_url(FEDIS + path)
    page.set_viewport_size({"width": 1280, "height": 720})
    close.click()
    at(page, "/home", "Home")

    direct = context.new_page()
    direct.goto(FEDIS + path)
    at(direct, path, "Conversation")
    expect(direct.get_by_role("button", name="Close details")).to_have_count(0)
    direct.keyboard.press("Escape")
    expect(direct).to_have_url(FEDIS + path)
    context.close()


def open_from_home(world, browser):
    """Follow a visible conversation link by mouse, keyboard and touch."""
    writer, caller = elsewhere(world, browser, "alex")
    number = world.posts["alex", "public"]
    path = f"/@alex/{number}"
    replies = {}
    for audience in ("public", "private"):
        replies[audience] = caller("alex")(
            "POST",
            "/statuses",
            {
                "status": f"The {audience} reply",
                "visibility": audience,
                "in_reply_to_id": number,
            },
        )["id"]

    def check_replies(page, signed_in):
        at(page, path, "Conversation")
        detail = page.locator("#detail")
        expect(detail.locator(f"[data-id='{replies['public']}']")).to_be_visible()
        expect(detail.locator(f"[data-id='{replies['private']}']")).to_have_count(
            1 if signed_in else 0
        )

    def home(**options):
        page, _ = elsewhere(world, browser, "sam", **options)
        page.goto(FEDIS + "/home")
        at(page, "/home", "Home")
        return page, in_list(page, number)

    desktop, post = home(viewport={"width": 1280, "height": 720})
    profile = post.get_by_role("heading").get_by_role("link")
    profile.click()
    expect(desktop).to_have_url(FEDIS + "/@alex")
    desktop.go_back()
    opener = post.get_by_role("link", name=re.compile("View conversation"))
    expect(opener.get_by_text("View conversation", exact=True)).to_be_visible()
    expect(opener).to_have_attribute("href", path)
    opener.click()
    check_replies(desktop, True)
    desktop.go_back()
    profile.focus()
    desktop.keyboard.press("Tab")
    expect(opener).to_be_focused()
    desktop.keyboard.press("Enter")
    check_replies(desktop, True)
    desktop.go_back()
    reply = post.get_by_role("link", name="Reply", exact=True)
    expect(reply).to_have_attribute("href", f"/publish?reply={number}")
    reply.press("Enter")
    at(desktop, f"/publish?reply={number}", "Reply to @alex")

    phone, post = home(viewport={"width": 390, "height": 844}, has_touch=True)
    opener = post.get_by_role("link", name=re.compile("View conversation"))
    expect(opener.get_by_text("View conversation", exact=True)).to_be_visible()
    opener.tap()
    check_replies(phone, True)

    visitor = new_context(world, browser).new_page()
    visitor.goto(FEDIS + path)
    check_replies(visitor, False)
    for page in (writer, desktop, phone, visitor):
        page.context.close()


def post_links(world, browser):
    """Link text from stored posts and incoming Notes while reading Home."""
    older = world.posts["alex", "public"]
    remote = world.posts["carol", "public"]
    rich = world.posts["alex", "unlisted"]
    world.sql(f"""WITH previous(text) AS (VALUES (
            'Read (https://one.test/about) or http://news.test/story. '
            'Examples: javascript:sample data:text/plain,sample ftp://news.test/story '
            '//news.test/story https://name@news.test/story'))
        UPDATE fedis.posts SET source_text=previous.text,
            content_html='<p>' || fedis.escape_html(previous.text) || '</p>',
            spoiler_text='Reading links' FROM previous WHERE id={older};
        UPDATE fedis.posts SET content_html=fedis.note_html($note$
            <p>Carol sent https://news.test/letter?q=1&amp;page=2!</p>$note$)
            WHERE id={remote};
        UPDATE fedis.posts SET content_html=$html$<p><code>https://news.test/code</code>
            <a href="javascript:sample"><em>https://news.test/example</em></a>
            <a href="https://news.test/original">Original words</a></p>
            <pre>https://news.test/listing</pre>$html$ WHERE id={rich};""")
    page, _ = elsewhere(world, browser, "sam")
    page.goto(FEDIS + "/home")
    at(page, "/home", "Home")
    stored = in_list(page, older)
    website = stored.get_by_role("link", name="one.test/about", exact=True)
    expect(stored.get_by_text("Reading links", exact=True)).to_be_visible()
    expect(stored.locator(":scope > div a")).to_have_count(0)
    stored.get_by_role("button", name="Show post").click()
    expect(website).to_have_attribute("href", FEDIS + "/about")
    expect(stored.locator(":scope > div a")).to_have_count(2)
    expect(
        stored.get_by_role("link", name="news.test/story", exact=True)
    ).to_have_attribute("href", "http://news.test/story")
    expect(stored).to_contain_text(
        "javascript:sample data:text/plain,sample ftp://news.test/story "
        "//news.test/story https://name@news.test/story"
    )

    letter = in_list(page, remote)
    expect(
        letter.get_by_role("link", name="news.test/letter?q=1&page=2")
    ).to_have_attribute("href", "https://news.test/letter?q=1&page=2")
    expect(letter).to_contain_text("news.test/letter?q=1&page=2!")
    safety = in_list(page, rich)
    expect(safety.locator(":scope > div a")).to_have_count(1)
    expect(
        safety.get_by_role("link", name="Original words (news.test)")
    ).to_have_attribute("href", "https://news.test/original")
    expect(safety.locator("code")).to_have_text("https://news.test/code")
    expect(safety.locator("em")).to_have_text("https://news.test/example")
    expect(safety.locator("pre")).to_have_text("https://news.test/listing")
    # The drill's request and gateway watchers forbid contacts to other origins.
    website.click()
    at(page, "/about", "About this server")
    page.context.close()


def read_home(world, page):
    """Read many pages of home and return to the same post every time."""
    seed_stories(world)
    wide, phone = {"width": 1280, "height": 720}, {"width": 390, "height": 844}
    page.set_viewport_size(wide)
    page.goto(FEDIS + "/home")
    at(page, "/home", "Home")
    fresh = page.get_by_role("button", name="new post")
    # The end of ten pages. The first one also has the posts of others.
    while (place := page.evaluate(PLACE)) is None or place[0] != story(320):
        assert place is None or place[0] > story(320), f"skipped to {place}"
        near = place and place[0] <= story(325)
        wheel(page, 120 if near else 1500)
    assert stories(page) >= 200
    # Near its upper edge the post stays on screen in every layout.
    wheel(page, round(place[1]) + 30)
    place = page.evaluate(PLACE)
    assert place[0] == story(320) and -32 < place[1] < -28, f"stopped at {place}"
    expect(fresh).to_have_count(0)

    article = page.locator(f"#list [data-id='{place[0]}'] article")
    link = article.get_by_role("link").filter(has=page.locator("time"))
    link.evaluate("node => node.click()")
    path = f"/@team/{place[0]}"
    at(page, path, "Conversation")
    stays(page, place, "beside a post")
    page.reload()
    at(page, path, "Conversation")
    stays(page, place, "reload beside a post")
    page.go_back()
    at(page, "/home", "Home")
    stays(page, place, "back beside the list")
    page.reload()
    stays(page, place, "reload")
    page.get_by_role("link", name="Search").click()
    at(page, "/search", "Search")
    assert page.evaluate("scrollY") == 0
    page.go_back()
    at(page, "/home", "Home")
    stays(page, place, "back from another page")
    # The keyboard continues at the same post as well.
    assert page.evaluate(FOCUSED)["id"] == place[0]
    page.go_back()
    page.go_forward()
    at(page, "/home", "Home")
    stays(page, place, "forward")

    # Turn the phone, also while a post covers the list.
    page.set_viewport_size(phone)
    stays(page, place, "one column")
    link.evaluate("node => node.click()")
    at(page, path, "Conversation")
    assert page.evaluate("scrollY") == 0
    page.set_viewport_size({"width": 844, "height": 390})
    wheel(page, 100)
    page.get_by_role("link", name="Home").click()
    at(page, "/home", "Home")
    stays(page, place, "turned behind a post")
    page.go_back()
    at(page, path, "Conversation")
    page.reload()
    at(page, path, "Conversation")
    page.go_forward()
    at(page, "/home", "Home")
    stays(page, place, "forward after a reload")
    page.set_viewport_size(phone)
    stays(page, place, "turned")
    inspect(page)
    stays(page, place, "every size")

    # Others write, edit and delete. A visit to a post tells this page.
    page.set_viewport_size(wide)
    bearer = act(page)["access_token"]
    words = {"status": "Hot off the press", "visibility": "public"}
    mine = [
        call(page, "POST", "/api/v1/statuses", words, bearer=bearer)["id"]
        for _ in range(3)
    ]
    expect(fresh).to_have_text("Show 3 new posts")
    stays(page, place, "new posts")
    inspect(page)
    number = int(place[0])
    rewrite(world, number + 2)
    delete(world, number, number + 1)
    row = "#list [data-id='{}']".format
    follows = page.evaluate(
        "row => document.querySelector(row).getBoundingClientRect().top",
        row(number - 1),
    )
    for changed, text in ((2, "Rewritten"), (1, "is gone"), (0, "is gone")):
        page.evaluate("path => location.assign(path)", f"/@team/{number + changed}")
        expect(page.locator("#detail")).to_contain_text(text)
        if changed:
            stays(page, place, f"{text} above")
    expect(page.locator(row(number + 2))).to_contain_text("Rewritten")
    expect(page.locator(row(number))).to_have_count(0)
    # The next post stays where it was.
    now = page.locator(row(number - 1)).bounding_box()["y"]
    assert abs(now - follows) <= 1, f"a deletion moved the page by {now - follows}"

    page.get_by_role("link", name="Home").click()
    at(page, "/home", "Home")
    place = page.evaluate(PLACE)
    page.route("**/api/v1/timelines/home*", lambda route: route.abort())
    wheel(page, 30000)
    retry = page.get_by_role("button", name="Try again")
    expect(page.get_by_role("main")).to_contain_text("Fedis isn't answering.")
    wheel(page, -100)
    lost = page.evaluate(PLACE)
    page.unroute_all()
    retry.evaluate("node => node.click()")
    expect(retry).to_have_count(0)
    stays(page, lost, "a new attempt")

    fresh.press("Enter")
    expect(at(page, "/home", "Home")).to_be_focused()
    expect(fresh).to_have_count(0)
    expect(page.locator("#list [data-id]").first).to_have_attribute("data-id", mine[2])
    assert page.evaluate("scrollY") == 0
    # The beginning needs no memory, only the way back from a post.
    page.set_viewport_size({"width": 844, "height": 200})
    page.locator("#list article").nth(3).get_by_role("link").filter(
        has=page.locator("time")
    ).evaluate("node => node.click()")
    expect(page.locator("#detail article")).to_be_visible()
    page.evaluate("scrollTo(0, 50)")
    assert page.evaluate("scrollY") == 50
    page.go_back()
    at(page, "/home", "Home")
    expect(page.locator("#list article").first).to_be_in_viewport()
    page.wait_for_timeout(100)
    assert page.evaluate("scrollY") == 0
    page.set_viewport_size(wide)
    page.mouse.move(300, 200)
    # A post stays open beside the list while its own page leaves the list.
    newest = page.locator(row(mine[2]))
    newest.get_by_role("link").filter(has=page.locator("time")).evaluate(
        "node => node.click()"
    )
    beside = page.locator("#detail article")
    expect(beside).to_contain_text("Hot off the press")
    expect(beside).to_be_focused()
    page.locator("#list h1").focus()
    last = page.get_by_text("No older posts")
    leap(page, "End", last)
    assert stories(page) > 380
    expect(newest).to_have_count(0)
    page.wait_for_timeout(TIDY)
    expect(beside).to_contain_text("Hot off the press")
    page.go_back()
    at(page, "/home", "Home")
    # What changes while the list is elsewhere shows on the way back.
    rewrite(world, mine[1])
    delete(world, mine[0])
    leap(page, "Home", newest)
    expect(page.locator(row(mine[1]))).to_contain_text("Rewritten")
    expect(page.locator(row(mine[0]))).to_have_count(0)
    call(
        page, "DELETE", f"/api/v1/statuses/{mine[2]}", bearer=act(page)["access_token"]
    )
    # Asking for the list again shows its newest state.
    wheel(page, 2000)
    page.get_by_role("link", name="Home").click()
    expect(page.locator(row(mine[2]))).to_have_count(0)
    # The post can leave before the list begins again.
    for _ in range(100):
        if page.evaluate("scrollY") == 0:
            break
        page.wait_for_timeout(50)
    assert page.evaluate("scrollY") == 0

    # The start page shows the same list, but each entry has its own place.
    page.goto(FEDIS)
    expect(page.locator("#list article").first).to_be_visible()
    wheel(page, 3000)
    place = page.evaluate(PLACE)
    page.get_by_role("link", name="Home").click()
    at(page, "/home", "Home")
    expect(page.locator("#list article").first).to_be_in_viewport()
    page.go_back()
    at(page, "/", "Home")
    stays(page, place, "back to the start page")

    answers = [(206, []), (200, [])]
    page.route(
        "**/api/v1/timelines/home*",
        lambda route: route.fulfill(
            status=answers[0][0],
            json=(answers.pop(0) if answers[1:] else answers[0])[1],
        ),
    )
    page.reload()
    main = page.get_by_role("main")
    expect(main).to_contain_text("Follow someone to fill this page.")
    assert len(answers) == 1, "a page in preparation was not asked for again"
    inspect(page)
    page.unroute_all()

    # The saved order puts an old post with a new boost back in its place.
    old = f"/api/v1/statuses/{story(5)}"
    boost = call(page, "POST", old + "/reblog", bearer=act(page)["access_token"])["id"]
    for order, count in (("activity", 1), ("original", 0)):
        world.sql(f"""INSERT INTO fedis.posting_defaults(membership_id,home_order)
            SELECT m.id,'{order}' FROM fedis.account_memberships m
                JOIN fedis.accounts a ON a.id=m.account_id WHERE a.username='sam'
            ON CONFLICT (membership_id) DO UPDATE SET home_order=excluded.home_order""")
        page.goto(FEDIS + "/home")
        expect(page.locator("#list article").first).to_be_visible()
        expect(page.locator(row(boost))).to_have_count(count)
    if order == "original":
        leap(page, "End", last)
        boosted = page.locator(row(boost))
        expect(boosted).to_contain_text("sam @sam boosted this")
        expect(boosted.locator("xpath=following-sibling::li[1]")).to_have_attribute(
            "data-id", story(5)
        )
    world.sql("UPDATE fedis.posting_defaults SET home_order='activity'")


def focused(page, whole=True):
    """The post with the focus, which nothing may hide"""
    found = page.evaluate(FOCUSED)
    assert found, "no post has the focus"
    hidden = found["hidden"] if whole else found["hidden"][:1]
    assert not any(hidden), f"something covers {found}"
    return found


def tap(page, key, expected):
    """Press a key and expect the focus on this post."""
    page.keyboard.press(key)
    found = focused(page)
    assert found["id"] == expected, f"{key} led to {found} instead of {expected}"
    return found


def keep_down(page, key, count):
    """Hold a key until the focus has moved this often or cannot go on."""
    last, back = focused(page), "before" if key == "j" else "after"
    moved = still = 0
    while moved < count and still < 50:
        # Playwright marks every further press as a repetition.
        page.keyboard.down(key)
        page.wait_for_timeout(30)
        now = focused(page)
        if now["id"] == last["id"]:
            still += 1
            continue
        assert now[back] == last["id"], f"{key} skipped from {last} to {now}"
        last, still, moved = now, 0, moved + 1
    page.keyboard.up(key)
    return last, moved


def in_list(page, number):
    return page.locator(f"#list [data-id='{number}'] > article")


def visit_home(page):
    """Open home anew. WebKit keeps the place if the address stays the same."""
    page.goto(FEDIS + "/settings")
    page.goto(FEDIS + "/home")
    expect(page.locator("#list article").first).to_be_visible()


def begin(page):
    """Focus the first post that begins on screen, once there is one."""
    for _ in range(100):
        if first := page.evaluate(BEGINS):
            return tap(page, "j", first)
        page.wait_for_timeout(50)
    raise AssertionError("no post is on screen")


def write_more(page, expected):
    """Publish a post and wait until the page learns of it."""
    words = {"status": "Just in", "visibility": "public"}
    bearer = act(page)["access_token"]
    call(page, "POST", "/api/v1/statuses", words, bearer=bearer)
    expect(page.get_by_role("button", name="new post")).to_have_text(expected)


def use_keys(world, browser, page):
    """Move through lists and conversations with j and k."""
    for size in ((1280, 720), (390, 844)):
        page.set_viewport_size({"width": size[0], "height": size[1]})
        visit_home(page)
        write_more(page, "Show 1 new post")
        first = begin(page)
        assert first["before"] is None and page.evaluate("scrollY") == 0
        tap(page, "k", first["id"])
        # Even the beginning is a place to return to once a post has the focus.
        # The page needs a moment to remember it. People take longer.
        page.wait_for_timeout(200)
        page.reload()
        expect(in_list(page, first["id"])).to_be_focused()
        page.get_by_role("link", name="Search").click()
        at(page, "/search", "Search")
        page.go_back()
        expect(in_list(page, first["id"])).to_be_focused()
        assert page.evaluate("scrollY") == 0
        beside = page.locator("#detail [data-id]")
        if size[0] > 1000:
            # A post stays open in the second column.
            page.keyboard.press("o")
            expect(beside.locator("article")).to_be_focused()
            # A boost leads to its original.
            open_first = beside.get_attribute("data-id")
            in_list(page, first["id"]).focus()
        far, moved = keep_down(page, "j", 60)
        assert moved == 60, f"j stopped after {moved} posts"
        if size[0] > 1000:
            expect(beside).to_have_attribute("data-id", open_first)
            page.keyboard.press("o")
            at(page, f"/@team/{far['id']}", "Conversation")
            page.go_back()
            expect(beside).to_have_attribute("data-id", open_first)
            page.go_back()
            at(page, "/home", "Home")
            expect(in_list(page, far["id"])).to_be_focused()
        near, moved = keep_down(page, "k", 100)
        assert near["id"] == first["id"] and moved == 60, f"k led to {near}"

        # Someone who scrolls away begins again with what is on screen.
        wheel(page, 12000)
        here = begin(page)
        assert here["id"] != first["after"]
        write_more(page, "Show 2 new posts")
        assert focused(page)["id"] == here["id"], "a new post moved the focus"
        # Open it and go on from there, also after a reload.
        page.keyboard.press("o")
        path = f"/@team/{here['id']}"
        at(page, path, "Conversation")
        expect(page.locator("#detail article")).to_be_focused()
        page.go_back()
        at(page, "/home", "Home")
        article = in_list(page, here["id"])
        expect(article).to_be_focused()
        here = tap(page, "j", here["after"])
        page.keyboard.press("Enter")
        at(page, f"/@team/{here['id']}", "Conversation")
        page.reload()
        at(page, f"/@team/{here['id']}", "Conversation")
        page.go_back()
        article = in_list(page, here["id"])
        expect(article).to_be_focused()
        focused(page)
        # Inside a post Enter follows the link, but `o` still opens the post.
        page.keyboard.press("Tab")
        expect(article.get_by_role("link").first).to_be_focused()
        page.keyboard.press("Enter")
        at(page, "/@team", "@team", "team")
        page.go_back()
        expect(article.get_by_role("link").first).to_be_focused()
        page.keyboard.press("o")
        at(page, f"/@team/{here['id']}", "Conversation")
        page.go_back()
        expect(article.get_by_role("link").first).to_be_focused()

        # The opened post is gone. The next one has taken its place.
        here = tap(page, "j", here["after"])
        delete(world, here["id"])
        page.keyboard.press("o")
        expect(page.locator("#detail")).to_contain_text("is gone")
        page.go_back()
        at(page, "/home", "Home")
        expect(in_list(page, here["after"])).to_be_focused()
        # The page stays where it was, so the end can be out of sight.
        assert focused(page, whole=False)["before"] == here["before"]
        tap(page, "k", here["before"])
        here = tap(page, "j", here["after"])
        tap(page, "j", here["after"])

    # A post can also disappear while it has the focus.
    page.set_viewport_size({"width": 1280, "height": 720})
    visit_home(page)
    wheel(page, 9000)
    begin(page)
    waiting = []
    for key, side in (("j", "after"), ("k", "before")):
        here = focused(page)
        # Either answer tells the page that the post is gone.
        address = re.compile(f"/statuses/{here['id']}(/context)?$")
        page.route(address, lambda route: waiting.append(route))
        delete(world, here["id"])
        page.keyboard.press("o")
        expect(page.locator("#detail article")).to_be_focused()
        article = in_list(page, here["id"])
        article.focus()
        for _ in range(100):
            if len(waiting) == 2:
                break
            page.wait_for_timeout(50)
        while waiting:
            waiting.pop().continue_()
        expect(article).to_have_count(0)
        assert page.evaluate("document.activeElement === document.body")
        tap(page, key, here[side])
        page.unroute(address)

    # A dialog and the switch in the settings silence the keys.
    here = focused(page)
    page.keyboard.press("?")
    dialog = page.get_by_role("dialog", name="Keyboard shortcuts")
    expect(dialog).to_contain_text("j Go to the next post")
    expect(dialog).to_contain_text("o or Enter Open the post")
    page.keyboard.press("j")
    expect(dialog.get_by_role("button", name="Close")).to_be_focused()
    page.keyboard.press("Escape")
    expect(page.locator("dialog")).to_have_count(0)
    assert focused(page)["id"] == here["id"]
    # The end of the list
    leap(page, "End", page.get_by_text("No older posts"))
    wheel(page, 0)
    page.keyboard.press("j")
    last, _ = keep_down(page, "j", 100)
    assert last["after"] is None
    tap(page, "j", last["id"])
    page.goto(FEDIS + "/settings")
    page.get_by_role("checkbox").press("Space")
    page.goto(FEDIS + "/home")
    article = page.locator("#list article").first
    expect(article).to_be_visible()
    page.keyboard.press("j")
    assert page.evaluate("document.activeElement === document.body")
    article.focus()
    for key in ("j", "o", "Enter"):
        page.keyboard.press(key)
    expect(article).to_be_focused()
    at(page, "/home", "Home")
    page.goto(FEDIS + "/settings")
    page.get_by_role("checkbox").press("Space")

    # Visitors read a list below the fields of the sign-in.
    visitor = new_context(world, browser).new_page()
    visitor.goto(FEDIS)
    expect(visitor.locator("#list article").first).to_be_visible()
    field = choose_password(visitor).get_by_label("Email address")
    field.press("j")
    expect(field).to_have_value("j")
    expect(field).to_be_focused()
    visitor.context.close()


def use_keys_beside(page):
    """Move through the posts of a conversation in both layouts."""
    for size in ((1280, 720), (390, 844)):
        page.set_viewport_size({"width": size[0], "height": size[1]})
        page.goto(FEDIS + "/home")
        expect(page.locator("#list article").first).to_be_visible()
        page.evaluate("path => location.assign(path)", f"/@team/{part(10)}")
        article = opened(page, part(10), 20)
        kept = page.evaluate(PLACE)
        order = parts(page).evaluate_all("all => all.map(one => one.dataset.id)")
        last, moved = keep_down(page, "j", 100)
        assert last["id"] == order[-1] == part(20) and moved == 10
        assert last["pane"] == "detail"
        first, moved = keep_down(page, "k", 100)
        assert first["id"] == order[0] == part(1) and moved == 19
        if size[0] > 1000:
            assert page.evaluate(PLACE) == kept, "the list moved as well"
        # Go on from a reply after a visit to it.
        reply, _ = keep_down(page, "j", 12)
        page.keyboard.press("Enter")
        opened(page, reply["id"], 20)
        page.go_back()
        at(page, f"/@team/{part(10)}", "Conversation")
        article = page.locator(f"#detail [data-id='{reply['id']}'] > article")
        expect(article).to_be_focused()
        tap(page, "j", reply["after"])
    page.set_viewport_size({"width": 1280, "height": 720})


def seed_conversations(world):
    """Add a long branch, many replies and replies whose parent is out of reach."""
    # Number, parent and audience of posts by the team
    posts = [(n, n - 1 if n > 1 else None, "public") for n in range(1, 21)]
    posts += [(100, None, "public")] + [(n, 100, "public") for n in range(101, 171)]
    posts += [(201, None, "direct"), (202, 201, "public")]
    posts += [(203, None, "public"), (204, 203, "public"), (301, 300, "public")]
    uri = "'https://one.test/users/team/statuses/'||200000+"
    afar = "https://peer.test/users/carol/statuses/300"
    rows = ",".join(
        f"({n},{'NULL::text' if parent is None else repr(afar) if parent == 300 else uri + str(parent)},'{audience}')"
        for n, parent, audience in posts
    )
    world.sql(f"""INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
                received_at,audience,content_html)
            SELECT 200300,account_id,'{afar}','https://peer.test/@carol/300',now(),now(),
                'public','<p>Afar</p>' FROM fedis.remote_actors WHERE handle='carol@peer.test';
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
                received_at,audience,source_text,content_html,reply_to_uri)
            SELECT 200000+n,a.id,{uri}n,{uri}n,now(),now(),audience,'-',
                CASE WHEN n IN (202,204) THEN '<p>Answer</p>'
                    ELSE '<p>Part '||n||repeat(' and on',n*7%40)||'</p>' END,parent
            FROM fedis.accounts a, (VALUES {rows}) r(n,parent,audience)
            WHERE a.username='team';""")
    delete(world, 200203)


def part(number):
    return str(200000 + number)


def parts(page):
    """The posts of the open conversation"""
    return page.locator("#detail [data-id]")


def opened(page, number, count):
    """Wait until a conversation is complete and return the chosen post."""
    at(page, f"/@team/{number}", "Conversation")
    expect(parts(page)).to_have_count(count)
    article = page.locator(f"#detail [data-id='{number}'] article")
    expect(article).to_be_focused()
    return article


def rests(page, article, top, why, tries=5):
    """Expect a post at the same height five times. A return may take longer."""
    calm = 0
    for _ in range(tries):
        now = article.bounding_box()["y"]
        calm = calm + 1 if abs(now - top) <= 1 else 0
        if calm == 5:
            return
        page.wait_for_timeout(50)
    raise AssertionError(f"{why}: the post moved from {top} to {now}")


def converse(world, browser, page):
    """Open conversations from a list and by address."""
    seed_conversations(world)
    context = f"**/api/v1/statuses/{part(10)}/context"
    waiting = []
    for size in ((1280, 720), (390, 844)):
        page.set_viewport_size({"width": size[0], "height": size[1]})
        page.goto(FEDIS + "/home")
        at(page, "/home", "Home")
        expect(page.locator("#list article").first).to_be_visible()
        # The rest can take six seconds. Hold it back for as long as it takes.
        page.route(context, lambda route: waiting.append(route))
        page.evaluate(f"location.assign('/@team/{part(10)}')")
        article = opened(page, part(10), 1)
        expect(article).to_be_in_viewport()
        for _ in range(100):
            if waiting:
                break
            page.wait_for_timeout(50)
        page.wait_for_timeout(300)
        top = article.bounding_box()["y"]
        waiting.pop().continue_()
        opened(page, part(10), 20)
        rests(page, article, top, f"late context at {size[0]}")
        expect(page.locator("#list")).to_be_visible(visible=size[0] > 1000)
        page.unroute(context)

        # Go on with a reply far below and return to it.
        reply = page.locator(f"#detail [data-id='{part(15)}'] article")
        link = reply.get_by_role("link").filter(has=page.locator("time"))
        link.evaluate("node => node.scrollIntoView({block: 'center'})")
        page.wait_for_timeout(300)
        top = reply.bounding_box()["y"]
        link.click()
        opened(page, part(15), 20)
        page.go_back()
        at(page, f"/@team/{part(10)}", "Conversation")
        rests(page, reply, top, f"back at {size[0]}", tries=100)
        page.reload()
        expect(parts(page)).to_have_count(20)
        rests(page, reply, top, f"reload at {size[0]}", tries=100)
        focused = "document.activeElement.closest('[data-id]').dataset.id"
        assert page.evaluate(focused) != part(10), "the focus is out of sight"

    page.set_viewport_size({"width": 1280, "height": 720})
    # The identity of a post leads a browser to its page.
    page.goto(f"{FEDIS}/users/team/statuses/{part(1)}")
    at(page, f"/@team/{part(1)}", "Conversation")
    opened(page, part(1), 17)
    expect(page.get_by_text("Reply to @team")).to_have_count(13)
    sides = [parts(page).nth(n).bounding_box()["x"] for n in range(17)]
    assert sides[0] < sides[1] < sides[2] < sides[3] == sides[4] == sides[16]
    inspect(page)
    more = page.get_by_role("link", name="More replies to @team")
    expect(more).to_have_attribute("href", f"/@team/{part(17)}")
    more.press("Enter")
    opened(page, part(17), 20)
    earlier = page.get_by_role("link", name="Show earlier posts")
    expect(earlier).to_have_count(0)
    page.goto(f"{FEDIS}/@team/{part(20)}")
    opened(page, part(20), 17)
    expect(page.locator("#detail")).to_contain_text("No replies yet")
    earlier.press("Enter")
    opened(page, part(4), 20)

    page.goto(f"{FEDIS}/@team/{part(100)}")
    article = opened(page, part(100), 65)
    expect(article).to_contain_text("70 replies")
    expect(page.locator("#detail")).to_contain_text("doesn't show all replies")

    # A boost has no replies of its own.
    bearer = act(page)["access_token"]
    path = f"/api/v1/statuses/{part(10)}/reblog"
    boost = call(page, "POST", path, bearer=bearer)["id"]
    page.goto(f"{FEDIS}/@team/{boost}")
    article = opened(page, boost, 20)
    expect(article).to_contain_text("sam @sam boosted this")

    # Nothing tells a hidden parent from a deleted one.
    pages = []
    for number in (202, 204):
        withheld(page, part(number - 1))
        page.goto(f"{FEDIS}/@team/{part(number)}")
        opened(page, part(number), 1)
        expect(page.locator("#detail")).to_contain_text("No replies yet")
        pages.append(page.locator("#detail").aria_snapshot())
    assert pages[0].replace(part(202), part(204)) == pages[1]

    # The server of this post does not answer. What is known appears anyway.
    page.goto(f"{FEDIS}/@carol@peer.test/{part(300)}")
    expect(parts(page)).to_have_count(2)
    expect(page.locator("#detail")).to_contain_text("Part 301")

    page.route(context, lambda route: route.abort())
    page.goto(f"{FEDIS}/@team/{part(10)}")
    expect(page.locator("#detail")).to_contain_text("Fedis isn't answering.")
    page.unroute(context)
    press(page, "Try again")
    opened(page, part(10), 20)

    visitor = new_context(world, browser).new_page()
    visitor.goto(f"{FEDIS}/@team/{part(10)}")
    opened(visitor, part(10), 20)
    inspect(visitor)
    visitor.context.close()


def seed_profiles(world):
    """Add people from a server that does not answer. One is known well, one was
    forgotten and nobody may see the others."""
    vera = {
        "display_name": "\u0644\u064a\u0644\u0649 " + "Vera" * 40,
        "note": "<p>\u0645\u0631\u062d\u0628\u0627 https://peer.test/"
        + "a" * 200
        + "</p>",
        "url": "https://peer.test/@vera",
        "locked": True,
        "avatar": "https://peer.test/avatar.png",
        "header": "https://peer.test/header.png",
        "followers_count": 1234,
        "following_count": 0,
        "statuses_count": 1,
        "fields": [
            {"name": "R&amp;D", "value": "https://peer.test/vera"},
            {"name": "Long" * 60, "value": "&lt;b&gt;" + "word" * 200},
            {"name": "Script", "value": "javascript:alert(1)"},
        ],
    }
    people = ("vera", "zoe", "mia", "noa", "pia")
    for name in people:
        actor = f"https://peer.test/users/{name}"
        fresh = (
            "now(),'infinity','infinity'"
            if name == "vera"
            else "now()-interval '2 days',NULL,'infinity'"
        )
        world.sql(f"""
            SELECT fedis.cache_actor('{actor}','{name}','peer.test','{actor}#key','unused',
                '{actor}/inbox',NULL);
            INSERT INTO fedis.remote_profiles(subject,handle,details,refreshed,next_lookup,next_outbox)
                SELECT account_id,handle,$body${json.dumps(vera)}$body$,{fresh}
                FROM fedis.remote_actors WHERE handle='{name}@peer.test';""")
    one = "(SELECT account_id FROM fedis.remote_actors WHERE handle='{}@peer.test')".format
    sam = "(SELECT id FROM fedis.accounts WHERE username='sam')"
    afar = "'https://peer.test/users/vera/statuses/'||n"
    world.sql(f"""
        INSERT INTO fedis.local_follows(follower,followed,active)
            VALUES ({sam},{one("vera")},false),({one("vera")},{sam},true);
        INSERT INTO fedis.local_blocks VALUES ({one("noa")},{sam}),({sam},{one("pia")});
        UPDATE fedis.accounts SET suspended=true WHERE id={one("mia")};
        INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
            VALUES ({one("zoe")},{sam},'silence','Drill');
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,content_html)
            SELECT 300000+n,{one("vera")},{afar},{afar},now(),now(),'public','<p>Far '||n||'</p>'
            FROM generate_series(1,45) n;""")


def nobody(page, name, visitor=False):
    """Expect the same words whoever is missing and return them."""
    page.goto(f"{FEDIS}/@{name}")
    at(page, f"/@{name}", f"@{name}")
    main = page.get_by_role("main")
    expect(main).to_contain_text("This profile is gone or not visible to you.")
    search = main.get_by_role("link", name=f"Search for @{name}")
    query = urlencode({"q": "@" + name})
    if visitor:
        expect(main.get_by_role("button", name="Sign in")).to_be_visible()
        expect(search).to_have_count(0)
    else:
        expect(search).to_have_attribute("href", "/search?" + query)
    expect(page.get_by_role("article")).to_have_count(0)
    return main.aria_snapshot().replace(query, "").replace(name, "")


def outlast(context):
    """Visit more than 50 pages in one tab. Firefox forgets the later ones on the way
    back, so their places are gone. They have to open anyway."""
    page = context.new_page()
    for number in range(49):
        page.goto(f"{FEDIS}/about?{number}")
    paths = {
        "/@team": "Posts",
        "/@team/with_replies": "With replies",
        "/@team/media": "Media",
    }

    def arrives(path):
        at(page, path, "@team", "team")
        current = page.locator("#detail nav [aria-current]")
        expect(current).to_have_text(paths[path])
        expect(page.locator("#detail article").first).to_be_visible()
        # The router saves the place after a pause.
        page.wait_for_timeout(200)

    first, *later = paths
    for path in paths:
        page.evaluate("path => location.assign(path)", path)
        arrives(path)
    for path in (later[0], first):
        page.go_back()
        arrives(path)
    for path in later:
        page.go_forward()
        arrives(path)
    page.go_back()
    arrives(later[0])
    page.close()


def profiles(world, browser, context):
    """Open people from here and elsewhere and return to each part of a profile."""
    seed_profiles(world)
    # A tab of its own has the short history that `outlast` does without.
    page = context.new_page()
    detail = page.locator("#detail")
    parts = page.get_by_role("navigation", name="Parts of this profile")
    for size in ((1280, 720), (390, 844)):
        page.set_viewport_size({"width": size[0], "height": size[1]})
        visit_home(page)
        wheel(page, 900)
        beside = page.evaluate(PLACE)
        page.evaluate("location.assign('/@team')")
        expect(at(page, "/@team", "@team", "team")).to_be_focused()
        expect(detail).to_contain_text("You follow this person.")
        # The team's own thread is there, its answer to Carol is not.
        expect(detail.locator(f"[data-id='{part(170)}']")).to_be_visible()
        expect(detail.locator(f"[data-id='{part(301)}']")).to_have_count(0)

        # Another part begins where the last one stood.
        page.evaluate(SCROLL, 60)
        page.wait_for_timeout(200)
        top = parts.bounding_box()["y"]
        for name, path in (("With replies", "with_replies"), ("Media", "media")):
            parts.get_by_role("link", name=name).click()
            at(page, f"/@team/{path}", "@team", "team")
            current = parts.locator("[aria-current]")
            expect(current).to_have_text(name)
            expect(current).to_be_focused()
            rests(page, parts, top, f"{name} at {size[0]}", tries=100)
            first = part(301) if path == "with_replies" else story(STORIES)
            expect(detail.locator(f"[data-id='{first}']")).to_be_visible()

        # Each part has its own place.
        page.evaluate(SCROLL, 3000)
        page.wait_for_timeout(300)
        page.keyboard.press("j")
        page.wait_for_timeout(200)
        chosen = focused(page)
        place = [chosen["id"], detail.locator(":focus").bounding_box()["y"]]
        page.keyboard.press("o")
        at(page, f"/@team/{chosen['id']}", "Conversation")
        page.go_back()
        at(page, "/@team/media", "@team", "team")
        article = detail.locator(f"[data-id='{place[0]}'] > article")
        expect(article).to_be_focused()
        rests(page, article, place[1], f"back to media at {size[0]}", tries=100)
        for name in ("with_replies", None):
            page.go_back()
            at(page, "/@team" + (f"/{name}" if name else ""), "@team", "team")
            expect(detail.locator("article").first).to_be_visible()
            rests(page, parts, top, f"back to {name} at {size[0]}", tries=100)
        page.go_forward()
        page.go_forward()
        at(page, "/@team/media", "@team", "team")
        rests(page, article, place[1], f"forward at {size[0]}", tries=100)
        page.reload()
        at(page, "/@team/media", "@team", "team")
        rests(page, article, place[1], f"reload at {size[0]}", tries=100)
        # Whoever asks for the profile on screen wants to see its beginning.
        page.go_back()
        page.go_back()
        page.evaluate(SCROLL, 700)
        page.wait_for_timeout(200)
        detail.locator("article h2 a").first.evaluate("node => node.click()")
        heading = at(page, "/@team", "@team", "team")
        expect(heading).to_be_focused()
        expect(heading).to_be_in_viewport()
        if size[0] > 1000:
            stays(page, beside, "the list beside a profile")

    page.set_viewport_size({"width": 1280, "height": 720})
    page.goto(f"{FEDIS}/@vera@peer.test")
    expect(detail).to_contain_text("You asked to follow. There is no answer yet.")
    for text in (
        "@vera@peer.test",
        "Follows you.",
        "Approves each new follower.",
        "1 post",
        "0 following",
        "1,234 followers",
        "R&D",
        "<b>word",
        "javascript:alert(1)",
    ):
        expect(detail.locator("header").first).to_contain_text(text)
    field = detail.locator("dd a")
    expect(field).to_have_count(1)
    expect(field).to_have_text("peer.test/vera")
    expect(field).to_have_attribute("href", "https://peer.test/vera")
    original = detail.get_by_role("link", name="Open this profile on peer.test")
    expect(original).to_have_attribute("href", "https://peer.test/@vera")
    # Her server sends no images. Nothing on the page looks broken.
    expect(detail.locator(".avatar svg").first).to_be_visible()
    expect(detail.locator("header").first.locator("img")).to_have_count(0)
    inspect(page)
    leap(page, "End", page.get_by_text("Fedis knows only some posts"))
    expect(detail.locator("[data-id]")).to_have_count(45)
    expect(original).to_have_count(2)

    # What was known of her is too old and her server does not answer.
    page.goto(f"{FEDIS}/@zoe@peer.test")
    at(page, "/@zoe@peer.test", "@zoe@peer.test", "zoe")
    expect(detail).to_contain_text("peer.test didn't send all details.")
    expect(detail).to_contain_text("Moderators limited the reach of this profile.")
    expect(detail).to_contain_text("There are no posts you can see.")
    # Nobody knows her numbers. A zero would be made up.
    expect(detail).not_to_contain_text(re.compile(r"\d"))

    # Nothing tells a block or a suspension from a profile that never existed.
    words = [nobody(page, name + "@peer.test") for name in ("mia", "noa", "pia", "nil")]
    assert words == [words[0]] * 4 and nobody(page, "nil") == words[0]
    inspect(page)

    # A follower sees more than a visitor.
    visitor = new_context(world, browser).new_page()
    number = {audience: world.posts["alex", audience] for audience in AUDIENCES}
    for reader, audiences in ((page, AUDIENCES[:3]), (visitor, AUDIENCES[:2])):
        reader.goto(f"{FEDIS}/@alex/with_replies")
        at(reader, "/@alex/with_replies", "@alex", "alex")
        expect(reader.get_by_text("No older posts")).to_have_count(1)
        found = {
            audience
            for audience, post in number.items()
            if reader.locator(f"#detail [data-id='{post}']").count()
        }
        assert found == set(audiences), f"the profile shows {found}"
        follows = reader.locator("#detail").get_by_text("You follow this person.")
        expect(follows).to_have_count(1 if reader is page else 0)
    inspect(visitor)
    words = [
        nobody(visitor, name + "@peer.test", visitor=True) for name in ("mia", "nil")
    ]
    assert words[0] == words[1], "a hidden profile differs from a missing one"
    for name in ("noa@peer.test", "pia@peer.test"):
        visitor.goto(f"{FEDIS}/@{name}")
        at(visitor, f"/@{name}", "@" + name, name.split("@")[0])
    visitor.context.close()
    page.close()


def versions(world, page):
    """Read the earlier words of a restricted post and return what they show."""
    article = show(page, world.samples["revised"])
    expect(article).to_contain_text("Better words")
    expect(article).to_contain_text("Edited on")
    press(article, "Show earlier versions")
    dialog = page.get_by_role("dialog", name="Earlier versions")
    expect(dialog).to_contain_text("First words")
    expect(dialog).not_to_contain_text("Better words")
    assert loaded(dialog.get_by_role("img", name="Old")).startswith("blob:")
    inspect(page)
    found = dialog.aria_snapshot()
    page.keyboard.press("Escape")
    expect(page.locator("dialog")).to_have_count(0)
    expect(article.get_by_role("button", name="earlier versions")).to_be_focused()
    return found


def measure(world, member):
    """Compare a cold start and a long list with docs/web-client.md#budgets."""
    page = member.context.new_page()
    page.set_viewport_size({"width": 390, "height": 844})
    page.add_init_script(OBSERVE)
    page.add_init_script(ANSWERS)
    cdp = page.context.new_cdp_session(page)
    for command, options in {
        "Network.enable": {},
        "Network.setCacheDisabled": {"cacheDisabled": True},
        "Network.emulateNetworkConditions": {
            "offline": False,
            "latency": 150,
            "downloadThroughput": 200_000,
            "uploadThroughput": 200_000,
        },
        "Emulation.setCPUThrottlingRate": {"rate": 4},
    }.items():
        cdp.send(command, options)
    page.goto(FEDIS + "/home")
    expect(page.get_by_role("article").first).to_be_visible()
    first, asked = page.evaluate("""() => [window.first,
        performance.getEntriesByType("resource")
            .filter(({startTime}) => startTime < window.first)
            .map(({name}) => new URL(name).pathname)
            .filter(path => /^.(api|browser)/.test(path))]""")
    # The unread count follows the live connection. No post waits for either.
    beside = "/api/v2/notifications/unread_count"
    needed = [path for path in asked if path != beside]
    assert needed == ["/browser", "/api/v1/timelines/home"], f"asked for {asked}"
    cdp.send("Network.disable")
    cdp.send("Emulation.setCPUThrottlingRate", {"rate": 1})

    def held():
        cdp.send("HeapProfiler.collectGarbage")
        return cdp.send("Runtime.getHeapUsage")["usedSize"] / 2**20

    before = held()
    while stories(page) < 390:
        wheel(page, 1500)
    wheel(page, -5000)
    shifted = page.evaluate("window.shifted")
    count, few = stories(page), held() - before
    say(
        f"First post after {first / 1000:.2f} s, layout shift {shifted:.4f}, "
        f"{count} posts hold {few:.1f} MiB"
    )
    assert first < 2500, "the first post was late"
    assert shifted == 0, "the page moved by itself"

    # Ten times as many posts pass through the list and back.
    seed_stories(world, STORIES + 1 - 5000, 0)
    top = page.locator("#list [data-id]").first.get_attribute("data-id")
    leap(page, "End", page.get_by_text("No older posts"))
    page.wait_for_timeout(TIDY)
    many = held() - before
    leap(page, "Home", page.locator(f"#list [data-id='{top}']"))
    page.wait_for_timeout(TIDY)
    back = held() - before
    say(f"After 5,000 posts {many:.1f} MiB, back at the top {back:.1f} MiB")
    assert max(many, back) < few + 2, "posts pile up in memory"

    count = stories(page)
    cdp.send("Emulation.setCPUThrottlingRate", {"rate": 4})
    prove_answers(page)
    begin(page)
    for key in "jjjjjkkkkko":
        page.keyboard.press(key)
        page.wait_for_timeout(300)
    expect(page.locator("#detail article").first).to_be_focused()
    page.go_back()
    page.get_by_role("navigation").get_by_role("button").click()
    slowest = page.evaluate("slowest")
    say(f"Slowest answer with {count} posts {slowest} ms")
    assert slowest <= ANSWER, "the page answered late"
    page.close()


def walk(context, kept):
    """Move between pages. Only without the Navigation API does each one load."""
    page = context.new_page()
    page.goto(FEDIS + "/home")
    at(page, "/home", "Home")
    assert page.evaluate("'navigation' in window") == kept
    page.evaluate("() => { window.kept = true; }")

    page.get_by_role("link", name="Search").press("Enter")
    at(page, "/search", "Search")
    assert page.evaluate("window.kept === true") == kept
    if kept:
        expect(page.get_by_role("searchbox")).to_be_focused()
    page.get_by_role("link", name="Inbox").click()
    at(page, "/notifications", "Inbox")
    expect(page.locator("nav").first.locator("[aria-current]")).to_contain_text("Inbox")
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
    # Keys belong to the field that has the focus.
    page.get_by_role("heading", level=1).focus()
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
    # The menu has to fit. Otherwise Chromium moves the page to the link in it.
    page.set_viewport_size({"width": 1280, "height": 420})
    page.evaluate("scrollTo(0, 100)")
    you = page.get_by_role("button", name="@sam")
    you.press("Enter")
    page.get_by_role("link", name="Profile", exact=True).press("Enter")
    place = "[scrollY, document.querySelector('#list').checkVisibility()]"
    expect(at(page, "/@sam", "@sam", "sam")).to_be_focused()
    assert page.evaluate(place) == [100, True]
    page.go_back()
    at(page, "/settings", "Settings")
    expect(page.locator("#detail")).to_have_count(0)
    expect(you).to_be_focused()
    assert page.evaluate(place) == [100, True]
    page.go_forward()
    expect(at(page, "/@sam", "@sam", "sam")).to_be_focused()
    assert page.evaluate(place) == [100, True]
    moving = "getComputedStyle(document.querySelector('#detail')).animationName"
    assert page.evaluate(moving) != "none"
    page.emulate_media(reduced_motion="reduce")
    assert page.evaluate(moving) == "none"
    page.emulate_media(reduced_motion="null")
    page.reload()
    at(page, "/@sam", "@sam", "sam")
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
    page.get_by_role("link", name="Profile", exact=True).press("Enter")
    expect(at(page, "/@sam", "@sam", "sam")).to_be_focused()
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
    withheld(page, "42")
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
          - link /^Inbox/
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
    expect(menu.get_by_role("link", name="Profile", exact=True)).to_be_focused()
    page.keyboard.press("Escape")
    expect(menu).to_be_hidden()
    expect(you).to_be_focused()
    # A phone on its side is too low for the menu, which then scrolls.
    size = page.viewport_size
    for width, height in ((844, 390), (1280, 300), (320, 256)):
        page.set_viewport_size({"width": width, "height": height})
        you.press("Enter")
        expect(menu).to_be_visible()
        for entry in menu.locator("a, button").all():
            entry.scroll_into_view_if_needed()
            expect(entry).to_be_in_viewport(ratio=0.99)
        page.keyboard.press("Escape")
        expect(menu).to_be_hidden()
    page.set_viewport_size(size)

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
    notice = notice_of(page)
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


def elsewhere(world, browser, name, *, prepare=None, **options):
    """Sign somebody in on another computer. Return a page and the calls of a profile."""
    secret = hide(secrets.token_hex(32))
    digest = hashlib.sha256(secret.encode()).hexdigest()
    world.sql(f"""INSERT INTO fedis.browser_grants(digest,user_id,idle_until,ends_at)
        SELECT decode('{digest}','hex'),id,now()+interval '1 day',now()+interval '1 day'
        FROM fedis.users WHERE email='{world.people[name].email}'""")
    context = new_context(world, browser, **options)
    cookie = {"name": "__Host-fedis-web", "value": secret, "url": FEDIS + "/"}
    flags = {"secure": True, "httpOnly": True, "sameSite": "Strict"}
    context.add_cookies([cookie | flags])
    page = context.new_page()
    if prepare:
        prepare(page)
    page.goto(FEDIS + "/settings")
    choice = act(page)

    def caller(profile):
        def write(method, path, body=None):
            bearer = act(page, membership(choice, profile))["access_token"]
            return call(page, method, "/api/v1" + path, body, bearer=bearer)

        return write

    return page, caller


def expire(world, person):
    """End the bearers of a browser that stays signed in."""
    world.sql(f"""UPDATE fedis.issued_tokens SET expires_at=now() WHERE grant_id IN
        (SELECT g.id FROM fedis.browser_grants g JOIN fedis.users u ON u.id=g.user_id
            WHERE u.email='{person.email}')""")


def as_new(page, changes):
    """Show what waits and compare the list with one that was just opened."""
    first = """() => [...document.querySelectorAll("#list [data-id]")].slice(0, 10)
        .map(row => [row.dataset.id, row.querySelector("article").innerText
            .replace(/\\bnow\\b|\\d+ (second|minute)s? ago/, "")])"""
    other = page.context.new_page()
    visit_home(other)
    fresh = page.get_by_role("button", name="new post")
    for _ in range(200):
        if fresh.count():
            fresh.click()
        found, wanted = page.evaluate(first), other.evaluate(first)
        if found == wanted:
            return other.close()
        page.wait_for_timeout(100)
    raise AssertionError(f"after {changes}: {found} instead of {wanted}")


def outpace(world, context, team):
    """Get the replies long before the post they answer. They must stay."""

    def publish(text, parent=None):
        body = {"status": text, "visibility": "public", "in_reply_to_id": parent}
        return team("POST", "/statuses", {k: v for k, v in body.items() if v})["id"]

    def delay(post):
        """Refuse this post once. The store tidies up before the next attempt."""
        refused = []

        def answer(route):
            if refused:
                return route.continue_()
            refused.append(True)
            route.fulfill(status=503, headers={"Retry-After": "2"})

        page.route(f"**/api/v1/statuses/{post}", answer)
        return refused

    question = publish("A question")
    answers = [publish("An answer", question)]
    page = context.new_page()
    refused = delay(question)
    page.goto(f"{FEDIS}/@team/{question}")
    reply = "[data-id='{}']".format
    expect(page.locator(reply(answers[0]))).to_be_visible(timeout=10_000)
    assert refused, "the post was not asked for"
    page.unroute_all()
    refused = delay(question)
    answers.append(publish("Another answer", question))
    expire(world, world.people["sam"])
    expect(page.locator(reply(answers[1]))).to_be_visible(timeout=10_000)
    assert refused, "the post was not asked for again"
    page.close()


def follow_live(world, browser, context):
    """Learn of changes at once and make up for everything that a gap has hidden."""
    desk, caller = elsewhere(world, browser, "alex")
    alex, team = caller("alex"), caller("team")
    sam = world.people["sam"]
    page = context.new_page()
    sockets = []
    page.on("websocket", lambda socket: sockets.append(socket.url))
    page.goto(FEDIS + "/settings")
    words = {"status": "Like this", "visibility": "public"}
    bearer = act(page)["access_token"]
    liked = call(page, "POST", "/api/v1/statuses", words, bearer=bearer)["id"]
    visit_home(page)
    fresh = page.get_by_role("button", name="new post")
    inbox = page.get_by_role("navigation").get_by_role("link", name="Inbox")
    unread = inbox.inner_text()

    (reader,) = alex("GET", "/accounts/search?q=sam")

    def publish(text, write=team, audience="public"):
        body = {"status": text, "visibility": audience}
        return write("POST", "/statuses", body)["id"]

    def lose(edited, deleted):
        """Change posts without an event, as if it was lost."""
        world.sql(f"""UPDATE fedis.posts SET content_html='<p>Edited unseen</p>',
            edited_at=now() WHERE id={edited}""")
        delete(world, deleted)

    first = publish("Live at last")
    expect(fresh).to_have_text("Show 1 new post")
    alex("POST", f"/statuses/{liked}/favourite")
    expect(inbox).not_to_have_text(unread)
    inspect(page)
    expect(in_list(page, first)).to_have_count(0)
    fresh.click()
    expect(in_list(page, first)).to_contain_text("Live at last")
    team("PUT", f"/statuses/{first}", {"status": "Live and edited"})
    expect(in_list(page, first)).to_contain_text("Live and edited")
    team("DELETE", f"/statuses/{first}")
    expect(in_list(page, first)).to_have_count(0)
    address = FEDIS.replace("https", "wss") + "/api/v1/streaming?stream=user"
    assert set(sockets) == {address}, f"the page opened {sockets}"

    old = [publish(f"Number {n}") for n in range(6)]
    private = publish("For followers", alex, "private")
    expect(fresh).to_have_text("Show 7 new posts")
    as_new(page, "seven posts")

    # Nobody can tell the page what happens during a restart. It connects again
    # even if Fedis cannot count what is unread.
    counting = "**/api/v2/notifications/unread_count"
    page.route(counting, lambda route: route.fulfill(status=503))
    serve = world.services[0]
    admin.docker("stop", serve)
    lose(old[0], old[1])
    admin.docker("start", serve)
    expect(in_list(page, old[1])).to_have_count(0, timeout=60_000)
    publish("After the restart")
    as_new(page, "a restart")
    publish("Live without a count", alex)
    expect(fresh).to_have_text("Show 1 new post")
    as_new(page, "a new connection")
    page.unroute(counting)

    count = len(sockets)
    lose(old[2], old[3])
    expire(world, sam)
    expect(in_list(page, old[3])).to_have_count(0, timeout=20_000)
    as_new(page, "the end of a bearer")
    assert len(sockets) > count, "the connection outlived its bearer"

    # The new connection has never carried this post.
    team("DELETE", f"/statuses/{old[2]}")
    expect(in_list(page, old[2])).to_have_count(0)

    outpace(world, context, team)

    # A sleeping computer reads nothing, so Fedis has to give up on it.
    count = len(sockets)
    admin.docker("pause", world.browsers)
    world.sql("""UPDATE fedis.posts SET version=version+1 WHERE id IN (SELECT p.id
        FROM fedis.posts p JOIN fedis.accounts a ON a.id=p.author_id
        WHERE a.username='team' AND p.deleted_at IS NULL ORDER BY p.id LIMIT 400)""")
    lose(old[4], old[5])
    time.sleep(31)
    admin.docker("unpause", world.browsers)
    expect(in_list(page, old[5])).to_have_count(0, timeout=30_000)
    as_new(page, "a long sleep")
    assert len(sockets) > count, "the page trusted a connection from before its sleep"

    # No event says that access has ended. The page finds out when it looks.
    in_list(page, private).locator("a:has(time)").click()
    detail = page.locator("#detail")
    expect(detail).to_contain_text("For followers")
    alex("POST", f"/accounts/{reader['id']}/block")
    expire(world, sam)
    gone = "This post is gone or not visible to you."
    expect(detail).to_contain_text(gone, timeout=20_000)
    expect(in_list(page, private)).to_have_count(0)
    desk.context.close()
    page.close()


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
    page = page.context.new_page()
    page.goto(FEDIS + "/home")
    # The first page alone can be shorter than the way.
    expect(page.locator("#list [data-id]").nth(20)).to_be_attached()
    wheel(page, 4000)
    place = page.evaluate(PLACE)
    page.get_by_role("link", name="Search").click()
    at(page, "/search", "Search")
    page.go_back()
    at(page, "/home", "Home")
    stays(page, place, "back with a new page")
    page.reload()
    stays(page, place, "reload of a new page")
    visit_home(page)
    begin(page)
    # WebKit throws if a page changes its history entry too often.
    here, moved = keep_down(page, "j", 150)
    assert moved == 150, f"j stopped after {moved} posts"
    page.keyboard.press("o")
    expect(page.locator("#detail article").first).to_be_focused()
    page.go_back()
    expect(in_list(page, here["id"])).to_be_focused()
    page.close()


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
    show(page, world.samples["covered"])
    withheld(page, world.samples["photo"])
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
    at(other, "/lists", "Choose a profile")
    inspect(page)
    page.reload()
    at(page, "/home", "Choose a profile")
    other.goto(FEDIS + "/settings")
    at(other, "/settings", "Choose a profile")
    page.get_by_role("main").get_by_role("button", name="@alex").press("Enter")
    expect(at(page, "/home", "Home")).to_be_focused()
    expect(notice_of(page)).to_have_text("You now act for @alex.")
    other.get_by_role("main").get_by_role("button", name="@team").press("Enter")
    at(other, "/settings", "Settings")

    for profile in ("alex", "team"):
        theirs.press("Enter")
        menu = other.get_by_role("group", name="Act for")
        inspect(other)
        menu.get_by_role("button", name="@" + profile).press("Enter")
        expect(theirs).to_have_text("@" + profile)
        expect(at(other, "/settings", "Settings")).to_be_focused()
        notice = notice_of(other)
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


def leave(world, page, other):
    """Sign out in one tab. No tab and no step back shows a profile."""
    photo = f"/@alex/{world.samples['photo']}"
    with page.context.expect_page() as opened:
        # It starts with the profile of this tab.
        page.evaluate("path => { open(path); }", photo)
    viewer = opened.value
    at(viewer, photo, "Conversation")
    source = loaded(viewer.get_by_role("img", name="An umbrella on a bench"))
    # Firefox keeps what a tab has loaded this way, so ask another one.
    assert source.startswith("blob:") and page.evaluate(ALIVE, source)
    # There each step loads a page.
    other.add_init_script("delete window.navigation")
    for tab in (page, other):
        tab.goto(FEDIS + "/home")
        tab.get_by_role("link", name="Lists").click()
        at(tab, "/lists", "Lists")
    sign_out(other)
    expect(viewer.get_by_role("main")).to_contain_text("This post is gone")
    assert not viewer.evaluate(ALIVE, source), "a copy outlived the sign-out"
    viewer.close()
    at(page, "/lists", "Sign in")
    expect(page.get_by_role("main")).to_contain_text("You're signed out.")
    other.go_back()
    at(other, "/lists", "Sign in")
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
    other.goto(FEDIS + "/lists")
    at(other, "/lists", "Sign in")
    code = stumble(page, alex)
    choose(world, page, other)
    choice = act(page)
    assert "access_token" not in choice and len(choice["profiles"]) == 2
    own = act(page, membership(choice, "alex"))["access_token"]
    team = act(other, membership(choice, "team"))["access_token"]
    assert readable(world, page, own) == set(world.posts)
    assert readable(world, other, team) == public
    samples = set(world.samples.values())
    assert home(page, own) == samples | {
        number for post, number in world.posts.items() if post[0] != "team"
    }

    # Alex reads the own words, the team is a stranger.
    article = show(page, world.samples["photo"])
    expect(article).to_contain_text("Followers")
    expect(article).not_to_contain_text("no description")
    article = show(page, world.samples["undescribed"])
    expect(article).to_contain_text("Your image has no description.")
    inspect(page)
    withheld(other, world.samples["photo"])
    world.versions = versions(world, page)
    withheld(other, world.samples["revised"])
    history = f"/api/v1/statuses/{world.samples['revised']}/history"
    team = act(other, membership(choice, "team"))["access_token"]
    call(other, "GET", history, status=404, bearer=team)
    article = show(other, world.strangers["unauthorized"])
    text = "The quoted post is gone or not visible to you."
    expect(article).to_contain_text(text)
    leave(world, page, other)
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
    reader.add_init_script(SILENCE)
    follower = reader.new_page()
    follower.goto(FEDIS)
    sign_in(follower, sam)
    # Sam has one profile and need not choose.
    at(follower, "/", "Home")
    bearer = act(follower)["access_token"]
    assert home(follower, bearer) == samples | set(world.posts.values())
    read_home(world, follower)
    use_keys(world, browser, follower)
    if browser.browser_type.name == "chromium":
        measure(world, follower)
    resist(world, follower)
    look(world, follower)
    look_afar(world, follower)
    read_parts(world, follower)
    assert versions(world, follower) == world.versions
    converse(world, browser, follower)
    profiles(world, browser, reader)
    outlast(reader)
    use_keys_beside(follower)
    follow_live(world, browser, reader)
    # From here on this browser lacks the Navigation API.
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
    # Fedis closes the connection, so the page finds out by itself.
    at(page, "/home", "Sign in")
    expect(page.get_by_role("main")).to_contain_text("You're signed out.")
    if person.passkey:
        press(page, "Sign in with a passkey")
        alert = page.get_by_role("alert")
        expect(alert).to_contain_text("This passkey doesn't work here.")
    enter_password(page, person.email, person.password)
    alert = page.get_by_role("alert")
    expect(alert).to_contain_text("This email address and password don't match.")


def compose(world, browser):
    """Write as Alex and read as a follower, a stranger and a visitor."""
    world.invite("kim", "kim")
    world.sql("""UPDATE fedis.users SET state='active',handoff_digest=NULL,
        handoff_expires_at=NULL WHERE email='kim@one.test'""")
    page = elsewhere(world, browser, "alex")[0]
    follower = elsewhere(world, browser, "sam")[0]
    stranger = elsewhere(world, browser, "kim")[0]
    visitor = new_context(world, browser).new_page()
    text = page.get_by_role("textbox", name="Text")
    main = page.get_by_role("main")
    alert = main.get_by_role("alert")
    you = page.get_by_role("navigation").get_by_role("button")
    before = 0

    def button(name, area=main):
        return area.get_by_role("button", name=name, exact=True)

    def count():
        """Let Alex write on and count what is published, also by the team."""
        world.sql("DELETE FROM fedis.abuse_counts")
        return int(world.sql("SELECT count(*) FROM fedis.posts WHERE local"))

    def begin(value=None):
        nonlocal before
        before = count()
        page.goto(FEDIS + "/publish")
        at(page, "/publish", "Write")
        if value is not None:
            text.fill(value)

    def arrived(notice, posts=1):
        """Expect the page of the new post and return its number."""
        expect(page).to_have_url(re.compile(r"/@alex/\d+$"))
        number = page.url.rpartition("/")[2]
        at(page, f"/@alex/{number}", "Conversation")
        expect(notice_of(page)).to_have_text(notice)
        expect(page.locator(f"#detail [data-id='{number}'] > article")).to_be_focused()
        assert count() == before + posts, "a post is missing or was published twice"
        return number

    def choose_audience(now, name):
        button(now).press("Enter")
        menu = main.get_by_role("group", name="Who can read this")
        # Its explanation belongs to the name of each choice.
        menu.get_by_role("button", name=re.compile(f"^{name}")).press("Enter")

    def act_for(profile):
        you.press("Enter")
        menu = page.get_by_role("group", name="Act for")
        menu.get_by_role("button", name="@" + profile).press("Enter")
        expect(you).to_have_text("@" + profile)

    # Another page hands over a text. Whoever acts for two profiles chooses first.
    before = count()
    parts = {"title": "Rain", "text": "by noon & later", "url": "https://a.test/?b=1#c"}
    share = f"/share?{urlencode(parts)}"
    rain = " ".join(parts.values())
    page.goto(FEDIS + share)
    at(page, share, "Choose a profile")
    main.get_by_role("button", name="@alex").press("Enter")
    at(page, "/publish", "Write")
    expect(text).to_have_value(rain)
    page.reload()
    expect(text).to_have_value(rain)
    for answer, value in (("Keep draft", rain), ("Replace draft", "Sun")):
        page.goto(FEDIS + "/share?text=Sun")
        dialog = page.get_by_role("dialog", name="Replace your draft?")
        expect(dialog).to_be_visible()
        if value == rain:
            inspect(page)
        press(dialog, answer)
        at(page, "/publish", "Write")
        expect(text).to_have_value(value)
    assert count() == before, "opening an address published something"

    # The other profile never sees this text and offers what its editor may do.
    act_for("team")
    at(page, "/publish", "Write")
    expect(text).to_have_value("")
    expect(main).to_contain_text("From @team")
    button("To everyone").press("Enter")
    offers = main.get_by_role("group", name="Who can read this").get_by_role("button")
    expect(offers).to_have_count(2)
    expect(main).not_to_contain_text("Only your followers")
    page.keyboard.press("Escape")
    text.fill("The team decides")
    deny = """INSERT INTO fedis.membership_permissions
        SELECT id,'publish_public',false FROM fedis.account_memberships WHERE role='editor'"""
    # Without the trigger that ends all bearers the page does not know yet.
    world.sql(f"SET session_replication_role=replica; {deny}")
    press(main, "Post publicly")
    expect(alert).to_have_text("Your role on @team doesn't allow this. Ask an owner.")
    expect(button("Post publicly")).to_be_focused()
    # The next bearer brings the new permissions. The audience of this draft is out
    # of reach now, and nobody chooses another one for it.
    world.sql(f"DELETE FROM fedis.membership_permissions; {deny}")
    expect(button("Choose who can read this")).to_be_visible(timeout=20_000)
    press(main, "Post")
    expect(alert).to_have_text("Choose who can read this first.")
    expect(button("Choose who can read this")).to_be_focused()
    inspect(page)
    world.sql("DELETE FROM fedis.membership_permissions")
    assert count() == before
    act_for("alex")
    expect(text).to_have_value("Sun")

    # Alex writes to followers without leaving the keyboard.
    page.goto(FEDIS + "/home")
    expect(page.locator("#list article").first).to_be_visible()
    page.keyboard.press("n")
    at(page, "/publish", "Write")
    expect(text).to_be_focused()
    page.keyboard.press("ControlOrMeta+a")
    page.keyboard.type("Moving on Friday. ")
    reach(page, button("To everyone"), "Shift+Tab")
    page.keyboard.press("Enter")
    reach(page, main.get_by_role("group").get_by_role("button", name="Followers"))
    page.keyboard.press("Enter")
    expect(button("To followers")).to_be_focused()
    expect(main.get_by_label("Who can quote this")).to_have_count(0)
    reach(page, button("Add a warning"))
    page.keyboard.press("Enter")
    warning = main.get_by_role("textbox", name="Warning")
    expect(warning).to_be_focused()
    page.keyboard.press("ControlOrMeta+Enter")
    assert count() == before, "a key in the warning published the text"
    reach(page, text)
    page.keyboard.press("End")
    page.keyboard.type("Boxes welcome.")
    page.keyboard.press("ControlOrMeta+Enter")
    expect(alert).to_contain_text("Say what readers should know")
    expect(warning).to_be_focused()
    inspect(page)
    page.keyboard.type("Heavy things")
    expect(alert).to_have_count(0)
    reach(page, main.get_by_role("checkbox", name="Mark media as sensitive"))
    page.keyboard.press("Space")
    reach(page, text, "Shift+Tab")
    page.keyboard.press("ControlOrMeta+Enter")
    private = arrived("Posted to followers.")
    article = page.locator("#detail article").first
    expect(article).to_contain_text("Followers")
    expect(article).to_contain_text("Heavy things")
    page.go_back()
    at(page, "/home", "Home")
    article = show(follower, private)
    press(article, "Show post")
    expect(article).to_contain_text("Moving on Friday. Boxes welcome.")
    for other in (stranger, visitor):
        withheld(other, private)
    status = act(page, membership(act(page), "alex"))["access_token"]
    status = call(page, "GET", f"/api/v1/statuses/{private}", bearer=status)
    assert status["sensitive"] and status["language"] == "en"

    # Twice as many clicks publish no more. Everybody can read the result.
    wider = "Now everyone can read this"
    for name, audience, label in (
        ("Quiet public", "Posted quietly.", "Post quietly"),
        ("Public", "Posted publicly.", "Post publicly"),
    ):
        begin(f"To all: {name}")
        if name != "Public":
            choose_audience("To everyone", name)
            main.get_by_label("Who can quote this").select_option("nobody")
            main.get_by_label("Language").select_option("de")
            expect(text).to_have_attribute("lang", "de")
            # A wider audience says who can read the text now.
            choose_audience("To everyone, quietly", "Public")
            expect(main).to_contain_text(wider)
            # The last word counts, also for the empty draft beside the new post.
            choose_audience("To everyone", "Followers")
            choose_audience("To followers", name)
            expect(main).to_contain_text(wider)
        button(label).dblclick()
        number = arrived(audience)
        expect(text).to_have_value("")
        expect(main).not_to_contain_text(wider)
        for reader in (follower, stranger, visitor):
            article = show(reader, number)
            expect(article).to_contain_text(f"To all: {name}")
            expect(article.locator(".audience")).to_have_text(name)
        policy = f"SELECT quote_policy FROM fedis.quote_policies WHERE post_id={number}"
        assert world.sql(policy) == ("" if name == "Public" else "nobody")
    local = "/api/v1/timelines/public?local=true"
    listed = {status["content"] for status in call(visitor, "GET", local)}
    assert "<p>To all: Public</p>" in listed
    assert "<p>To all: Quiet public</p>" not in listed

    doubt = "Fedis hasn't confirmed this post."
    silence = "Fedis isn't answering. Your text is still here."

    # No request arrives. The text stays, also while the page is loaded again.
    begin("Out of reach")
    everything = FEDIS + "/api/v1/statuses"
    page.route(everything, lambda route: route.abort())
    press(main, "Post publicly")
    expect(alert).to_have_text(silence)
    expect(button("Post publicly")).to_be_focused()
    expect(main).to_contain_text(doubt)
    inspect(page)
    page.unroute(everything)
    assert count() == before
    page.reload()
    expect(text).to_have_value("Out of reach")
    expect(main).to_contain_text(doubt)
    press(main, "Post publicly")
    arrived("Posted publicly.")

    # The answer is lost. The second attempt finds the post, even if Fedis has
    # forgotten the key after an hour.
    for forgotten in (False, True):
        begin(f"@Sam is ＃日本 out? https://a.test/x?b=1&c=2#d {forgotten}")
        page.evaluate(LOSE)
        press(main, "Post publicly")
        expect(alert).to_have_text(silence)
        assert count() == before + 1
        if forgotten:
            world.sql("DELETE FROM fedis.publish_keys")
            page.evaluate(AGE)
            page.reload()
        press(main, "Post publicly")
        arrived("Posted publicly.")

    # The post was deleted elsewhere. Its key must not hold this text back.
    begin("Deleted elsewhere")
    page.evaluate(LOSE)
    press(main, "Post publicly")
    expect(alert).to_have_text(silence)
    own = act(page, membership(act(page), "alex"))["access_token"]
    number = world.sql("SELECT max(id) FROM fedis.posts WHERE local")
    call(page, "DELETE", f"/api/v1/statuses/{number}", bearer=own)
    press(main, "Post publicly")
    expect(alert).to_contain_text("doesn't allow this")
    press(main, "Post publicly")
    arrived("Posted publicly.", posts=2)

    # Whoever has changed the text learns that the earlier one is out.
    begin("Dinner at six")
    page.evaluate(LOSE)
    press(main, "Post publicly")
    expect(alert).to_have_text(silence)
    text.fill("Dinner at seven")
    press(main, "Post publicly")
    expect(alert).to_contain_text("Fedis has already published a version of this.")
    expect(text).to_have_value("Dinner at seven")
    assert count() == before + 1
    inspect(page)
    link = alert.get_by_role("link")
    expect(
        show(visitor, link.get_attribute("href").rpartition("/")[2])
    ).to_contain_text("Dinner at six")
    press(main, "Post publicly")
    arrived("Posted publicly.", posts=2)

    # After an hour a similar post proves nothing. Fedis removes tracking itself.
    begin("Read https://a.test/?utm_source=x&b=1")
    page.evaluate(LOSE)
    press(main, "Post publicly")
    expect(alert).to_have_text(silence)
    world.sql("DELETE FROM fedis.publish_keys")
    page.evaluate(AGE)
    page.reload()
    press(main, "Post publicly")
    expect(alert).to_contain_text("Compare it before you post again.")
    expect(text).to_have_value("Read https://a.test/?utm_source=x&b=1")
    assert count() == before + 1

    # Whoever goes on reading learns the result there.
    begin("Slowly")
    page.route(
        everything, lambda route: (page.wait_for_timeout(1000), route.continue_())
    )
    press(main, "Post publicly")
    expect(button("Posting…")).to_be_visible()
    page.get_by_role("link", name="Home", exact=True).click()
    at(page, "/home", "Home")
    expect(notice_of(page)).to_have_text("Posted publicly.")
    at(page, "/home", "Home")
    assert count() == before + 1

    # A profile opens beside the composer or covers it. It stays as well.
    for wide in (True, False):
        begin(f"On the side, {wide}")
        press(main, "Post publicly")
        expect(button("Posting…")).to_be_visible()
        if not wide:
            page.set_viewport_size({"width": 390, "height": 844})
        you.press("Enter")
        page.get_by_role("link", name="Profile", exact=True).press("Enter")
        at(page, "/@alex", "@alex", "alex")
        expect(notice_of(page)).to_have_text("Posted publicly.")
        at(page, "/@alex", "@alex", "alex")
        page.go_back()
        at(page, "/publish", "Write")
        expect(text).to_have_value("")
        page.set_viewport_size({"width": 1280, "height": 720})
        assert count() == before + 1

    # Another profile cancels a request. The text waits for the next attempt.
    begin("Interrupted")
    page.evaluate(HANG)
    press(main, "Post publicly")
    expect(button("Posting…")).to_be_visible()
    act_for("team")
    expect(text).to_have_value("The team decides")
    act_for("alex")
    expect(text).to_have_value("Interrupted")
    expect(main).to_contain_text(doubt)
    assert count() == before

    # A shared text takes the place of one that is on its way.
    begin("On its way")
    press(main, "Post publicly")
    expect(button("Posting…")).to_be_visible()
    page.evaluate("() => { location.assign('/share?text=Meanwhile'); }")
    press(page.get_by_role("dialog", name="Replace your draft?"), "Replace draft")
    at(page, "/publish", "Write")
    expect(notice_of(page)).to_have_text("Posted publicly.")
    expect(text).to_have_value("Meanwhile")
    expect(button("Post publicly")).to_be_visible()
    expect(main).not_to_contain_text(doubt)
    page.unroute(everything)
    assert count() == before + 1

    # Fedis accepts a language that browsers have no name for.
    own = act(page, membership(act(page), "alex"))["access_token"]
    for language in ("zh-cmn", None):
        defaults = {"source": {"language": language}}
        path = "/api/v1/accounts/update_credentials"
        call(page, "PATCH", path, defaults, bearer=own)
        if language:
            begin("")
            press(main, "Post publicly")
            expect(alert).to_have_text("Write something first.")
            page.reload()
            expect(main.get_by_label("Language")).to_have_value(language)
            own = act(page, membership(act(page), "alex"))["access_token"]

    # Fedis refuses what this page cannot know and too much in one minute.
    begin()
    text.evaluate("""node => {
        node.value = "zero\\0width";
        node.dispatchEvent(new InputEvent("input", { bubbles: true }));
    }""")
    press(main, "Post publicly")
    expect(alert).to_have_text("Fedis didn't accept this. Check it and try again.")
    expect(main).not_to_contain_text(doubt)
    text.fill("Once more")
    world.sql("DELETE FROM fedis.abuse_counts")
    own = act(page, membership(act(page), "alex"))["access_token"]
    call(page, "POST", "/api/v1/statuses", {"status": ""}, status=422, bearer=own)
    status = {"status": "Ahead", "visibility": "public"}
    call(page, "POST", "/api/v1/statuses", status, bearer=own)
    world.sql("UPDATE fedis.abuse_counts SET hits=1000000")
    press(main, "Post publicly")
    expect(alert).to_have_text(
        re.compile(
            r"^That was a lot in one minute\. Try again in \d+ (second|minute)s?\.$"
        )
    )
    expect(text).to_have_value("Once more")
    assert count() == before + 1

    # Page and server count alike.
    link = "https://a.test/" + "b" * 80
    for sample in ("x", "🦊", "👩‍🚀", "e\u0301", f"{link}\n", "\u3000"):
        begin()
        filler = "a" * 4800 + sample
        text.fill(filler)
        left = main.locator("p").filter(has_text=re.compile(r"^\d+ characters left$"))
        rest = int(left.inner_text().split()[0])
        own = act(page, membership(act(page), "alex"))["access_token"]
        # A link would swallow what follows it, so the filler comes first.
        for more, code, words in (
            (rest + 1, 422, "1 character too many"),
            (rest, 200, "0 characters left"),
        ):
            value = "a" * more + filler
            text.fill(value)
            expect(main.locator("p").filter(has_text=words).first).to_be_visible()
            body = {"status": value, "visibility": "unlisted"}
            call(page, "POST", "/api/v1/statuses", body, status=code, bearer=own)
            if code == 422:
                press(main, "Post publicly")
                expect(alert).to_have_text("This is too long by 1 character.")
                expect(text).to_be_focused()
        press(main, "Post publicly")
        arrived("Posted publicly.", posts=2)

    # Nobody discards a text without a question.
    begin("Never mind")
    press(main, "Discard draft")
    dialog = page.get_by_role("dialog", name="Discard draft?")
    press(dialog, "Keep writing")
    expect(dialog).to_have_count(0)
    expect(button("Discard draft")).to_be_focused()
    expect(text).to_have_value("Never mind")
    press(main, "Discard draft")
    press(dialog, "Discard draft")
    expect(text).to_have_value("")
    expect(text).to_be_focused()

    # The same page in German on a phone
    begin("Not yet")
    choose_audience("To everyone", "Followers")
    page.set_viewport_size({"width": 390, "height": 844})
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.reload()
    at(page, "/publish", "Schreiben")
    expect(button("An Follower posten")).to_be_visible()
    press(main, "Warnung hinzufügen")
    inspect(page)
    page.evaluate("localStorage.removeItem('fedis-language')")
    page.set_viewport_size({"width": 1280, "height": 720})
    page.reload()

    # Without the Navigation API each step loads a page.
    page.context.add_init_script("delete window.navigation")
    tab = page.context.new_page()
    tab.goto(FEDIS + "/share?text=An%20older%20browser")
    main = tab.get_by_role("main")
    main.get_by_role("button", name="@alex").or_(
        main.get_by_role("textbox", name="Text")
    ).wait_for()
    if button("Post publicly", main).count() == 0:
        main.get_by_role("button", name="@alex").press("Enter")
    at(tab, "/publish", "Write")
    expect(main.get_by_role("textbox", name="Text")).to_have_value("An older browser")
    press(main, "Post publicly")
    expect(tab).to_have_url(re.compile(r"/@alex/\d+$"))
    expect(main.get_by_role("article").first).to_contain_text("An older browser")
    tab.close()

    # A sign-out asks first and leaves nothing behind.
    drafts = "sessionStorage.getItem('fedis-drafts')"
    main = page.get_by_role("main")
    assert "Not yet" in page.evaluate(drafts)
    for answer in ("Cancel", "Sign out and discard"):
        you.press("Enter")
        press(page, "Sign out")
        dialog = page.get_by_role("dialog", name="Discard your draft?")
        expect(dialog).to_be_visible()
        press(dialog, answer)
        expect(dialog).to_have_count(0)
        if answer == "Cancel":
            expect(text).to_have_value("Not yet")
    at(page, "/", "one.test")
    assert page.evaluate(drafts) is None, "a text outlived the sign-out"
    for context in {one.context for one in (page, follower, stranger, visitor)}:
        context.close()


def reply(world, browser):
    """Answer Sam as Alex, who does not follow Sam, and read it as Sam and Kim."""
    world.invite("kim", "kim")
    world.sql("""UPDATE fedis.users SET state='active',handoff_digest=NULL,
        handoff_expires_at=NULL WHERE email='kim@one.test'""")
    page = elsewhere(world, browser, "alex")[0]
    asker, caller = elsewhere(world, browser, "sam")
    sam = caller("sam")
    reader, caller = elsewhere(world, browser, "kim")
    kim = caller("kim")
    visitor = new_context(world, browser).new_page()
    people = "SELECT id FROM fedis.{} WHERE {}"
    ids = {
        name: world.sql(people.format("accounts", f"username='{name}'"))
        for name in ("alex", "sam", "kim")
    }
    ids["carol"] = world.sql(
        "SELECT account_id FROM fedis.remote_actors WHERE handle='carol@peer.test'"
    )
    main = page.get_by_role("main")
    text = page.get_by_role("textbox", name="Text")
    alert = main.get_by_role("alert")
    parent = page.get_by_role("article", name="The post you answer")
    offers = page.get_by_role("listbox", name="Suggestions")

    def button(name):
        return main.get_by_role("button", name=name, exact=True)

    def ask(words, audience="public", to=(), write=sam):
        """Publish something to answer and return its number."""
        world.sql("DELETE FROM fedis.abuse_counts")
        body = {"status": words, "visibility": audience}
        if to:
            body["recipient_ids"] = [ids[name] for name in to]
        return write("POST", "/statuses", body)["id"]

    def answer(number, author="sam"):
        """Open the page of a post and answer it by keyboard."""
        path = f"/@{author}/{number}"
        page.goto(FEDIS + path)
        at(page, path, "Conversation")
        expect(page.locator(f"[data-id='{number}'] > article")).to_be_focused()
        page.keyboard.press("r")
        at(page, f"/publish?reply={number}", f"Reply to @{author}")
        expect(text).to_be_focused()

    def arrived(notice, number):
        """Expect the answer below what it answers and return its number."""
        expect(page).to_have_url(re.compile(r"/@alex/\d+$"))
        answer = page.url.rpartition("/")[2]
        expect(notice_of(page)).to_have_text(notice)
        rows = page.locator("#detail [data-id]")
        expect(rows).to_have_count(2)
        expect(rows.first).to_have_attribute("data-id", number)
        return answer

    def choose_audience(now, name):
        button(now).press("Enter")
        menu = main.get_by_role("group", name="Who can read this")
        menu.get_by_role("button", name=re.compile(f"^{name}")).press("Enter")

    def alerts(name, number):
        return world.sql(f"""SELECT count(*) FROM fedis.notifications
            WHERE recipient_id={ids[name]} AND kind='mention' AND post_id={number}""")

    def sent(number):
        """Count what has gone out to Carol's own inbox."""
        return world.sql(f"""SELECT count(*) FROM fedis.deliveries d
            JOIN fedis.post_events e ON e.id=d.event
            JOIN fedis.delivery_recipients r ON r.delivery=d.id
            WHERE e.post_id={number} AND r.recipient={ids["carol"]} AND r.personal""")

    page.goto(FEDIS + "/publish")
    main.get_by_role("button", name="@alex").press("Enter")
    at(page, "/publish", "Write")
    wider = "More people can read this than the post you answer."

    # Everybody in a public conversation is named and hears of the answer.
    asked = ask("Who has the key, @alex or @kim?")
    answer(asked)
    expect(text).to_have_value("@sam @kim ")
    expect(button("To everyone")).to_be_visible()
    expect(parent).to_contain_text("Who has the key")
    expect(parent.get_by_role("link", name="Reply")).to_have_count(0)
    page.keyboard.press("ControlOrMeta+Enter")
    expect(alert).to_have_text("Write something first.")
    page.keyboard.type("Under the mat.")
    inspect(page)
    page.keyboard.press("ControlOrMeta+Enter")
    number = arrived("Posted publicly.", asked)
    for name in ("sam", "kim"):
        admin.wait_for(lambda name=name: alerts(name, number) == "1")
    visitor.goto(f"{FEDIS}/@alex/{number}")
    expect(visitor.get_by_role("article")).to_have_count(2)
    expect(visitor.get_by_role("link", name="Reply")).to_have_count(0)

    # A quiet post starts a quiet answer. Anything wider says so.
    asked = ask("Quietly?", "unlisted")
    answer(asked)
    expect(button("To everyone, quietly")).to_be_visible()
    expect(main).not_to_contain_text(wider)
    choose_audience("To everyone, quietly", "Public")
    expect(main).to_contain_text(wider)
    choose_audience("To everyone", "Quiet public")
    expect(main).not_to_contain_text(wider)
    text.press("End")
    page.keyboard.type("Yes")
    press(main, "Post quietly")
    arrived("Posted quietly.", asked)

    # Carol writes to followers, and Alex is one. The own followers are others,
    # so Carol stays a reader by name.
    afar = world.sql("""INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
            received_at,audience,content_html)
        SELECT (SELECT max(id)+1 FROM fedis.posts),account_id,'https://peer.test/notes/3',
            'https://peer.test/@carol/3',now(),now(),'followers','<p>Tea?</p>'
        FROM fedis.remote_actors WHERE handle='carol@peer.test' RETURNING id""")
    answer(afar, "carol@peer.test")
    expect(text).to_have_value("@carol@peer.test ")
    expect(button("To followers")).to_be_visible()
    expect(button("Remove @carol@peer.test")).to_be_visible()
    text.press("End")
    page.keyboard.type("Gladly, @kim")
    expect(main).to_contain_text("only if they follow you")
    inspect(page)
    press(main, "Post to followers")
    number = arrived("Posted to followers.", afar)
    granted = "SELECT count(*) FROM fedis.post_recipients WHERE granted AND post_id="
    assert world.sql(granted + number) == "1"
    withheld(reader, number)

    # Sam wrote to followers and to Alex, who is none. The answer is for Sam alone.
    asked = ask("Only for you", "private", ["alex"])
    answer(asked)
    expect(text).to_have_value("")
    expect(button("Private mention")).to_be_visible()
    choose_audience("Private mention", "Followers")
    expect(text).to_have_value("@sam ")
    expect(main).to_contain_text(wider)
    choose_audience("To followers", "Private mention")
    text.fill("Ask @kim and @nobody.")
    expect(main).to_contain_text("only named and can't read this")
    started = page.evaluate(IDLE)
    assert started == 0, f"the page started {started} timers by itself"
    inspect(page)
    button("Add @nobody").press("Enter")
    expect(alert).to_have_text("Fedis can't find @nobody. Check the name.")
    expect(text).to_be_focused()
    press(main, "Send to @sam")
    number = arrived("Sent to @sam.", asked)
    withheld(reader, number)
    asker.goto(f"{FEDIS}/@alex/{number}")
    expect(asker.get_by_role("article").nth(1)).to_contain_text("Ask @kim and")

    # A conversation across servers. One leaves and somebody else is added.
    asked = ask("Dinner at six?", "direct", ["alex", "carol"])
    answer(asked)
    button("Remove @carol@peer.test").press("Enter")
    expect(text).to_be_focused()
    page.keyboard.type("Come along @kim")
    button("Add @kim").press("Enter")
    expect(button("Remove @kim")).to_be_visible()
    expect(main).not_to_contain_text("only named")
    page.reload()
    expect(text).to_have_value("Come along @kim")
    expect(button("Remove @kim")).to_be_visible()
    press(main, "Send to 2 people")
    number = arrived("Sent to 2 people.", asked)
    mentions = kim("GET", f"/statuses/{number}")["mentions"]
    assert {one["acct"] for one in mentions} == {"sam", "kim"}
    assert sent(number) == "0", "the answer went to somebody who was removed"
    # Kim cannot see the question. Carol gets the next answer again.
    assert kim("GET", f"/statuses/{number}")["in_reply_to_id"] is None
    answer(asked)
    page.keyboard.type("At seven")
    press(main, "Send to 2 people")
    number = arrived("Sent to 2 people.", asked)
    admin.wait_for(lambda: sent(number) == "1")

    # A new private mention begins without anybody.
    page.goto(FEDIS + "/publish")
    expect(text).to_be_visible()
    page.wait_for_timeout(600)
    started = page.evaluate(IDLE)
    assert started == 0, f"an empty page started {started} timers by itself"
    choose_audience("To everyone", "Private mention")
    text.fill("Hello")
    press(main, "Send")
    expect(alert).to_have_text("Add who should read this first.")
    inspect(page)

    # Typing goes on while the search is slow or fails.
    pattern = re.compile(r"/api/v1/accounts/search")
    waiting = []
    page.route(pattern, waiting.append)
    text.fill("")
    page.keyboard.type("@ki")
    admin.wait_for(lambda: page.wait_for_timeout(50) or waiting)
    page.keyboard.type("m, hello")
    expect(text).to_have_value("@kim, hello")
    page.unroute(pattern)
    page.route(pattern, lambda route: route.fulfill(status=503, body="{}"))
    page.keyboard.type(" @sa")
    page.wait_for_timeout(600)
    expect(offers).to_have_count(0)
    page.keyboard.type("m!")
    expect(text).to_have_value("@kim, hello @sam!")
    page.unroute(pattern)

    # The arrow keys choose a name or a hashtag. Without them Enter begins a line.
    ask("It stays dry #rainless")
    text.fill("")
    page.keyboard.type("Hi @ki")
    option = offers.get_by_role("option")
    expect(option).to_have_text(re.compile("@kim"))
    inspect(page)
    page.keyboard.press("Enter")
    expect(offers).to_have_count(0)
    page.keyboard.type("@ki")
    expect(option).to_be_visible()
    page.keyboard.press("ArrowDown")
    expect(option).to_have_attribute("aria-selected", "true")
    page.keyboard.press("Enter")
    expect(text).to_have_value("Hi @ki\n@kim ")
    page.keyboard.type("#rainl")
    expect(option).to_have_text("#rainless")
    page.keyboard.press("Escape")
    expect(offers).to_have_count(0)
    page.keyboard.type("e")
    page.wait_for_timeout(400)
    expect(offers).to_have_count(0)
    page.keyboard.type(" #rainl")
    option.click()
    expect(text).to_be_focused()
    expect(text).to_have_value("Hi @ki\n@kim #rainle #rainless ")

    # An answer replaces another draft only after a question.
    asked = ask("Still there?")
    path = f"/publish?reply={asked}"
    for choice in ("Keep draft", "Replace draft"):
        page.goto(FEDIS + path)
        dialog = page.get_by_role("dialog", name="Replace your draft?")
        expect(dialog).to_be_visible()
        press(dialog, choice)
        if choice == "Keep draft":
            at(page, "/publish", "Write")
            expect(text).to_have_value(re.compile("^Hi @ki"))
    at(page, path, "Reply to @sam")
    expect(text).to_have_value("@sam ")
    text.press("End")
    page.keyboard.type("Yes, still")
    # The page of a new text shows it as what it is.
    page.goto(FEDIS + "/publish")
    at(page, "/publish", "Reply to @sam")
    expect(parent).to_contain_text("Still there?")
    expect(text).to_have_value("@sam Yes, still")

    # The post goes while somebody answers it. The refusal leads to a look at it.
    sam("DELETE", f"/statuses/{asked}")
    press(main, "Post publicly")
    expect(alert).to_contain_text("Fedis didn't accept this.")
    expect(main).to_contain_text("The post you answer is gone")
    expect(parent).to_have_count(0)
    inspect(page)
    press(main, "Post without it")
    at(page, "/publish", "Write")
    press(main, "Post publicly")
    expect(page).to_have_url(re.compile(r"/@alex/\d+$"))
    expect(page.locator("#detail article")).to_have_count(1)
    expect(notice_of(page)).to_have_text("Posted publicly.")
    page.goto(FEDIS + path)
    expect(main).to_contain_text("This post is gone or not visible to you.")
    page.goto(FEDIS + "/publish")
    at(page, "/publish", "Write")
    expect(text).to_have_value("")

    # A list answers as well. Without words the names alone are no draft.
    page.goto(FEDIS + "/home")
    link = page.locator("#list article").first.get_by_role("link", name="Reply")
    link.click()
    expect(main.get_by_role("heading", level=1)).to_contain_text("Reply to @")
    page.go_back()
    at(page, "/home", "Home")
    page.keyboard.press("n")
    at(page, "/publish", "Write")
    expect(text).to_have_value("")
    for context in {one.context for one in (page, asker, reader, visitor)}:
        context.close()


def quote(world, browser):
    """Quote Alex as Sam and decide about it as Alex, while Kim and a visitor read."""
    world.invite("kim", "kim")
    world.sql("""UPDATE fedis.users SET state='active',handoff_digest=NULL,
        handoff_expires_at=NULL WHERE email='kim@one.test'""")
    page, caller = elsewhere(world, browser, "sam")
    sam = caller("sam")
    author, caller = elsewhere(world, browser, "alex")
    alex, team = caller("alex"), caller("team")
    reader, caller = elsewhere(world, browser, "kim")
    kim = caller("kim")
    visitor = new_context(world, browser).new_page()
    main = page.get_by_role("main")
    text = page.get_by_role("textbox", name="Text")
    menu = main.get_by_role("group", name="Who can read this")
    decisions = re.compile("^(Allow|Refuse|Withdraw) quote$")
    waiting = "This quote is waiting for approval by the quoted person."

    def publish(write, words, **options):
        world.sql("DELETE FROM fedis.abuse_counts")
        body = {"status": words, "visibility": "public"} | options
        return write("POST", "/statuses", body)["id"]

    def show_post(tab, name, number):
        path = f"/@{name}/{number}"
        tab.goto(FEDIS + path)
        at(tab, path, "Conversation")
        chosen = tab.locator(f"[data-id='{number}'] > article")
        expect(chosen).to_be_visible()
        return chosen

    def target_of(chosen):
        return chosen.get_by_role("article", name="Quoted post")

    def alerts():
        return world.sql("""SELECT count(*) FROM fedis.notifications n
            JOIN fedis.accounts a ON a.id=n.recipient_id
            JOIN fedis.accounts s ON s.id=n.sender_id
            WHERE (s.username,a.username,n.kind)=('sam','alex','quote')""")

    author.goto(FEDIS + "/publish")
    author.get_by_role("main").get_by_role("button", name="@alex").press("Enter")
    at(author, "/publish", "Write")

    # A quote begins with a key. It names who decides and shows the post.
    original = publish(alex, "The tide is in")
    show_post(page, "alex", original)
    page.keyboard.press("q")
    at(page, f"/publish?quote={original}", "Quote @alex")
    expect(text).to_be_focused()
    expect(target_of(main)).to_contain_text("The tide is in")
    expect(main).to_contain_text("@alex decides whether the post appears here.")
    main.get_by_role("button", name=re.compile("^To everyone")).press("Enter")
    # Alex has to read the quote to decide about it.
    expect(menu.get_by_role("button")).to_have_count(2)
    page.keyboard.press("Escape")
    page.keyboard.press("Escape")
    text.focus()
    page.keyboard.press("ControlOrMeta+Enter")
    expect(main.get_by_role("alert")).to_have_text("Write something first.")
    page.keyboard.type("Take the boat")
    inspect(page)
    page.keyboard.press("ControlOrMeta+Enter")
    expect(page).to_have_url(re.compile(r"/@sam/\d+$"))
    asked = page.url.rpartition("/")[2]
    expect(notice_of(page)).to_have_text("Posted publicly.")

    # Until Alex decides, nobody else learns which post it is.
    admin.wait_for(lambda: alerts() == "1")
    for tab, write in ((page, sam), (reader, kim), (visitor, None)):
        chosen = show_post(tab, "sam", asked)
        expect(chosen).to_contain_text(waiting)
        expect(chosen).to_contain_text("Take the boat")
        expect(chosen).not_to_contain_text("The tide is in")
        expect(chosen.get_by_role("button", name=decisions)).to_have_count(0)
        status = write and write("GET", f"/statuses/{asked}")
        assert original not in json.dumps(status), "a pending quote names its post"
    expect(visitor.get_by_role("link", name="Quote", exact=True)).to_have_count(0)
    chosen = show_post(author, "sam", asked)
    expect(chosen).to_contain_text("@sam would like to quote your post.")
    expect(target_of(chosen)).to_contain_text("The tide is in")
    inspect(author)
    # Another tab of Alex still shows the question later.
    late = author.context.new_page()
    question = show_post(late, "sam", asked)
    question.get_by_role("button", name="Allow quote").wait_for()
    chosen.get_by_role("button", name="Allow quote").press("Enter")
    expect(notice_of(author)).to_have_text("Quote allowed.")
    expect(chosen.get_by_role("button", name="Allow quote")).to_have_count(0)
    assert author.evaluate("document.activeElement.className").startswith("quote")
    for tab in (page, reader, visitor):
        expect(target_of(show_post(tab, "sam", asked))).to_contain_text(
            "The tide is in"
        )
    question.get_by_role("button", name="Allow quote").press("Enter")
    expect(notice_of(late)).to_have_text(
        "Somebody has already decided about this quote."
    )
    late.close()
    assert alerts() == "1", "an approval alerted again"

    # Only the author can take it back, after a question.
    expect(page.get_by_role("button", name=decisions)).to_have_count(0)
    for answer in ("Cancel", "Withdraw quote"):
        chosen.get_by_role("button", name="Withdraw quote").press("Enter")
        dialog = author.get_by_role("dialog", name="Withdraw this quote?")
        expect(dialog).to_be_visible()
        if answer == "Cancel":
            inspect(author)
        press(dialog, answer)
        expect(dialog).to_have_count(0)
    expect(notice_of(author)).to_have_text("Quote withdrawn.")
    gone = "The quoted person withdrew this quote."
    for tab in (author, page, reader, visitor):
        chosen = show_post(tab, "sam", asked)
        expect(chosen).to_contain_text(gone)
        expect(chosen).not_to_contain_text("The tide is in")
    assert alerts() == "0"

    # A refusal is final as well.
    asked = publish(sam, "Once more", quoted_status_id=original)
    chosen = show_post(author, "sam", asked)
    refusal = author.get_by_role("dialog", name="Refuse this quote?")

    def lose(route):
        route.fetch()
        route.abort()

    # First nothing arrives, then only the answer is lost.
    for handle, notice in (
        (lambda route: route.abort(), "Fedis isn't answering."),
        (lose, "Quote refused."),
    ):
        author.route("**/quote/deny", handle)
        chosen.get_by_role("button", name="Refuse quote").press("Enter")
        press(refusal, "Refuse quote")
        expect(notice_of(author)).to_have_text(notice)
        author.unroute("**/quote/deny")
    refused = "The quoted person didn't allow this quote."
    for tab in (author, page, visitor):
        chosen = show_post(tab, "sam", asked)
        expect(chosen).to_contain_text(refused)
        expect(chosen.get_by_role("button", name=decisions)).to_have_count(0)

    # Alex edits for the team, but may not touch its public posts any more.
    ours = publish(team, "The team rows")
    asked = publish(kim, "Who steers?", quoted_status_id=ours)
    assert "decisions" in team("GET", f"/statuses/{asked}")["quote"]
    world.sql("""SET session_replication_role=replica;
        INSERT INTO fedis.membership_permissions
            SELECT m.id,'edit_public',false FROM fedis.account_memberships m
            JOIN fedis.accounts a ON a.id=m.account_id WHERE a.username='team' AND m.role='editor'""")
    hidden = {"state": "pending", "quoted_status": None}
    assert team("GET", f"/statuses/{asked}")["quote"] == hidden

    # An open post needs no approval and suits every audience.
    free = publish(alex, "Help yourself", quote_policy="public")
    page.goto(f"{FEDIS}/publish?quote={free}")
    at(page, f"/publish?quote={free}", "Quote @alex")
    expect(main).not_to_contain_text("decides whether")
    text.fill("Thank you")
    # Another post takes its place only after a question.
    page.goto(f"{FEDIS}/publish?quote={original}")
    dialog = page.get_by_role("dialog", name="Replace your draft?")
    expect(dialog).to_contain_text("The quote would take its place.")
    press(dialog, "Keep draft")
    at(page, "/publish", "Quote @alex")
    expect(target_of(main)).to_contain_text("Help yourself")
    expect(text).to_have_value("Thank you")
    press(main, "Post publicly")
    expect(page).to_have_url(re.compile(r"/@sam/\d+$"))
    expect(target_of(main)).to_contain_text("Help yourself")
    published = page.url.rpartition("/")[2]
    # Without the quoted post the words of the quote stay.
    alex("DELETE", f"/statuses/{free}")
    chosen = show_post(visitor, "sam", published)
    expect(chosen).to_contain_text("The quoted post is gone or not visible to you.")
    expect(chosen).to_contain_text("Thank you")

    # Nobody quotes a closed post. A post that goes in the meantime says so.
    closed = publish(alex, "Not this one", quote_policy="nobody")
    chosen = show_post(page, "alex", closed)
    expect(chosen.get_by_role("link", name="Reply")).to_be_visible()
    expect(chosen.get_by_role("link", name="Quote", exact=True)).to_have_count(0)
    page.goto(f"{FEDIS}/publish?quote={closed}")
    expect(main).to_contain_text("@alex doesn't allow quotes of this post.")
    page.goto(f"{FEDIS}/publish?quote={original}")
    text.fill("Too late")
    alex("DELETE", f"/statuses/{original}")
    press(main, "Post publicly")
    expect(main).to_contain_text("The post you quote is gone")
    expect(target_of(main)).to_have_count(0)
    press(main, "Post without it")
    at(page, "/publish", "Write")
    press(main, "Post publicly")
    expect(page).to_have_url(re.compile(r"/@sam/\d+$"))
    expect(main.get_by_role("article")).to_have_count(1)

    # A quote of an own post for followers begins with followers.
    mine = publish(alex, "Between us", visibility="private")
    main = author.get_by_role("main")
    author.goto(f"{FEDIS}/publish?quote={mine}")
    at(author, f"/publish?quote={mine}", "Quote @alex")
    main.get_by_role("button", name=re.compile("^To followers")).press("Enter")
    menu = main.get_by_role("group", name="Who can read this")
    menu.get_by_role("button", name=re.compile("^Public")).press("Enter")
    expect(main).to_contain_text(
        "Not everyone who reads this can see the post you quote."
    )
    author.keyboard.press("Escape")

    # Carol's server decides for Sam, and it can only read public quotes.
    policy = '{"automatic":["public"],"manual":[]}'
    world.sql(f"""INSERT INTO fedis.incoming_notes(uri,author,fingerprint,audience,quoting)
            VALUES('https://peer.test/notes/q','https://peer.test/users/carol','x','public','{policy}');
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,audience,content_html)
            SELECT 65700,account_id,'https://peer.test/notes/q','https://peer.test/@carol/q',
                now(),now(),'public','<p>From afar</p>'
            FROM fedis.remote_actors WHERE handle='carol@peer.test';""")
    main = page.get_by_role("main")
    chosen = show_post(page, "carol@peer.test", "65700")
    chosen.get_by_role("link", name="Quote", exact=True).click()
    at(page, "/publish?quote=65700", "Quote @carol@peer.test")
    text.fill("Greetings")
    press(main, "Post publicly")
    expect(page).to_have_url(re.compile(r"/@sam/\d+$"))
    expect(main).to_contain_text(waiting)
    number = page.url.rpartition("/")[2]
    requests = "SELECT count(*) FROM fedis.deliveries WHERE quote_request="
    assert world.sql(requests + number) == "1", "Carol's server gets no request"
    for context in {one.context for one in (page, author, reader, visitor)}:
        context.close()


def poll(world, browser):
    """Ask as Alex and vote as Sam, while Kim, a visitor and the team look on."""
    world.invite("kim", "kim")
    world.sql("""UPDATE fedis.users SET state='active',handoff_digest=NULL,
        handoff_expires_at=NULL WHERE email='kim@one.test'""")
    author, caller = elsewhere(world, browser, "alex")
    alex = caller("alex")
    page, caller = elsewhere(world, browser, "sam")
    sam = caller("sam")
    main = author.get_by_role("main")
    text = author.get_by_role("textbox", name="Text")
    asked = main.get_by_role("group", name="Poll")
    add_files = main.get_by_role("button", name="Add images or sound")
    either = "A post can have files or a poll, but not both."
    alert = main.get_by_role("alert")

    def answers(*texts):
        for at_, answer in enumerate(texts, 1):
            asked.get_by_role("textbox", name=f"Answer {at_}").fill(answer)

    def publish(words, options, **more):
        world.sql("DELETE FROM fedis.abuse_counts")
        question = {"options": options, "expires_in": 86400} | more.pop("poll", {})
        body = {"status": words, "visibility": "public", "poll": question} | more
        return alex("POST", "/statuses", body)["id"]

    def group(tab, number, name="alex"):
        """Open a post and return its poll."""
        path = f"/@{name}/{number}"
        tab.goto(FEDIS + path)
        at(tab, path, "Conversation")
        article = tab.locator(f"[data-id='{number}'] > article")
        # A quoted post can have one of its own.
        found = article.get_by_role("group", name="Poll").first
        expect(found).to_be_visible()
        return found

    def cannot_vote(found):
        expect(found.get_by_role("listitem").first).to_be_visible()
        expect(found.locator("input")).to_have_count(0)
        expect(found.get_by_role("button")).to_have_count(0)

    def votes(number):
        return world.sql(f"""SELECT coalesce(string_agg(a.username||':'||
            array_to_string(b.choices,','),' ' ORDER BY a.username),'')
            FROM fedis.ballots b JOIN fedis.polls q ON q.id=b.poll_id
            JOIN fedis.accounts a ON a.id=b.voter WHERE q.post_id={number}""")

    author.goto(FEDIS + "/publish")
    main.get_by_role("button", name="@alex").press("Enter")
    at(author, "/publish", "Write")

    # A poll needs two different answers of the right length.
    text.fill("Tea or coffee?")
    add_files.focus()
    author.keyboard.press("Tab")
    expect(main.get_by_role("button", name="Add a poll")).to_be_focused()
    author.keyboard.press("Enter")
    first = asked.get_by_role("textbox", name="Answer 1")
    expect(first).to_be_focused()
    expect(asked.get_by_role("textbox")).to_have_count(2)
    press(main, "Post publicly")
    expect(alert).to_have_text("Write at least two answers.")
    expect(first).to_be_focused()
    author.keyboard.type("Tea")
    expect(alert).to_have_count(0)
    author.keyboard.press("Tab")
    author.keyboard.type(" Tea ")
    expect(asked.get_by_role("textbox")).to_have_count(3)
    author.keyboard.press("ControlOrMeta+Enter")
    press(main, "Post publicly")
    expect(alert).to_have_text("This answer is already there.")
    second = asked.get_by_role("textbox", name="Answer 2")
    expect(second).to_be_focused()
    expect(second).to_have_attribute("aria-invalid", "true")
    second.fill("\U0001f98a" * 101)
    expect(alert).to_have_text("This is too long by 1 character.")
    inspect(author)
    press(main, "Post publicly")
    expect(second).to_be_focused()
    answers("Tea", "Coffee", "Juice", "Water")
    expect(asked.get_by_role("textbox")).to_have_count(4)
    answers("Tea", "Coffee", "", "")
    expect(asked.get_by_role("textbox")).to_have_count(3)
    expect(asked.get_by_label("Open for")).to_have_value("86400")
    expect(asked.get_by_label("Open for").locator("option")).to_have_text(
        ["5 minutes", "30 minutes", "1 hour", "6 hours"]
        + ["1 day", "3 days", "7 days", "30 days"]
    )

    # Files and a poll exclude each other, whichever came first.
    dot = {"name": "dot.png", "mimeType": "image/png", "buffer": png(8, 8, (1, 2, 3))}
    files = main.locator("input[type=file]")
    expect(add_files).to_have_attribute("aria-disabled", "true")
    expect(add_files).to_have_accessible_description(either)
    add_files.press("Enter")
    files.set_input_files([dot])
    expect(alert).to_have_text(
        "dot.png: A post can have files or a poll. Remove the poll first."
    )
    inspect(author)
    press(main, "Remove the poll")
    expect(alert).to_have_count(0)
    expect(asked).to_have_count(0)
    files.set_input_files([dot])
    expect(main.get_by_role("status").filter(has_text="is ready")).to_be_attached()
    add = main.get_by_role("button", name="Add a poll")
    expect(add).to_have_attribute("aria-disabled", "true")
    expect(add).to_have_accessible_description(either)
    add.press("Enter")
    expect(asked).to_have_count(0)
    press(main, "Remove file")
    add.press("Enter")

    # A reload keeps the poll. A changed one is recognized after a lost connection.
    author.reload()
    expect(second).to_have_value("Coffee")
    author.set_viewport_size({"width": 320, "height": 640})
    inspect(author)
    author.set_viewport_size({"width": 1280, "height": 720})
    author.route("**/api/v1/statuses", lambda route: route.abort())
    press(main, "Post publicly")
    expect(alert).to_contain_text("Fedis isn't answering.")
    author.unroute("**/api/v1/statuses")
    asked.get_by_label("Open for").select_option("3 days")
    asked.get_by_label("Hide the result until the end").check()
    press(main, "Post publicly")
    expect(author).to_have_url(re.compile(r"/@alex/\d+$"))
    expect(notice_of(author)).to_have_text("Posted publicly.")
    number = author.url.rpartition("/")[2]
    saved = world.sql(f"""SELECT array_to_string(options,','),hidden,multiple,
        round(extract(epoch FROM expires_at-started_at)/86400)
        FROM fedis.polls WHERE post_id={number}""")
    assert saved == "Tea,Coffee|t|f|3", saved

    # Authors see their poll like everybody else but do not vote. Nor does a visitor.
    own = author.locator(f"[data-id='{number}']").get_by_role("group", name="Poll")
    cannot_vote(own)
    expect(own).to_contain_text("0 votes")
    expect(own).to_contain_text("The result appears when the poll ends.")
    expect(own.locator("strong")).to_have_count(0)
    visitor = new_context(world, browser).new_page()
    cannot_vote(group(visitor, number))
    inspect(visitor)

    # Sam votes in home by keyboard. Another tab still offers it.
    other = page.context.new_page()
    late = group(other, number)
    late.get_by_role("radio", name="Tea").check()
    visit_home(page)
    found = page.locator(f"#list [data-id='{number}']").get_by_role(
        "group", name="Poll"
    )
    vote = found.get_by_role("button", name="Vote")
    expect(vote).to_have_accessible_description("You can't change your vote later.")
    inspect(page)
    vote.press("Enter")
    expect(found.get_by_role("alert")).to_have_text("Choose an answer first.")
    expect(found.get_by_role("radio", name="Tea")).to_be_focused()
    page.keyboard.press("ArrowDown")
    expect(found.get_by_role("radio", name="Coffee")).to_be_checked()
    expect(found.get_by_role("radio", name="Tea")).not_to_be_checked()
    expect(found.get_by_role("alert")).to_have_count(0)
    page.route("**/votes", lambda route: route.abort())
    vote.press("Enter")
    expect(notice_of(page)).to_contain_text("Fedis isn't answering.")
    expect(found.get_by_role("radio", name="Coffee")).to_be_checked()
    expect(vote).to_be_focused()
    page.unroute("**/votes")
    vote.press("Enter")
    expect(notice_of(page)).to_have_text("Voted.")
    expect(found).to_be_focused()
    cannot_vote(found)
    expect(found.get_by_role("listitem").nth(1)).to_contain_text("Your vote")
    expect(found.locator("strong")).to_have_count(0)
    expect(found).to_contain_text("1 vote")
    inspect(page)
    late.get_by_role("button", name="Vote").press("Enter")
    expect(notice_of(other)).to_have_text("@sam has already voted in this poll.")
    cannot_vote(late)
    expect(late.get_by_role("listitem").nth(1)).to_contain_text("Your vote")
    assert votes(number) == "sam:1", votes(number)

    # The poll ends while pages show it. Then the hidden result appears.
    world.sql(f"""UPDATE fedis.polls SET expires_at=now()+interval '12 seconds'
        WHERE post_id={number}""")
    tabs = [group(tab, number) for tab in (author, page, visitor)]
    for found in tabs:
        expect(found).to_contain_text("Ends now")
        expect(found).to_contain_text("The result appears when the poll ends.")
    for found in tabs:
        expect(found).to_contain_text("Final result", timeout=20_000)
        expect(found.locator("strong")).to_have_text(["0%", "100%"])
        expect(found).not_to_contain_text("The result appears")

    # A clock that is fast asks early. Fedis says no, and nobody asks at once again.
    number = publish("Over yet?", ["Yes", "No"])
    hasty = visitor.context.new_page()
    hasty.add_init_script("""{
        const now = Date.now;
        Date.now = () => now() + 2 * 86400_000;
    }""")
    found = group(hasty, number)
    expect(found).to_contain_text("Ends now")
    asked_again = []
    hasty.on(
        "request",
        lambda one: one.url.endswith(f"/statuses/{number}") and asked_again.append(one),
    )
    hasty.wait_for_timeout(10_000)
    # The clock of the page ticks every 30 seconds and can do so in between.
    assert len(asked_again) in (1, 2), f"{len(asked_again)} requests in ten seconds"
    hasty.close()

    # Several answers. The answer to the vote is lost, but not the vote.
    number = publish(
        "Which days?", ["Friday", "Saturday", "Sunday"], poll={"multiple": True}
    )
    found = group(page, number)
    vote = found.get_by_role("button", name="Vote")
    expect(vote).to_have_accessible_description(
        "You can choose several answers. You can't change your vote later."
    )
    boxes = found.get_by_role("checkbox")
    expect(boxes).to_have_count(3)
    expect(found.locator("strong")).to_have_text(["0%", "0%", "0%"])
    for index in (2, 1, 0):
        boxes.nth(index).press("Space")
    boxes.nth(1).press("Space")
    inspect(page)

    def lose(route):
        route.fetch()
        route.abort()

    page.route("**/votes", lose)
    vote.press("Enter")
    expect(notice_of(page)).to_have_text("Voted.")
    page.unroute("**/votes")
    assert votes(number) == "sam:0,2", votes(number)
    expect(found.locator("strong")).to_have_text(["100%", "0%", "100%"])
    expect(found.get_by_text("Your vote")).to_have_count(2)
    expect(found).to_contain_text("1 person")

    # Somebody votes too late or in a poll that has changed since. No event says so.
    for change, words, gone in (
        ("expires_at=now()", "This poll has ended.", True),
        ("id=DEFAULT", "The author has changed this poll.", False),
    ):
        number = publish("Too late?", ["Yes", "No"])
        found = group(page, number)
        found.get_by_role("radio", name="No").check()
        world.sql(f"UPDATE fedis.polls SET {change} WHERE post_id={number}")
        found.get_by_role("button", name="Vote").press("Enter")
        expect(notice_of(page)).to_have_text(words)
        if gone:
            cannot_vote(found)
        else:
            expect(found.get_by_role("radio", name="No")).not_to_be_checked()
        assert votes(number) == "", votes(number)

    # Followers vote in a poll for followers. Strangers do not even see it.
    number = publish("Just us?", ["Yes", "No"], visibility="private")
    stranger, caller = elsewhere(world, browser, "kim")
    path = f"/@alex/{number}"
    stranger.goto(FEDIS + path)
    expect(stranger.get_by_role("main")).to_contain_text("gone or not visible to you")
    found = group(page, number)
    found.get_by_role("radio", name="Yes").check()
    found.get_by_role("button", name="Vote").press("Enter")
    expect(notice_of(page)).to_have_text("Voted.")
    expect(found.locator("strong")).to_have_text(["100%", "0%"])

    # A poll inside another post has no buttons.
    number = publish("Boat or train?", ["Boat", "Train"], quote_policy="public")
    quoting = sam(
        "POST",
        "/statuses",
        {"status": "Good one", "visibility": "public", "quoted_status_id": number},
    )["id"]
    cannot_vote(group(page, quoting, "sam"))

    # The team has a role that may not vote. Fedis says who can change that.
    author.goto(FEDIS + "/settings")
    choice = act(author)
    team = membership(choice, "team")
    author.evaluate(
        """(own) => {
            sessionStorage.setItem('fedis-profile', own);
            localStorage.setItem('fedis-profile', own);
        }""",
        team,
    )
    number = sam(
        "POST",
        "/statuses",
        {
            "status": "Who comes?",
            "visibility": "public",
            "poll": {"options": ["I do", "Not me"], "expires_in": 600},
            "quoted_status_id": number,
        },
    )["id"]
    found = group(author, number, "sam")
    cannot_vote(found)
    expect(found).to_contain_text(
        "Your role on @team doesn't allow this. Ask an owner."
    )

    # Another server counts the votes of its polls. German, on a phone, in the dark.
    world.sql("""INSERT INTO fedis.polls(post_id,options,multiple,hidden,expires_at,counts)
        VALUES (65536,ARRAY['Tee','Kaffee'],false,false,now()+interval '1 day',ARRAY[3,1]);
        UPDATE fedis.polls SET votes=4,voters=4 WHERE post_id=65536""")
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.set_viewport_size({"width": 320, "height": 640})
    page.emulate_media(color_scheme="dark")
    page.goto(FEDIS + "/@carol@peer.test/65536")
    found = page.get_by_role("main").get_by_role("group", name="Umfrage")
    found.get_by_role("radio", name="Kaffee").check()
    inspect(page)
    found.get_by_role("button", name="Abstimmen").press("Enter")
    expect(notice_of(page)).to_have_text("Abgestimmt.")
    expect(found).to_contain_text("peer.test zählt die Stimmen.")
    expect(found.get_by_role("listitem").nth(1)).to_contain_text("Deine Stimme")
    expect(found.locator("strong")).to_have_text([re.compile("^75"), re.compile("^25")])
    inspect(page)


def begin_with_posts(world, browser):
    """Sign Alex in twice and Sam once. Return the steps that both parts share."""
    page, caller = elsewhere(world, browser, "alex")
    alex = caller("alex")
    reader, others = elsewhere(world, browser, "sam")
    sam = others("sam")
    main = page.get_by_role("main")
    page.goto(FEDIS + "/settings")
    # A late answer to the page itself would replace the choice below.
    at(page, "/settings", "Choose a profile")
    choice = act(page)

    def publish(words, write=alex, **more):
        world.sql("DELETE FROM fedis.abuse_counts")
        body = {"status": words, "visibility": "public"} | more
        return write("POST", "/statuses", body)["id"]

    def row(tab, number):
        """The post itself on any page"""
        return tab.locator(f"[data-id='{number}'] > article")

    def choose(article, name):
        """Use the menu of a post by keyboard."""
        press(article, "More")
        role = "link" if name == "Edit post" else "button"
        article.get_by_role(role, name=name).press("Enter")

    def erase(article):
        choose(article, "Delete post")
        dialog = article.get_by_role("dialog", name="Delete this post?")
        expect(dialog).to_contain_text("Copies on other servers can remain.")
        press(dialog, "Delete post")

    def edit(number, tab=page, name="alex"):
        """Open the composer from the conversation."""
        world.sql("DELETE FROM fedis.abuse_counts")
        tab.goto(FEDIS + f"/@{name}/{number}")
        at(tab, f"/@{name}/{number}", "Conversation")
        choose(row(tab, number), "Edit post")
        at(tab, f"/publish?edit={number}", "Edit post")

    def save(number, tab=page, name="alex", label="Save changes"):
        """Return to the conversation, where the edit began."""
        press(tab.get_by_role("main"), label)
        expect(notice_of(tab)).to_have_text("Changes saved.")
        at(tab, f"/@{name}/{number}", "Conversation")
        expect(row(tab, number)).to_be_focused()

    def act_for(profile):
        page.evaluate(
            """(own) => {
                sessionStorage.setItem('fedis-profile', own);
                localStorage.setItem('fedis-profile', own);
            }""",
            membership(choice, profile),
        )

    act_for("alex")
    return SimpleNamespace(
        page=page,
        main=main,
        reader=reader,
        text=page.get_by_role("textbox", name="Text"),
        alert=main.get_by_role("alert"),
        caller=caller,
        alex=alex,
        sam=sam,
        publish=publish,
        row=row,
        choose=choose,
        erase=erase,
        edit=edit,
        save=save,
        act_for=act_for,
        history=lambda number: sam("GET", f"/statuses/{number}/history"),
    )


def amend(world, browser):
    """Edit posts as Alex, while Sam reads them."""
    it = begin_with_posts(world, browser)
    page, main, reader, text, alert = it.page, it.main, it.reader, it.text, it.alert
    publish, row, edit, save = it.publish, it.row, it.edit, it.save
    choose, history = it.choose, it.history
    files = main.get_by_role("group", name="Files", exact=True)

    # From the middle of a list to the composer and back to the same place
    numbers = [publish(f"Number {n}. " + "Rain by noon. " * 20) for n in range(12)]
    page.set_viewport_size({"width": 800, "height": 700})
    visit_home(page)
    begin(page)
    for number in reversed(numbers[5:11]):
        tap(page, "j", number)
    chosen = numbers[5]
    article = row(page, chosen)
    expect(article.get_by_role("button", name="Edited")).to_have_count(0)
    page.wait_for_timeout(200)
    place = page.evaluate(PLACE, "#list")
    choose(article, "Edit post")
    at(page, f"/publish?edit={chosen}", "Edit post")
    expect(text).to_be_focused()
    expect(text).to_have_value(re.compile(r"^Number 5\. Rain by noon"))
    # Nobody can choose other readers.
    expect(main).to_contain_text("To everyone")
    expect(main).to_contain_text("An edit doesn't change who can read the post.")
    expect(main.get_by_role("button", name="To everyone")).to_have_count(0)
    expect(main.get_by_label("Who can quote this")).to_have_count(0)
    inspect(page)
    press(main, "Save changes")
    expect(alert).to_have_text("You haven't changed anything yet.")
    press(main, "Cancel")
    stays(page, place, "leaving the composer")
    expect(row(page, chosen)).to_be_focused()
    choose(article, "Edit post")
    text.fill("Number 5 with better words. " + "Rain by noon. " * 20)
    page.keyboard.press("ControlOrMeta+Enter")
    expect(notice_of(page)).to_have_text("Changes saved.")
    at(page, "/home", "Home")
    expect(article).to_contain_text("Number 5 with better words.")
    expect(article).to_be_focused()
    stays(page, place, "saving an edit")
    # The mark leads to the earlier versions.
    press(article, "Edited")
    dialog = page.get_by_role("dialog", name="Earlier versions")
    expect(dialog).to_contain_text("Number 5. Rain by noon.")
    inspect(page)
    page.keyboard.press("Escape")
    expect(article.get_by_role("button", name="Edited")).to_be_focused()

    # Delete there as well. The next post takes the place and the focus.
    choose(article, "Delete post")
    press(page.get_by_role("dialog"), "Cancel")
    expect(article.get_by_role("button", name="More")).to_be_focused()
    page.route("**/api/v1/statuses/*", lambda route: route.abort())
    it.erase(article)
    expect(notice_of(page)).to_have_text("Fedis isn't answering.")
    expect(article).to_be_visible()
    page.unroute("**/api/v1/statuses/*")
    it.erase(article)
    expect(notice_of(page)).to_have_text("Post deleted.")
    expect(article).to_have_count(0)
    expect(row(page, numbers[4])).to_be_focused()
    at(page, "/home", "Home")
    page.set_viewport_size({"width": 1280, "height": 720})

    # Text, warning, files and poll one after the other
    bearer = act(page, membership(act(page), "alex"))["access_token"]
    picture = png(64, 48, (90, 120, 160))
    first, second = (
        upload(page, bearer, picture, "image/png", words) for words in ("Clouds", None)
    )
    number = publish(
        "Rain by noon.\nTake the early train.",
        spoiler_text="Weather",
        media_ids=[first, second],
        language="de",
    )
    reader.goto(FEDIS + f"/@alex/{number}")
    seen = row(reader, number)
    expect(seen).to_contain_text("Weather")
    edit(number)
    expect(text).to_have_value("Rain by noon.\nTake the early train.")
    expect(main.get_by_role("textbox", name="Warning")).to_have_value("Weather")
    expect(main.get_by_label("Language")).to_have_value("de")
    rows = files.get_by_role("group")
    expect(rows).to_have_count(2)
    expect(rows.nth(0)).to_have_accessible_name("File 1 of 2: Image")
    expect(rows.nth(0).get_by_role("textbox")).to_have_value("Clouds")
    assert loaded(rows.nth(0).locator("img")).startswith("blob:")
    inspect(page)
    press(main, "Remove the warning")
    save(number)
    expect(row(page, number)).to_contain_text("Edited on")
    expect(seen).not_to_contain_text("Weather")
    expect(seen).to_contain_text("Edited on")
    edit(number)
    rows.nth(1).get_by_role("textbox").fill("Sunrise")
    press(rows.nth(1), "Move up")
    save(number)
    expect(seen.get_by_role("img", name="Sunrise")).to_be_visible()
    edit(number)
    press(rows.nth(0), "Remove file")
    with page.expect_file_chooser() as chooser:
        press(main, "Add images or sound")
    chooser.value.set_files(
        [{"name": "new.png", "mimeType": "image/png", "buffer": picture}]
    )
    expect(files.get_by_role("status")).to_contain_text("All 2 files are ready.")
    rows.nth(1).get_by_role("textbox").fill("Station")
    text.fill("Rain by one.\nTake the late train.")
    save(number)
    expect(seen).to_contain_text("Rain by one.")
    found = [
        (
            one["spoiler_text"],
            one["content"].count("noon"),
            [file["description"] for file in one["media_attachments"]],
        )
        for one in history(number)
    ]
    assert found == [
        ("Weather", 1, ["Clouds", None]),
        ("", 1, ["Clouds", None]),
        ("", 1, ["Sunrise", "Clouds"]),
        ("", 0, ["Clouds", "Station"]),
    ], found

    # The votes stay until the answers change.
    question = {"options": ["Tea", "Coffee"], "expires_in": 86400}
    number = publish("What to drink?", poll=question)
    reader.goto(FEDIS + f"/@alex/{number}")
    vote = row(reader, number).get_by_role("group", name="Poll")
    vote.get_by_role("radio", name="Tea").check()
    vote.get_by_role("button", name="Vote").press("Enter")
    expect(notice_of(reader)).to_have_text("Voted.")

    def ballots():
        return world.sql(f"""SELECT count(*) FROM fedis.ballots b
            JOIN fedis.polls p ON p.id=b.poll_id WHERE p.post_id={number}""")

    ends = f"SELECT extract(epoch FROM expires_at)::bigint FROM fedis.polls WHERE post_id={number}"
    end = int(world.sql(ends))
    edit(number)
    asked = main.get_by_role("group", name="Poll")
    expect(asked.get_by_label("Answer 2")).to_have_value("Coffee")
    expect(asked.get_by_label("Open for")).to_have_value("0")
    text.fill("What would you like to drink?")
    save(number)
    assert (ballots(), int(world.sql(ends))) == ("1", end)
    edit(number)
    lost = main.get_by_text("If you save this, all votes so far will be gone.")
    asked.get_by_label("Hide the result until the end").check()
    expect(lost).to_have_count(0)
    asked.get_by_label("Answer 2").fill("Milk")
    expect(lost).to_be_visible()
    inspect(page)
    save(number)
    assert ballots() == "0"
    assert abs(int(world.sql(ends)) - end) <= 2, "the end has moved"
    expect(vote.get_by_role("radio", name="Milk")).to_be_visible()
    # A poll that has ended needs a new duration, unless it stays as it is.
    world.sql(f"UPDATE fedis.polls SET expires_at=now() WHERE post_id={number}")
    edit(number)
    asked.get_by_label("Answer 2").fill("Water")
    press(main, "Save changes")
    expect(alert).to_have_text("This poll has ended. Choose how long it opens again.")
    expect(asked.get_by_label("Open for")).to_be_focused()
    press(main, "Remove the poll")
    expect(lost).to_be_visible()
    save(number)
    expect(vote).to_have_count(0)
    polls = [
        one["poll"] and [o["title"] for o in one["poll"]["options"]]
        for one in history(number)
    ]
    assert polls == [["Tea", "Coffee"]] * 2 + [["Tea", "Milk"], None], polls

    # The answer gets lost. The next attempt finds the edit instead of a conflict.
    number = publish("Dinner at six")

    def lose(route):
        if route.request.method == "PUT":
            route.fetch()
            return route.abort()
        route.continue_()

    edit(number)
    text.fill("Dinner at seven")
    page.route("**/api/v1/statuses/*", lose)
    press(main, "Save changes")
    unsaved = main.get_by_text("Fedis hasn't confirmed your changes. Try again.")
    expect(unsaved).to_be_visible()
    expect(alert).to_have_text("Fedis isn't answering. Your text is still here.")
    page.unroute("**/api/v1/statuses/*")
    # A reload in between changes nothing about it.
    page.wait_for_timeout(200)
    page.reload()
    at(page, f"/publish?edit={number}", "Edit post")
    expect(unsaved).to_be_visible()
    expect(text).to_have_value("Dinner at seven")
    save(number)
    expect(row(page, number)).to_contain_text("Dinner at seven")
    assert len(history(number)) == 2


def withdraw(world, browser):
    """Edit posts of the team as two people and delete some, while Sam reads them."""
    it = begin_with_posts(world, browser)
    page, main, reader, text, alert = it.page, it.main, it.reader, it.text, it.alert
    publish, row, edit, save = it.publish, it.row, it.edit, it.save
    erase, act_for = it.erase, it.act_for
    both = it.caller("team")
    colleague, caller = elsewhere(world, browser, "jo")
    jo = caller("team")

    # Two members of the team edit the same post. Neither loses anything unnoticed.
    act_for("team")
    number = publish("Meeting on Monday", jo)
    edit(number, name="team")
    edit(number, colleague, "team")
    theirs = colleague.get_by_role("main")
    theirs.get_by_role("textbox", name="Text").fill("Meeting on Tuesday")
    save(number, colleague, "team")
    expect(alert).to_contain_text("This post has changed since you opened it.")
    expect(alert.get_by_role("link")).to_have_attribute("href", f"/@team/{number}")
    inspect(page)
    press(main, "Add a warning")
    main.get_by_role("textbox", name="Warning").fill("Dates")
    press(main, "Save anyway")
    expect(notice_of(page)).to_have_text("Changes saved.")
    article = row(page, number)
    expect(article).to_contain_text("Dates")
    press(article, "Show post")
    expect(article).to_contain_text("Meeting on Tuesday")
    # No event reaches this page before it saves. Then it stops first.
    edit(number, name="team")
    text.fill("Meeting on Friday")
    world.sql(f"""UPDATE fedis.posts SET edited_at=clock_timestamp(),source_text='Never',
        content_html='<p>Never</p>' WHERE id={number}""")
    press(main, "Save changes")
    expect(alert).to_contain_text("This post has changed since you opened it.")
    expect(main.get_by_role("button", name="Save anyway")).to_be_focused()
    # It is gone while somebody edits it. The text is not.
    jo("DELETE", f"/statuses/{number}")
    expect(main.get_by_role("status").first).to_contain_text(
        "The post you edit is gone"
    )
    press(main, "Write a new post with it")
    at(page, "/publish", "Write")
    expect(text).to_have_value("Meeting on Friday")
    # Another post does not take its place without a question.
    number = publish("Second try", both)
    page.goto(FEDIS + f"/publish?edit={number}")
    dialog = page.get_by_role("dialog", name="Replace your draft?")
    expect(dialog).to_contain_text("The post you want to edit would take its place.")
    press(dialog, "Replace draft")
    expect(text).to_have_value("Second try")

    # A role without the right to edit sees neither action.
    page.goto(FEDIS + f"/@team/{number}")
    article = row(page, number)
    expect(article.get_by_role("button", name="More")).to_be_visible()
    world.sql("""INSERT INTO fedis.membership_permissions
        SELECT m.id,'edit_public',false FROM fedis.account_memberships m
            JOIN fedis.accounts a ON a.id=m.account_id JOIN fedis.users u ON u.id=m.user_id
            WHERE a.username='team' AND u.email='alex@one.test'""")
    page.reload()
    expect(article.get_by_role("link", name="Reply")).to_be_visible()
    expect(article.get_by_role("button", name="More")).to_have_count(0)
    page.goto(FEDIS + f"/publish?edit={number}")
    expect(main).to_contain_text("Your role on @team doesn't allow this. Ask an owner.")
    world.sql("DELETE FROM fedis.membership_permissions")
    act_for("alex")
    # Nobody else's post offers them either. The menu is about its author.
    page.goto(FEDIS + f"/@team/{number}")
    press(article, "More")
    expect(article.get_by_role("button", name="Block @team")).to_be_visible()
    expect(article.get_by_role("link", name="Edit post")).to_have_count(0)
    expect(article.get_by_role("button", name="Delete post")).to_have_count(0)
    page.keyboard.press("Escape")

    # A deletion reaches boosts, replies, quotes and pages that are open.
    number = publish("Boat at nine", quote_policy="public")
    answer = publish("I'll be there", in_reply_to_id=number)
    boost = it.sam("POST", f"/statuses/{number}/reblog")["id"]
    quoting = publish("Come along", it.sam, quoted_status_id=number)
    visit_home(reader)
    quotes = row(reader, quoting)
    expect(quotes).to_contain_text("Boat at nine")
    page.goto(FEDIS + "/home")
    row(page, number).locator("time").first.click()
    at(page, f"/@alex/{number}", "Conversation")
    detail = page.locator("#detail")
    # First the reply, which leaves the conversation in place
    erase(detail.locator(f"[data-id='{answer}'] > article"))
    expect(notice_of(page)).to_have_text("Post deleted.")
    expect(detail.locator(f"[data-id='{answer}']")).to_have_count(0)
    at(page, f"/@alex/{number}", "Conversation")
    # Its count follows at once, although no event tells of it.
    chosen = detail.locator(f"[data-id='{number}'] > article")
    expect(chosen).to_contain_text("1 boost")
    expect(chosen).not_to_contain_text("1 reply")
    # Then the post itself. The list next to it goes on.
    erase(chosen)
    expect(notice_of(page)).to_have_text("Post deleted.")
    at(page, "/home", "Home")
    expect(detail).to_have_count(0)
    assert page.evaluate("document.activeElement.closest('#list') !== null")
    expect(quotes).to_contain_text("The quoted post is gone or not visible to you.")
    for gone in (number, boost):
        expect(reader.locator(f"[data-id='{gone}']")).to_have_count(0)

    # A direct link has no page to return to. The profile takes its place.
    number = publish("Straight to the point")
    tab = page.context.new_page()
    tab.goto(FEDIS + f"/@alex/{number}")
    erase(row(tab, number))
    expect(tab).to_have_url(FEDIS + "/@alex")
    expect(notice_of(tab)).to_have_text("Post deleted.")
    expect(tab.locator(f"[data-id='{number}']")).to_have_count(0)
    tab.close()

    # A private mention in German, on a phone, in the dark
    other = world.sql("SELECT id FROM fedis.accounts WHERE username='sam'")
    number = publish("Nur für dich", visibility="direct", recipient_ids=[other])
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.set_viewport_size({"width": 320, "height": 640})
    page.emulate_media(color_scheme="dark")
    page.goto(FEDIS + f"/publish?edit={number}")
    at(page, f"/publish?edit={number}", "Beitrag bearbeiten")
    expect(main).to_contain_text("An @sam")
    page.get_by_role("textbox", name="Text").fill("Nur für dich, @carol@peer.test")
    expect(main).to_contain_text("Diese Personen sind nur genannt")
    inspect(page)
    press(main, "Änderungen speichern")
    expect(notice_of(page)).to_have_text("Änderungen gespeichert.")
    page.goto(FEDIS + f"/@alex/{number}")
    press(row(page, number), "Mehr")
    inspect(page)
    row(page, number).get_by_role("button", name="Beitrag löschen").press("Enter")
    expect(page.get_by_role("dialog")).to_contain_text("Kopien auf anderen Servern")
    inspect(page)


def respond(world, browser):
    """Like, boost and save posts as Sam, while Alex and the team write them."""
    it = begin_with_posts(world, browser)
    page, publish, row = it.reader, it.publish, it.row
    colleague, caller = elsewhere(world, browser, "jo")
    team = caller("team")
    detail = page.locator("#detail")

    def button(article, name):
        return article.get_by_role("button", name=name, exact=True)

    def pressed(article, *names):
        for name in ("Boost", "Like", "Save"):
            on = "true" if name in names else "false"
            expect(button(article, name)).to_have_attribute("aria-pressed", on)

    def known(number, *names, who="sam"):
        """Wait for what the server knows. The page keeps its bearer."""
        of = f"account_id=(SELECT id FROM fedis.accounts WHERE username='{who}')"
        found = f"""SELECT concat_ws(' ',
            (SELECT 'Boost' FROM fedis.posts WHERE boost_of_id={number}
                AND deleted_at IS NULL AND {of.replace("account_id", "author_id")}),
            (SELECT 'Like' FROM fedis.interactions
                WHERE post_id={number} AND kind='favourite' AND {of}),
            (SELECT 'Save' FROM fedis.interactions
                WHERE post_id={number} AND kind='bookmark' AND {of}))"""
        # A route of this drill only runs while Playwright has something to do.
        admin.wait_for(
            lambda: page.wait_for_timeout(50) or world.sql(found) == " ".join(names)
        )

    # One post stands in a list, in a boost and in its conversation.
    number = publish("Boat at nine", quote_policy="public")
    boost = team("POST", f"/statuses/{number}/reblog")["id"]
    visit_home(page)
    listed, boosted = (
        page.locator(f"#list [data-id='{one}'] > article") for one in (number, boost)
    )
    chosen = detail.locator(f"[data-id='{number}'] > article")
    boosted.locator("time").first.click()
    at(page, f"/@alex/{number}", "Conversation")
    views = (listed, boosted, chosen)
    for view in views:
        pressed(view)
    expect(chosen).to_contain_text("1 boost")
    done = []
    for view, name in zip(views, ("Like", "Save", "Boost"), strict=True):
        button(view, name).click()
        done.append(name)
        for each in views:
            pressed(each, *done)
        known(number, *(one for one in ("Boost", "Like", "Save") if one in done))
    expect(notice_of(page)).to_have_text(
        "Boosted. Your followers see it in Home and everyone on your profile."
    )
    expect(chosen).to_contain_text("2 boosts")
    expect(chosen).to_contain_text("1 like")
    inspect(page)
    # The own boost arrives in home, but it is no news.
    page.wait_for_timeout(2000)
    expect(page.get_by_role("button", name="new post")).to_have_count(0)
    page.locator("main ~ div").get_by_role("button", name="Undo").press("Enter")
    expect(notice_of(page)).to_have_text("Boost undone.")
    # The button that had the focus is gone. The post still has it.
    expect(button(chosen, "Boost")).to_be_focused()
    for each in views:
        pressed(each, "Like", "Save")
    expect(chosen).to_contain_text("1 boost")
    known(number, "Like", "Save")

    # The keys, and an undo after a reload
    page.goto(FEDIS + f"/@alex/{number}")
    article = row(page, number)
    expect(article).to_be_focused()
    page.keyboard.press("b")
    pressed(article, "Boost", "Like", "Save")
    expect(notice_of(page)).to_contain_text("Boosted.")
    page.keyboard.press("u")
    expect(notice_of(page)).to_have_text("Boost undone.")
    page.keyboard.press("f")
    known(number, "Save")
    page.reload()
    pressed(article, "Save")
    expect(article).not_to_contain_text("1 like")
    button(article, "Save").press("Enter")
    pressed(article)
    known(number)

    # Quick taps never overtake each other. The last one counts.
    waiting, sent = [], []

    def wait(route):
        sent.append(route.request.url.rpartition("/")[2])
        waiting.append(route)

    page.route("**/statuses/*/*favourite", wait)
    for _ in range(5):
        button(article, "Like").click()
    pressed(article, "Like")
    expect(article).to_contain_text("1 like")
    admin.wait_for(lambda: len(waiting) == 1)
    button(article, "Like").click()
    waiting.pop().continue_()
    admin.wait_for(lambda: page.wait_for_timeout(50) or len(waiting) == 1)
    pressed(article)
    waiting.pop().continue_()
    known(number)
    pressed(article)
    assert sent == ["favourite", "unfavourite"], f"the page sent {sent}"
    page.unroute_all()

    # A lost connection takes it back. A lost answer does not.
    page.route("**/api/v1/statuses/**", lambda route: route.abort())
    button(article, "Like").click()
    pressed(article, "Like")
    expect(notice_of(page)).to_have_text("Fedis isn't answering.")
    pressed(article)
    page.unroute_all()

    def lose(route):
        route.fetch()
        route.abort()

    page.route("**/favourite", lose)
    button(article, "Like").click()
    known(number, "Like")
    page.wait_for_timeout(500)
    pressed(article, "Like")
    page.unroute_all()

    # Two tabs. The second one still shows what counted before the first one acted.
    tab = page.context.new_page()
    tab.goto(FEDIS + f"/@alex/{number}")
    other = row(tab, number)
    pressed(other, "Like")
    button(article, "Like").click()
    known(number)
    pressed(other, "Like")
    button(other, "Like").click()
    pressed(other)
    known(number)
    button(article, "Boost").click()
    known(number, "Boost")
    pressed(other)
    button(other, "Boost").click()
    expect(notice_of(tab)).to_contain_text("Boosted.")
    pressed(other, "Boost")
    known(number, "Boost")
    assert (
        world.sql(f"SELECT count(*) FROM fedis.posts WHERE boost_of_id={number}") == "4"
    ), "a second tab boosted the post again"
    # Back on the first, which boosted it. The undo also ends the own boost.
    tab.goto(FEDIS + "/@sam")
    own = tab.locator("[data-id] > article").filter(has_text="Boat at nine")
    expect(own).to_contain_text("sam @sam boosted this")
    button(own, "Boost").press("Enter")
    expect(notice_of(tab)).to_have_text("Boost undone.")
    expect(own).to_have_count(0)
    assert tab.evaluate("document.activeElement !== document.body")
    known(number)
    # The address of an own boost stays with the original.
    ten = publish("Boat at ten", it.sam)
    tab.goto(FEDIS + f"/@sam/{ten}")
    button(row(tab, ten), "Boost").press("Enter")
    expect(notice_of(tab)).to_contain_text("Boosted.")
    again = world.sql("SELECT max(id) FROM fedis.posts WHERE boost_of_id IS NOT NULL")
    tab.goto(FEDIS + f"/@sam/{again}")
    own = tab.get_by_role("main").get_by_role("article")
    button(own, "Boost").press("Enter")
    expect(notice_of(tab)).to_have_text("Boost undone.")
    pressed(own)
    expect(own).to_contain_text("Boat at ten")
    # So does the address of a boost that somebody else undoes during a gap.
    tab.goto(FEDIS + f"/@team/{boost}")
    expect(own).to_contain_text("team @team boosted this")
    delete(world, boost)
    expire(world, world.people["sam"])
    expect(own).not_to_contain_text("boosted this")
    expect(own).to_contain_text("Boat at nine")
    tab.close()

    # Deleted meanwhile, and no event has told this page.
    below = publish("Boat at eleven")
    gone = publish("No boat")
    page.goto(FEDIS + "/@alex")
    article = row(page, gone)
    expect(article).to_be_visible()
    delete(world, gone)
    button(article, "Like").press("Enter")
    expect(notice_of(page)).to_have_text("This post is gone or not visible to you.")
    expect(article).to_have_count(0)
    expect(row(page, below)).to_be_focused()

    # Not everyone can read this one, so nobody can boost it. The rest works.
    article = row(page, publish("Boat for friends", visibility="private"))
    page.goto(FEDIS + "/settings")
    page.goto(FEDIS + "/@alex")
    boosting = button(article, "Boost")
    expect(boosting).to_have_attribute("aria-disabled", "true")
    reason = "Only a post that everyone can read can be boosted."
    expect(boosting).to_have_accessible_description(reason)
    boosting.press("Enter")
    expect(notice_of(page)).to_have_text(reason)
    button(article, "Save").press("Enter")
    pressed(article, "Save")
    inspect(page)

    # An editor may not react for the team, also if that changes while reading.
    page = it.page
    it.act_for("team")
    denied = "Your role on @team doesn't allow this. Ask an owner."
    page.goto(FEDIS + f"/@alex/{number}")
    article = row(page, number)
    for name in ("Boost", "Like", "Save"):
        expect(button(article, name)).to_have_attribute("aria-disabled", "true")
        button(article, name).press("Enter")
        expect(notice_of(page)).to_have_text(denied)
        press(page.locator("main ~ div"), "Close")
    page.goto(FEDIS + "/bookmarks")
    expect(page.get_by_role("main")).to_contain_text(denied)
    role = """UPDATE fedis.account_memberships SET role='{}' WHERE role='{}'
        AND user_id=(SELECT id FROM fedis.users WHERE email='alex@one.test')
        AND account_id=(SELECT id FROM fedis.accounts WHERE username='team')"""
    world.sql(role.format("manager", "editor"))
    page.goto(FEDIS + f"/@alex/{number}")
    button(article, "Like").press("Enter")
    known(number, "Like", who="team")
    world.sql(role.format("editor", "manager"))
    button(article, "Save").press("Enter")
    expect(notice_of(page)).to_have_text(re.compile("That didn't go through|Your role"))
    expect(button(article, "Save")).to_have_attribute("aria-disabled", "true")
    expect(button(article, "Save")).to_have_attribute("aria-pressed", "false")
    known(number, "Like", who="team")
    colleague.close()


def collect(world, browser):
    """Read what Sam has saved and liked, whatever happens to the posts."""
    page = elsewhere(world, browser, "sam")[0]
    main = page.get_by_role("main")
    seed_stories(world, 1, 100)

    def keep(kind, numbers):
        """The last one was added last."""
        order = ",".join(map(story, numbers))
        world.sql(f"""INSERT INTO fedis.interactions(account_id,post_id,kind)
            SELECT a.id,n.id,'{kind}' FROM fedis.accounts a,
                unnest(ARRAY[{order}]) WITH ORDINALITY n(id,at)
            WHERE a.username='sam' ORDER BY n.at""")

    def saving(number):
        return page.locator(f"[data-id='{story(number)}']").get_by_role(
            "button", name="Save", exact=True
        )

    page.goto(FEDIS + "/bookmarks")
    at(page, "/bookmarks", "Saved posts")
    expect(main).to_contain_text(
        "Posts you save appear here. Only people who act for @sam see them."
    )
    inspect(page)
    # They follow the order in which Sam saved them, not their own.
    added = [1 + 37 * n % 100 for n in range(100)]
    keep("bookmark", added)
    page.reload()
    newest = [story(n) for n in reversed(added)]
    expect(page.locator("#list [data-id]")).to_have_count(40)
    assert order(page) == newest[:40], "saved posts have another order"
    # The last one on the page and all of the next page become unreadable.
    delete(world, *newest[39:60])
    end = main.get_by_text("No older posts")
    leap(page, "End", end)
    assert order(page) == newest[:40] + newest[60:], "saved posts are missing"

    # One minute later the page reads what is on screen again. The time jumps ahead.
    page.clock.install()
    page.goto(FEDIS + "/settings")
    page.goto(FEDIS + "/bookmarks")
    first, second, third = (int(one) - 100000 for one in newest[:3])
    expect(saving(first)).to_have_attribute("aria-pressed", "true")
    with page.expect_response(f"**/{story(first)}/unbookmark") as answer:
        saving(first).press("Enter")
    answer.value.finished()
    saving(second).press("Enter")
    expect(saving(second)).to_have_attribute("aria-pressed", "false")
    # The jump must not end a request that is still on its way.
    with page.expect_response(f"**/{story(second)}/bookmark") as answer:
        saving(second).press("Enter")
    answer.value.finished()
    delete(world, story(third))
    before = order(page)
    page.clock.run_for(75_000)
    expect(page.locator(f"[data-id='{story(third)}']")).to_have_count(0)
    # Whatever Sam takes off the list stays there and can return.
    assert order(page)[:2] == before[:2], "a post has left its place"
    expect(saving(first)).to_have_attribute("aria-pressed", "false")
    expect(saving(second)).to_have_attribute("aria-pressed", "true")
    expect(page.get_by_role("button", name="new post")).to_have_count(0)
    page.reload()
    expect(saving(second)).to_be_visible()
    expect(saving(first)).to_have_count(0)
    assert order(page)[0] == story(second), "a post saved again is not the newest"

    # Liked posts, through the menu. German, on a phone.
    liked = newest[-3:]
    keep("favourite", [int(one) - 100000 for one in liked])
    page.set_viewport_size({"width": 320, "height": 640})
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.goto(FEDIS + "/home")
    at(page, "/home", "Start")
    press(page.get_by_role("navigation"), "@sam")
    page.get_by_role("link", name="Gelikte Beiträge").press("Enter")
    at(page, "/favourites", "Gelikte Beiträge")
    expect(page.locator("#list [data-id]")).to_have_count(3)
    assert order(page) == liked[::-1], "liked posts are out of order"
    inspect(page)


def begin_with_inbox(world, browser):
    """Let Alex follow the others and empty all inboxes. Add steps for both parts."""
    it = begin_with_posts(world, browser)
    page, main = it.page, it.main
    it.ids = {
        name: world.sql(f"SELECT id FROM fedis.accounts WHERE username='{name}'")
        for name in ("alex", "sam", "team", "carol")
    }

    def reported(count, name="alex"):
        """Wait until Fedis has worked off the events."""
        found = f"""SELECT count(*) FROM fedis.notifications
            WHERE recipient_id={it.ids[name]}"""
        admin.wait_for(lambda: world.sql(found) == str(count))

    def told(*sentences, tab=page):
        """Expect these entries from top to bottom. A post inside has an h3."""
        expect(tab.locator("#list h2")).to_have_text(list(sentences))

    def entry(sentence, tab=page):
        heading = tab.get_by_role("heading", name=sentence, exact=True, level=2)
        return tab.locator("#list [data-id] > article").filter(has=heading)

    def show(offer, tab=page):
        """Ask for new entries. They have waited until now."""
        waiting = tab.get_by_role("button", name=re.compile("^Show .* new entr"))
        expect(waiting).to_have_text(offer)
        waiting.click()
        expect(waiting).to_have_count(0)

    def counted(title, count="", tab=page):
        """The window and the navigation tell the same."""
        name = f"{title} · Fedis"
        expect(tab).to_have_title(f"({count}) {name}" if count else name)
        expect(tab.locator("nav a[href='/notifications']").first).to_have_text(
            re.compile(rf"^\s*Inbox\s*{re.escape(count)}\s*$")
        )

    admin.wait_for(
        lambda: world.sql("SELECT count(*) FROM fedis.jobs WHERE run_at<=now()") == "0"
    )
    world.sql(f"""INSERT INTO fedis.local_follows(follower,followed,active,notify)
        VALUES ({it.ids["alex"]},{it.ids["sam"]},true,false),
            ({it.ids["alex"]},{it.ids["team"]},true,true),
            ({it.ids["team"]},{it.ids["sam"]},true,false);""")
    for name in ("sam", "team"):
        admin.wait_for(
            lambda name=name: (
                world.sql(f"""SELECT count(*) FROM fedis.notifications n
                JOIN fedis.local_follows f ON f.notification_event=source_event_id
                WHERE recipient_id={it.ids[name]} AND follower={it.ids["alex"]}""")
                == "1"
            )
        )
    world.sql("DELETE FROM fedis.notifications")
    it.reported, it.told, it.entry = reported, told, entry
    it.show, it.counted, it.main = show, counted, main
    return it


def receive(world, browser):
    """Alex reads the inbox while the others write, like and follow."""
    it = begin_with_inbox(world, browser)
    page, main, sam, ids = it.page, it.main, it.sam, it.ids
    told, entry, show, counted = it.told, it.entry, it.show, it.counted
    colleague, caller = elsewhere(world, browser, "jo")
    team = caller("team")
    new = main.get_by_text("New", exact=True)

    def write(words, **more):
        return it.publish(words, sam, **more)

    # Everything Fedis reports, one after the other
    own = it.publish("Soup at eight", quote_policy="public")
    shy = it.publish("Ask before you quote this", quote_policy="manual")
    events = [
        lambda: team("POST", f"/accounts/{ids['alex']}/follow"),
        lambda: sam("POST", f"/statuses/{own}/favourite"),
        lambda: team("POST", f"/statuses/{own}/favourite"),
        lambda: team("POST", f"/statuses/{own}/reblog"),
        lambda: write("Lunch, @alex?"),
        lambda: write("@alex I bring bread", in_reply_to_id=own),
        lambda: write(
            "The key is below the mat", visibility="direct", recipient_ids=[ids["alex"]]
        ),
        lambda: write("Come along", quoted_status_id=own),
        lambda: write("May I?", quoted_status_id=shy),
        lambda: it.publish("The hall is open", team),
    ]
    answers = []
    for count, event in enumerate(events, start=1):
        answers.append(event())
        it.reported(count)
    mention, direct = answers[4], answers[6]
    follows = "team @team follows you"
    liked = "team @team and sam @sam liked your post"
    mentions = ("sam sent you a private mention", "sam replied to you")
    sentences = [
        "team published a new post",
        "sam wants to quote your post",
        "sam quoted your post",
        *mentions,
        "sam mentioned you",
        "team @team boosted your post",
        liked,
        follows,
    ]

    # Two tabs tell how much is unread until one of them shows it.
    page.goto(FEDIS + "/home")
    counted("Home", "9")
    other = page.context.new_page()
    other.goto(FEDIS + "/home")
    counted("Home", "9", other)
    page.keyboard.press("g")
    page.keyboard.press("n")
    at(page, "/notifications", "Inbox")
    told(*sentences)
    expect(new).to_have_count(9)
    counted("Inbox")
    counted("Home", tab=other)
    expect(entry(liked)).to_contain_text("Soup at eight")
    inspect(page)
    page.reload()
    told(*sentences)
    expect(new).to_have_count(0)

    # Whoever joins a group waits like everything else. The entry then moves.
    world.sql(f"""INSERT INTO fedis.interactions(account_id,post_id,kind)
        VALUES ({ids["carol"]},{own},'favourite')""")
    counted("Inbox", "1")
    counted("Home", "1", other)
    told(*sentences)
    show("Show 1 new entry")
    grown = "Carol @carol@peer.test, team @team and 1 other liked your post"
    sentences.remove(liked)
    told(grown, *sentences)
    expect(new).to_have_count(1)
    counted("Inbox")
    counted("Home", tab=other)
    other.close()

    # The keys work on entries as they do on posts.
    page.locator("#list h1").focus()
    page.keyboard.press("j")
    expect(entry(grown)).to_be_focused()
    page.keyboard.press("o")
    at(page, f"/@alex/{own}", "Conversation")
    page.go_back()
    told(grown, *sentences)
    entry("sam replied to you").focus()
    page.keyboard.press("r")
    at(page, f"/publish?reply={answers[5]}", "Reply to @sam")
    page.go_back()

    # A private mention opens as a conversation, on a phone above the list.
    size = page.viewport_size
    page.set_viewport_size({"width": 390, "height": 700})
    private = entry(mentions[0])
    private.locator("time").click()
    at(page, f"/@sam/{direct}", "Conversation")
    expect(it.row(page.locator("#detail"), direct)).to_contain_text("below the mat")
    expect(private).to_be_hidden()
    page.go_back()
    expect(private).to_be_in_viewport()
    page.set_viewport_size(size)

    # Mentions alone say nothing about the rest, so everything stays unread.
    main.get_by_role("link", name="Mentions").click()
    at(page, "/notifications/mentions", "Inbox")
    told(*mentions, "sam mentioned you")
    expect(page.locator("nav a[href='/notifications']").first).to_have_attribute(
        "aria-current", "page"
    )
    write("@alex, are you there?")
    counted("Inbox", "1")
    show("Show 1 new entry")
    told("sam mentioned you", *mentions, "sam mentioned you")
    expect(new).to_have_count(1)
    page.wait_for_timeout(500)
    counted("Inbox", "1")
    # The page appears in a tab that nobody looks at. It reports once somebody does.
    hide_tab = """hidden => {
        Object.defineProperty(document, "hidden", {configurable: true, get: () => hidden});
        document.dispatchEvent(new Event("visibilitychange"));
    }"""
    page.evaluate(hide_tab, True)
    main.get_by_role("link", name="Everything").click()
    at(page, "/notifications", "Inbox")
    told("sam mentioned you", grown, *sentences)
    page.wait_for_timeout(1000)
    counted("Inbox", "1")
    page.evaluate(hide_tab, False)
    counted("Inbox")

    # A decision about a quote changes the sentence, and a post takes its entry along.
    asked = main.get_by_role("article").filter(has_text="May I?").first
    press(asked, "Allow quote")
    expect(asked.locator("h2")).to_have_text("sam quoted your post")
    sam("DELETE", f"/statuses/{mention}")
    expect(main).not_to_contain_text("Lunch, @alex?")

    # An entry that cannot be dismissed returns.
    page.route("**/dismiss", lambda route: route.abort())
    press(entry(follows), "Dismiss")
    expect(notice_of(page)).to_have_text("Fedis isn't answering.")
    expect(entry(follows)).to_be_visible()
    page.unroute("**/dismiss")
    press(entry(follows), "Dismiss")
    expect(entry(follows)).to_have_count(0)
    # It was the last one. The focus goes to the entry above.
    expect(entry("team @team boosted your post")).to_be_focused()
    # WebKit ends the request with the page. Wait until Fedis knows.
    admin.wait_for(
        lambda: world.sql("SELECT count(*) FROM fedis.notification_dismissals") == "1"
    )
    page.reload()
    expect(entry("team @team boosted your post")).to_be_visible()
    expect(entry(follows)).to_have_count(0)

    # Both act for the team, but only Jo may read private mentions and answer
    # requests. Each of them has an inbox.
    world.sql("UPDATE fedis.accounts SET locked=true WHERE username='team'")
    world.sql(f"DELETE FROM fedis.notifications WHERE recipient_id={ids['team']}")
    sam("POST", f"/statuses/{answers[9]}/favourite")
    it.reported(1, "team")
    write("Only for the team", visibility="direct", recipient_ids=[ids["team"]])
    it.reported(2, "team")
    world.sql(f"""INSERT INTO fedis.local_follows(follower,followed,active)
        VALUES ({ids["carol"]},{ids["team"]},false)""")
    it.reported(3, "team")
    colleague.goto(FEDIS + "/settings")
    wants = "Carol @carol@peer.test wants to follow you"
    likes = "sam @sam liked your post"
    everything = (wants, mentions[0], likes)
    counted("Settings", "3", colleague)
    it.act_for("team")
    page.goto(FEDIS + "/settings")
    counted("Settings", "2")
    page.goto(FEDIS + "/notifications")
    told(wants, likes)
    expect(entry(wants)).to_contain_text(
        "Your role on @team doesn't allow this. Ask an owner."
    )
    expect(entry(wants).get_by_role("button")).to_have_count(1)
    press(entry(likes), "Dismiss")
    told(wants)
    counted("Inbox")
    counted("Settings", "3", colleague)
    colleague.goto(FEDIS + "/notifications")
    told(*everything, tab=colleague)
    expect(
        entry(wants, colleague).get_by_role("button", name="Approve")
    ).to_be_visible()

    # Emptying the inbox needs a second thought and is nobody else's business.
    press(main, "Clear inbox")
    dialog = page.get_by_role("dialog", name="Clear the whole inbox?")
    expect(dialog).to_contain_text("Nothing changes for others who act for @team.")
    inspect(page)
    press(dialog, "Cancel")
    told(wants)
    press(main, "Clear inbox")
    press(dialog, "Clear inbox")
    expect(notice_of(page)).to_have_text("Inbox cleared.")
    told()
    expect(main).to_contain_text("Nothing here yet.")
    inspect(page)
    colleague.reload()
    told(*everything, tab=colleague)


def sift(world, browser):
    """Answer follow requests and read an inbox with a thousand unread entries."""
    seed_stories(world, 1, 1000, silent=True)
    it = begin_with_inbox(world, browser)
    page, main, sam, ids = it.page, it.main, it.sam, it.ids
    told, entry, show, counted = it.told, it.entry, it.show, it.counted
    follow = f"/accounts/{ids['alex']}/follow"
    unfollow = f"/accounts/{ids['alex']}/unfollow"
    wants, follows = "sam @sam wants to follow you", "sam @sam follows you"
    gone = "This request from @sam is no longer open. A new one appears as a new entry."

    def state():
        return world.sql(f"""SELECT active FROM fedis.local_follows
            WHERE follower={ids["sam"]} AND followed={ids["alex"]}""")

    world.sql("UPDATE fedis.accounts SET locked=true WHERE username='alex'")
    page.goto(FEDIS + "/notifications")
    expect(main).to_contain_text("Nothing here yet.")

    # Rejected, and then approved
    sam("POST", unfollow)
    sam("POST", follow)
    show("Show 1 new entry")
    told(wants)
    inspect(page)
    press(entry(wants), "Reject")
    expect(notice_of(page)).to_have_text("Request rejected. @sam can ask again.")
    told()
    assert state() == ""
    sam("POST", follow)
    show("Show 1 new entry")
    press(entry(wants), "Approve")
    expect(notice_of(page)).to_have_text(
        "@sam follows you now and can read your posts to followers."
    )
    assert state() == "t"
    show("Show 1 new entry")
    told(follows)

    # Withdrawn while the entry is on screen
    sam("POST", unfollow)
    sam("POST", follow)
    show("Show 1 new entry")
    expect(entry(wants)).to_be_visible()
    sam("POST", unfollow)
    press(entry(wants), "Approve")
    expect(notice_of(page)).to_have_text(gone)
    expect(entry(wants)).to_have_count(0)
    assert state() == ""

    # Withdrawn while it waits. The next look takes the offer back.
    sam("POST", follow)
    offer = page.get_by_role("button", name="Show 1 new entry")
    expect(offer).to_be_visible()
    sam("POST", unfollow)
    expect(offer).to_have_count(0, timeout=75_000)

    # Replaced. Only the entry of the new request approves it.
    sam("POST", follow)
    show("Show 1 new entry")
    sam("POST", unfollow)
    sam("POST", follow)
    expect(offer).to_be_visible()
    press(entry(wants), "Approve")
    expect(notice_of(page)).to_have_text(gone)
    assert state() == "f"
    show("Show 1 new entry")
    press(entry(wants), "Approve")
    expect(notice_of(page)).to_contain_text("@sam follows you now")
    assert state() == "t"

    show("Show 1 new entry")
    expect(entry(follows)).to_be_visible()

    # A thousand mentions. Three likes of one post lie between them.
    world.sql("DELETE FROM fedis.notifications")
    own = it.publish("Soup at eight")

    def mentioned(first, last):
        world.sql(f"""SET session_replication_role=replica;
            INSERT INTO fedis.notifications(recipient_id,kind,source_event_id,sender_id,post_id)
            SELECT {ids["alex"]},'mention',100000+n,{ids["team"]},100000+n
            FROM generate_series({first},{last}) n ORDER BY n""")

    def like(name):
        world.sql(f"""INSERT INTO fedis.interactions(account_id,post_id,kind)
            VALUES ({ids[name]},{own},'favourite')""")

    mentioned(1, 900)
    like("sam")
    it.reported(901)
    mentioned(901, 970)
    like("team")
    it.reported(972)
    mentioned(971, 1000)
    like("carol")
    it.reported(1003)
    page.goto(FEDIS + "/home")
    counted("Home", "99+")
    page.goto(FEDIS + "/notifications")
    grown = "Carol @carol@peer.test, team @team and 1 other liked your post"
    expect(page.locator("#list h2").first).to_have_text(grown)
    counted("Inbox")

    # Down through the entries. None is missing and the group appears only once.
    seen = {}
    page.mouse.move(400, 300)
    while len(seen) < 180:
        for number, words in page.evaluate("""() =>
                [...document.querySelectorAll("#list [data-id]")].map(row =>
                    [row.dataset.id, row.querySelector("h2").innerText])"""):
            seen[int(number)] = words
        page.mouse.wheel(0, 3000)
        page.wait_for_timeout(50)
    assert sum("liked" in words for words in seen.values()) == 1
    wanted = world.sql(f"""SELECT string_agg(id::text,',' ORDER BY id DESC)
        FROM fedis.notifications WHERE recipient_id={ids["alex"]} AND id>={min(seen)}
            AND (kind='mention' OR id={max(seen)})""")
    assert ",".join(map(str, sorted(seen, reverse=True))) == wanted

    # The reader stays in place, whatever arrives, and after a reload.
    page.wait_for_timeout(500)
    place = page.evaluate(PLACE, "#list")
    write = partial(it.publish, "Hello @alex", sam)
    write()
    it.reported(1004)
    counted("Inbox", "1")
    stays(page, place, "a new entry moved the list")
    page.reload()
    stays(page, place, "the inbox forgot its place")
    expect(page.get_by_role("button", name="Show 1 new entry")).to_be_visible()
    # Older entries are on screen. They do not take the marker back.
    marker = f"""SELECT last_read FROM fedis.notification_markers m
        JOIN fedis.account_memberships a ON a.id=m.membership_id
        WHERE account_id={ids["alex"]}"""
    assert world.sql(marker) == str(max(seen))
    show("Show 1 new entry")
    expect(page.locator("#list h2").first).to_have_text("sam mentioned you")
    counted("Inbox")
    assert world.sql(marker) == world.sql("SELECT max(id) FROM fedis.notifications")


def admit(world, browser):
    """Decide who gets through to the inbox while others go on writing."""
    it = begin_with_inbox(world, browser)
    page, main, sam, ids = it.page, it.main, it.sam, it.ids
    colleague, caller = elsewhere(world, browser, "jo")
    team = caller("team")
    # Alex follows nobody, so private mentions wait.
    world.sql(f"DELETE FROM fedis.local_follows WHERE follower={ids['alex']}")
    private = {"visibility": "direct", "recipient_ids": [ids["alex"]]}
    policy = "/settings/notifications"

    def section(tab=page):
        return tab.get_by_role("region", name="Waiting for your decision")

    def asks(name, tab=page):
        """The request of somebody, wherever it is"""
        heading = tab.get_by_role("heading", name=re.compile(rf"@{name} wrote to you"))
        return tab.locator("#list [data-id] > article").filter(has=heading)

    def entries(*sentences):
        """What the inbox itself shows, from top to bottom"""
        expect(page.locator("#list ol h2")).to_have_text(list(sentences))

    def said(text, tab=page):
        expect(notice_of(tab)).to_have_text(text)

    def waits(count, name="alex"):
        """Wait until Fedis has worked off the events."""
        found = f"""SELECT count(*) FROM fedis.notifications
            WHERE filtered AND recipient_id={ids[name]}"""
        admin.wait_for(lambda: world.sql(found) == str(count))

    def visit(path, tab=page):
        world.sql("DELETE FROM fedis.abuse_counts")
        tab.goto(FEDIS + path)
        expect(tab.get_by_role("heading", level=1)).to_be_visible()

    it.publish("Is the hall free?", sam, **private)
    waits(1)
    it.publish("Hello @alex", team)
    it.reported(2)
    visit("/notifications")
    entries("team mentioned you")
    it.counted("Inbox")
    expect(section()).to_contain_text("Is the hall free?")
    inspect(page)

    # The page waits for Fedis. A failure changes nothing.
    page.route("**/accept", lambda route: route.abort())
    press(asks("sam"), "Accept")
    said("Fedis isn't answering.")
    page.unroute("**/accept")
    expect(asks("sam").get_by_role("button", name="Accept")).to_be_focused()
    press(asks("sam"), "Accept")
    accepted = (
        "Accepted. Entries from @{} now go to the inbox, also those that have waited."
    )
    said(accepted.format("sam"))
    expect(section()).to_have_count(0)
    # It is older than what is on screen and takes its place there by itself.
    entries("team mentioned you", "sam sent you a private mention")
    expect(main.get_by_role("button", name=re.compile("^Show"))).to_have_count(0)
    it.publish("And tomorrow?", sam, **private)
    it.show("Show 1 new entry")
    entries(
        "sam sent you a private mention",
        "team mentioned you",
        "sam sent you a private mention",
    )

    # Somebody else decides first. The next message makes a new request.
    it.publish("Minutes of the meeting", team, spoiler_text="Internal", **private)
    waits(1)
    page.reload()
    expect(asks("team")).to_contain_text("Internal")
    expect(asks("team")).not_to_contain_text("Minutes")
    other = page.context.new_page()
    visit("/notifications/requests", other)
    at(other, "/notifications/requests", "Inbox")
    press(asks("team", other), "Dismiss")
    said("Dismissed. If @team writes to you again, that makes a new request.", other)
    expect(other.get_by_role("main")).to_contain_text(
        "Nobody is waiting for a decision."
    )
    press(asks("team"), "Accept")
    said(
        "This request from @team is no longer open. A new one appears as a new request."
    )
    expect(section()).to_have_count(0)
    waits(0)
    it.publish("Once more", team, **private)
    waits(1)
    it.publish("And again", team, **private)
    waits(2)
    other.reload()
    expect(asks("team", other)).to_contain_text("wrote to you 2 times")
    expect(asks("team", other)).to_contain_text("And again")
    expect(asks("team", other)).not_to_contain_text("Minutes")
    other.close()

    # Many people at once. Three stand above the inbox and all on their own page.
    world.sql(f"""SET session_replication_role=replica;
        INSERT INTO fedis.account_ids SELECT 900000+n,'https://peer.test/users/guest'||n
            FROM generate_series(1,50) n;
        INSERT INTO fedis.accounts(id,kind,username) SELECT 900000+n,'remote','guest'||n
            FROM generate_series(1,50) n;
        INSERT INTO fedis.remote_actors(account_id,handle,key_id,public_pem,inbox)
            SELECT 900000+n,'guest'||n||'@peer.test','key'||n,'pem','https://peer.test/inbox'
            FROM generate_series(1,50) n;
        INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,
                audience,source_text,content_html)
            SELECT 90000+n,900000+n,'https://peer.test/guest/'||n,'https://peer.test/',now(),
                now(),'public','Letter '||n,'<p>Letter '||n||'</p>' FROM generate_series(1,50) n;
        INSERT INTO fedis.notifications(recipient_id,sender_id,kind,source_event_id,post_id,filtered)
            SELECT {ids["alex"]},900000+n,'mention',90000+n,90000+n,true
            FROM generate_series(1,50) n ORDER BY n""")
    visit("/notifications")
    letters = section().locator("article")
    expect(letters).to_have_count(3)
    expect(letters).to_contain_text(["Letter 50", "Letter 49", "Letter 48"])
    press(letters.first, "Dismiss")
    expect(letters).to_contain_text(["Letter 49", "Letter 48", "Letter 47"])
    expect(letters.first).to_be_focused()
    page.keyboard.press("j")
    expect(letters.nth(1)).to_be_focused()
    section().get_by_role("link", name="Show all requests").press("Enter")
    at(page, "/notifications/requests", "Inbox")
    listed = page.locator("#list ol article")
    expect(listed.first).to_contain_text("Letter 49")
    inspect(page)
    for _ in range(20):
        page.mouse.wheel(0, 3000)
        if main.get_by_text("No older requests").is_visible():
            break
        page.wait_for_timeout(150)
    expect(main.get_by_text("No older requests")).to_be_visible()
    expect(listed).to_have_count(50)
    expect(listed.last).to_contain_text("And again")
    # Opening the post and coming back changes nothing.
    listed.last.get_by_role("link", name="And again").press("Enter")
    expect(page.locator("#detail")).to_contain_text("And again")
    page.go_back()
    expect(asks("team")).to_be_visible()

    # Six rules. Each choice counts at once and can be taken back.
    page.evaluate("scrollTo(0, 0)")
    main.get_by_role("link", name="Who can notify you").press("Enter")
    at(page, policy, "Who can notify you")
    expect(main).to_contain_text("What is dropped is gone for good.")
    choices = main.get_by_role("combobox")
    expect(choices).to_have_count(6)
    drop = "are dropped for good"
    for choice in choices.all():
        expect(choice.get_by_role("option")).to_have_text(
            ["go to the inbox", "wait as a request", drop]
        )
    inspect(page)

    def rule(name):
        return world.sql(f"""SELECT notification_policy->>'for_{name}'
            FROM fedis.accounts WHERE id={ids["alex"]}""")

    strangers = main.get_by_label("Private mentions from people you don't follow")
    expect(strangers).to_have_value("filter")
    strangers.select_option(drop)
    said("Saved. This counts from now on.")
    assert rule("private_mentions") == "drop"
    press(page.locator("main ~ div"), "Undo")
    expect(strangers).to_have_value("filter")
    said("Saved. This counts from now on.")
    assert rule("private_mentions") == "filter"
    page.route("**/policy", lambda route: route.abort())
    strangers.select_option(drop)
    said("Fedis isn't answering.")
    expect(strangers).to_have_value("filter")
    page.unroute("**/policy")
    # Two choices in a row, while the first one is still on its way
    late = []

    def hold(route):
        if late:
            route.continue_()
        else:
            late.append(route)

    page.route("**/policy", hold)
    strangers.select_option(drop)
    main.get_by_label("Entries from bots you don't follow").select_option(drop)
    admin.wait_for(lambda: page.wait_for_timeout(50) or late)
    expect(strangers).to_have_value("drop")
    late[0].continue_()
    admin.wait_for(lambda: page.wait_for_timeout(50) or rule("bots") == "drop")
    page.unroute("**/policy")
    assert rule("private_mentions") == "drop"
    page.reload()
    expect(strangers).to_have_value("drop")

    # A dropped mention leaves no trace in the inbox. The post itself is there.
    dropped = it.publish("Too late", team, **private)
    admin.wait_for(
        lambda: (
            world.sql(f"""SELECT count(*) FROM fedis.notification_suppression
            WHERE source_event_id={dropped}""")
            == "1"
        )
    )
    visit("/notifications/requests")
    expect(listed.first).to_contain_text("Letter 49")
    expect(main).not_to_contain_text("Too late")
    visit(f"/@team/{dropped}")
    expect(page.locator("#detail")).to_contain_text("Too late")

    # Clearing the inbox is about those who wait, too.
    visit("/notifications")
    expect(letters).to_have_count(3)
    press(main, "Clear inbox")
    dialog = page.get_by_role("dialog", name="Clear the whole inbox?")
    expect(dialog).to_contain_text("those that wait as a request")
    press(dialog, "Clear inbox")
    said("Inbox cleared.")
    entries()
    expect(section()).to_have_count(0)

    # Alex may not decide for the team, and later not about what they cannot read.
    world.sql(f"DELETE FROM fedis.local_follows WHERE follower={ids['team']}")
    world.sql(f"""UPDATE fedis.accounts SET notification_policy=notification_policy
        || '{{"for_not_following":"filter"}}' WHERE id={ids["team"]}""")
    it.publish(
        "Only for the owners", sam, visibility="direct", recipient_ids=[ids["team"]]
    )
    it.publish("For the whole @team", sam)
    waits(2, "team")
    it.act_for("team")
    visit("/notifications")
    expect(asks("sam")).to_contain_text("For the whole @team")
    expect(section()).not_to_contain_text("2 times")
    denied = "Your role on @team doesn't allow this. Ask an owner."
    expect(asks("sam")).to_contain_text(denied)
    expect(asks("sam").get_by_role("button")).to_have_count(0)
    visit(policy)
    expect(main).to_contain_text(denied)
    expect(choices.first).to_have_value("filter")
    expect(choices.first).to_be_disabled()
    # Tokens end with a change of permissions. Leave this one alone.
    world.sql(f"""SET session_replication_role=replica;
        INSERT INTO fedis.membership_permissions
            SELECT m.id,'manage_notifications',true FROM fedis.account_memberships m
            JOIN fedis.users u ON u.id=m.user_id WHERE m.account_id={ids["team"]}
                AND u.email='{world.people["alex"].email}'""")
    visit("/notifications")
    press(asks("sam"), "Accept")
    said(
        "Your role doesn't let you read everything in this request. Ask an owner to decide."
    )
    expect(asks("sam")).to_be_visible()
    # Whoever may read all of it sees both and can decide.
    waits(2, "team")
    colleague.evaluate(
        """(own) => {
            sessionStorage.setItem('fedis-profile', own);
            localStorage.setItem('fedis-profile', own);
        }""",
        membership(act(colleague), "team"),
    )
    visit("/notifications", colleague)
    expect(asks("sam", colleague)).to_contain_text("wrote to you 2 times")
    press(asks("sam", colleague), "Accept")
    said(accepted.format("sam"), colleague)
    waits(0, "team")
    page.reload()
    entries("sam mentioned you")
    # What was accepted for the team counts for all who act for it.
    expect(section()).to_have_count(0)


def begin_with_people(world, browser):
    """Let Alex and Sam change what they are to each other."""
    it = begin_with_posts(world, browser)
    page = it.page
    it.ids = {
        name: world.sql(f"SELECT id FROM fedis.accounts WHERE username='{name}'")
        for name in ("alex", "sam", "team")
    }
    it.ids["carol"] = world.sql(
        "SELECT account_id FROM fedis.remote_actors WHERE handle='carol@peer.test'"
    )

    def follow(one, other):
        """t is a follow and f a request"""
        return world.sql(f"""SELECT active FROM fedis.local_follows
            WHERE follower={it.ids[one]} AND followed={it.ids[other]}""")

    def row(name, tab=page):
        """Somebody in a list of people"""
        return tab.locator(f"#list [data-id='{it.ids[name]}'] > article")

    def told(text, tab=page):
        expect(notice_of(tab)).to_have_text(text)

    def undo(text, tab=page):
        press(tab.locator("main ~ div"), "Undo")
        told(text, tab)

    def visit(path, title, name=None, tab=page):
        world.sql("DELETE FROM fedis.abuse_counts")
        tab.goto(FEDIS + path)
        at(tab, path, title, name)

    def agree(place, question, *effects):
        """Read what a step ends for good and agree to it."""
        dialog = place.get_by_role("dialog", name=question)
        for effect in effects:
            expect(dialog).to_contain_text(effect)
        press(dialog, re.sub(r" @\S+\?$", "", question))
        expect(dialog).to_have_count(0)

    it.follow, it.person, it.told, it.undo = follow, row, told, undo
    it.visit, it.agree, it.detail = visit, agree, page.locator("#detail")
    return it


def discover(world, browser):
    """Find people, posts and hashtags, follow a hashtag and arrive from elsewhere."""
    it = begin_with_people(world, browser)
    page, reader, main, detail = it.page, it.reader, it.main, it.detail
    told, undo, publish = it.told, it.undo, it.publish
    lists = page.locator("#list")
    world.sql(
        "UPDATE fedis.accounts SET indexable=true WHERE username IN ('sam','alex')"
    )
    fresh = publish("Fresh bread #baking", it.sam)
    secret = publish("Secret bread", it.sam, visibility="private")
    mine = publish("My bread")
    loaves = " ".join(f"#loaf{n:02}" for n in range(1, 61))
    publish(loaves, it.sam)
    # A copy of a post from another server
    copy = world.sql(f"""WITH post AS (INSERT INTO fedis.posts(id,author_id,object_uri,url,
            published_at,received_at,content_html,audience)
        SELECT max(id)+1,{it.ids["carol"]},'https://peer.test/users/carol/statuses/9',
            'https://peer.test/@carol/9',now(),now(),'<p>From afar</p>','public'
        FROM fedis.posts RETURNING id) SELECT id FROM post""")
    asked = []

    def note(request):
        if "/api/v2/search" in request.url:
            asked.append(parse_qs(urlsplit(request.url).query))

    page.on("request", note)
    field = main.get_by_role("searchbox")

    def look_for(words, tab=page):
        box = tab.get_by_role("searchbox")
        box.fill(words)
        box.press("Enter")

    def results(words, tab=page):
        query = urlencode({"q": words})
        expect(tab).to_have_url(f"{FEDIS}/search?{query}")
        return tab.locator("#list")

    # The key leads into the field. Until something is there, the page explains it.
    page.goto(FEDIS + "/home")
    at(page, "/home", "Home")
    page.keyboard.press("/")
    at(page, "/search", "Search")
    expect(field).to_be_focused()
    expect(main).to_contain_text("in:library")
    inspect(page)
    field.press("Enter")
    expect(page).to_have_url(FEDIS + "/search")
    assert not asked, "an empty field asked for something"

    look_for("bread")
    found = results("bread")
    expect(it.row(page, fresh)).to_be_visible()
    expect(it.row(page, mine)).to_be_visible()
    expect(it.row(page, secret)).to_have_count(0)
    expect(found.get_by_role("region")).to_have_count(1)
    expect(found.get_by_role("region", name="Posts")).to_be_visible()
    expect(main).not_to_contain_text("in:library")
    inspect(page)
    assert asked == [{"q": ["bread"], "limit": ["6"]}]
    field.fill("")
    expect(main).to_contain_text("in:library")
    look_for("bread -fresh")
    results("bread -fresh")
    expect(it.row(page, mine)).to_be_visible()
    expect(it.row(page, fresh)).to_have_count(0)
    look_for("bread from:@sam")
    results("bread from:@sam")
    expect(it.row(page, fresh)).to_be_visible()
    expect(it.row(page, mine)).to_have_count(0)

    # A post can go or become private while no event arrives. The next look every
    # minute finds out, in the mixed results as well.
    gone, closed, open_ = (publish(f"Stale {n}", it.sam) for n in ("a", "b", "c"))
    tab = page.context.new_page()
    tab.clock.install()
    for more in ("", "&type=statuses"):
        tab.goto(f"{FEDIS}/search?q=stale{more}")
        for number in (gone, closed, open_):
            expect(it.row(tab, number)).to_be_visible()
    tab.go_back()
    expect(it.row(tab, gone)).to_be_visible()
    world.sql(f"UPDATE fedis.posts SET audience='followers' WHERE id={closed}")
    delete(world, gone)
    tab.clock.run_for(75_000)
    for number in (gone, closed):
        expect(it.row(tab, number)).to_have_count(0)
    expect(it.row(tab, open_)).to_be_visible()
    tab.close()

    # What Fedis cannot read or find
    for words, answer in (
        ('"bread', "doesn't understand this search"),
        ("from:@sam", "doesn't understand this search"),
        ("nowhere", "Fedis found nothing for “nowhere”."),
        ("<b>&", "Fedis found nothing for “<b>&”."),
    ):
        asked.clear()
        look_for(words)
        expect(results(words)).to_contain_text(answer)
        assert len(asked) == 1, words
    asked.clear()
    page.goto(f"{FEDIS}/search?q={'ü' * 513}")
    expect(lists).to_contain_text("This is too long for a search.")
    assert not asked

    # A mixed page leads to all results of one kind, which load on the way down.
    look_for("loaf")
    found = results("loaf")
    expect(found.get_by_role("link", name=re.compile("^#loaf"))).to_have_count(5)
    found.get_by_role("link", name="All hashtags").click()
    expect(page).to_have_url(f"{FEDIS}/search?q=loaf&type=hashtags")
    rows = lists.locator("[data-id]")
    expect(rows).to_have_count(60)
    rows.last.scroll_into_view_if_needed()
    expect(lists).to_contain_text("No more results")
    inspect(page)
    rows.last.get_by_role("link").click()
    at(page, "/tags/loaf60", "#loaf60")
    page.go_back()
    expect(rows.last.get_by_role("link")).to_be_in_viewport()

    # A handle and an address open at once, and the step back skips the search.
    page.goto(FEDIS + "/search")
    for words, path, title, name in (
        ("@sam@one.test", "/@sam", "@sam", "sam"),
        ("carol@peer.test", "/@carol@peer.test", "@carol@peer.test", "Carol"),
        ("https://one.test/@sam", "/@sam", "@sam", "sam"),
        (f"https://one.test/@sam/{fresh}", f"/@sam/{fresh}", "Conversation", None),
        (
            f"https://one.test/@carol@peer.test/{copy}",
            f"/@carol@peer.test/{copy}",
            "Conversation",
            None,
        ),
    ):
        look_for(words)
        at(page, path, title, name)
        page.wait_for_timeout(200)
        page.reload()
        at(page, path, title, name)
        page.go_back()
        at(page, "/search", "Search")
    for words in ("@nobody@peer.test", "https://peer.test/@carol/9"):
        asked.clear()
        look_for(words)
        expect(results(words)).to_contain_text(f"Fedis can't find {words}.")
        assert asked[-1]["resolve"] == ["true"]

    # Fedis serves two searches at a time. The others wait for their turn.
    tabs = [page.context.new_page() for _ in range(5)]
    for tab in tabs:
        tab.goto(FEDIS + "/search")
        expect(tab.get_by_role("searchbox")).to_be_visible()
    for tab in tabs:
        look_for("bread", tab)
    for tab in tabs:
        expect(it.row(tab, fresh)).to_be_visible(timeout=15_000)
        tab.close()

    # Hashtags
    it.visit("/tags/BAKING", "#baking")
    expect(it.row(page, fresh)).to_be_visible()
    inspect(page)
    state = "SELECT count(*) FROM fedis.tag_follows WHERE tag='baking'"
    press(lists, "Follow")
    told("You follow #baking now. Public posts with it appear in Home.")
    expect(lists.get_by_role("button", name="Unfollow")).to_be_focused()
    assert world.sql(state) == "1"
    page.reload()
    press(lists, "Unfollow")
    told(
        "You no longer follow #baking. Posts leave Home unless you follow their authors."
    )
    assert world.sql(state) == "0"
    undo("You follow #baking now. Public posts with it appear in Home.")
    assert world.sql(state) == "1"
    page.goto(FEDIS + "/home")
    expect(it.row(page, fresh)).to_be_visible()
    page.goto(FEDIS + "/tags/baking")
    page.route("**/unfollow", lambda route: route.abort())
    press(lists, "Unfollow")
    told("Fedis isn't answering.")
    page.unroute_all()
    expect(lists.get_by_role("button", name="Unfollow")).to_be_visible()
    it.visit("/tags/nothing", "#nothing")
    expect(lists).to_contain_text("Fedis knows no public post with #nothing yet.")
    it.visit("/tags/2026", "#2026")
    expect(lists).to_contain_text("This can't be a hashtag.")
    expect(lists.get_by_role("button", name="Follow")).to_have_count(0)

    # An editor may search for the team, but not follow for it.
    it.act_for("team")
    page.reload()
    it.visit("/tags/baking", "#baking")
    press(lists, "Follow")
    told("Your role on @team doesn't allow this. Ask an owner.")
    it.act_for("alex")

    # Another server knows where its visitors can follow.
    finger = call(page, "GET", "/.well-known/webfinger?resource=acct:sam@one.test")
    finger = json.loads(finger) if isinstance(finger, str) else finger
    templates = {link["rel"]: link.get("template") for link in finger["links"]}
    begin = FEDIS + "/authorize_interaction?uri="
    assert templates["http://ostatus.org/schema/1.0/subscribe"] == begin + "{uri}"
    assert templates["https://w3id.org/fep/3b86/Object"] == begin + "{object}"
    before = world.sql("SELECT count(*) FROM fedis.local_follows")
    for uri, path, title, name in (
        ("https://one.test/users/sam", "/@sam", "@sam", "sam"),
        ("acct:carol@peer.test", "/@carol@peer.test", "@carol@peer.test", "Carol"),
        (f"https://one.test/@sam/{fresh}", f"/@sam/{fresh}", "Conversation", None),
    ):
        page.goto(FEDIS + "/authorize_interaction?" + urlencode({"uri": uri}))
        at(page, path, title, name)
    for uri, answer in (
        ("https://peer.test/@nobody", "Fedis can't find https://peer.test/@nobody."),
        ("https://one.test/publish?reply=" + mine, "This link names no person"),
        ("javascript:alert(1)", "This link names no person"),
        ("", "This link names no person"),
    ):
        page.goto(FEDIS + "/authorize_interaction?" + urlencode({"uri": uri}))
        expect(detail).to_contain_text(answer)
    inspect(page)
    assert world.sql("SELECT count(*) FROM fedis.local_follows") == before

    # A visitor finds people and hashtags that Fedis knows and nothing else.
    context = new_context(world, browser)
    visitor = context.new_page()
    requests = []
    visitor.on("request", lambda request: requests.append(request.url))
    visitor.goto(FEDIS + "/")
    visitor.get_by_role("link", name="Search").click()
    at(visitor, "/search", "Search")
    expect(visitor.get_by_role("main")).not_to_contain_text("in:library")
    expect(visitor.get_by_role("main")).to_contain_text("Sign in to find posts")
    inspect(visitor)
    look_for("bread", visitor)
    expect(results("bread", visitor)).to_contain_text("Fedis found nothing")
    expect(visitor.locator("[data-id]")).to_have_count(0)
    look_for("sam", visitor)
    results("sam", visitor)
    person = visitor.locator(f"[data-id='{it.ids['sam']}']")
    expect(person).to_be_visible()
    expect(person.get_by_role("button")).to_have_count(0)
    look_for("loaf", visitor)
    results("loaf", visitor).get_by_role("link", name="All hashtags").click()
    expect(visitor.locator("[data-id]")).to_have_count(40)
    expect(visitor.get_by_role("main")).to_contain_text("Sign in to find posts")
    look_for("@carol@peer.test", visitor)
    at(visitor, "/@carol@peer.test", "@carol@peer.test", "Carol")
    visitor.goto(FEDIS + "/tags/baking")
    expect(it.row(visitor, fresh)).to_be_visible()
    expect(visitor.get_by_role("button", name="Follow")).to_have_count(0)
    assert not [url for url in requests if "resolve" in url]
    # A crafted link asks nobody anything until somebody signs in.
    requests.clear()
    visitor.goto(FEDIS + "/authorize_interaction?uri=acct:carol@peer.test")
    at(visitor, "/authorize_interaction?uri=acct:carol@peer.test", "Sign in")
    visitor.wait_for_timeout(500)
    assert not [url for url in requests if "search" in url or "carol@" in url[60:]]
    sign_in(visitor, world.people["sam"])
    at(visitor, "/@carol@peer.test", "@carol@peer.test", "Carol")
    assert world.sql("SELECT count(*) FROM fedis.local_follows") == before
    context.close()

    # In German on a phone, where a profile covers the results
    reader.set_viewport_size({"width": 390, "height": 844})
    reader.goto(FEDIS + "/settings")
    reader.evaluate("localStorage.setItem('fedis-language', 'de')")
    reader.goto(FEDIS + "/search")
    expect(reader.get_by_role("main")).to_contain_text("Beiträge genauer finden")
    inspect(reader)
    look_for("bread", reader)
    results("bread", reader)
    it.row(reader, fresh).focus()
    reader.keyboard.press("o")
    at(reader, f"/@sam/{fresh}", "Unterhaltung")
    reader.go_back()
    expect(it.row(reader, fresh)).to_be_visible()


def arrange(world, browser):
    """Browse public posts and sort followed people into lists, up to their end."""
    it = begin_with_people(world, browser)
    page, reader, main, detail = it.page, it.reader, it.main, it.detail
    ids, told, undo, visit, publish = it.ids, it.told, it.undo, it.visit, it.publish
    lists = page.locator("#list")
    fresh = publish("Fresh bread", it.sam)
    # Somebody on another server, whom nobody follows
    dave = world.sql("""SELECT fedis.cache_actor('https://peer.test/users/dave','dave',
        'peer.test','https://peer.test/users/dave#key','unused','https://peer.test/d',NULL)""")
    afar = world.sql(f"""WITH post AS (INSERT INTO fedis.posts(id,author_id,object_uri,url,
            published_at,received_at,content_html,audience)
        SELECT max(id)+1,{dave},'https://peer.test/users/dave/statuses/9',
            'https://peer.test/@dave/9',now(),now(),'<p>From afar</p>','public'
        FROM fedis.posts RETURNING id) SELECT id FROM post""")

    # Public pages. New posts wait until somebody asks for them.
    visitor = new_context(world, browser).new_page()
    visitor.goto(FEDIS + "/search")
    visitor.get_by_role("link", name="Public posts by people on this server.").click()
    page.goto(FEDIS + "/public/local")
    for tab in (visitor, page):
        at(tab, "/public/local", "Public posts")
        expect(it.row(tab, fresh)).to_be_visible()
        expect(it.row(tab, afar)).to_have_count(0)
        inspect(tab)
        tab.get_by_role("link", name="All known servers").click()
        at(tab, "/public", "Public posts")
        expect(it.row(tab, afar)).to_be_visible()
        expect(it.row(tab, fresh)).to_be_visible()
    later = publish("Later bread", it.sam)
    for tab in (visitor, page):
        tab.wait_for_timeout(300)
        expect(it.row(tab, later)).to_have_count(0)
        press(tab.get_by_role("main"), "Refresh")
        expect(it.row(tab, later)).to_be_visible()
        expect(tab.get_by_role("heading", level=1)).to_be_focused()
    # Only followers find limited people here, and blocked people are nowhere.
    limit = f"""INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
        VALUES ({ids["sam"]},{ids["alex"]},'silence','drill')"""
    world.sql(limit)
    for tab in (visitor, page):
        press(tab.get_by_role("main"), "Refresh")
        expect(it.row(tab, later)).to_have_count(0)
        expect(it.row(tab, afar)).to_be_visible()
    world.sql(f"""INSERT INTO fedis.local_follows(follower,followed,active)
        VALUES ({ids["alex"]},{ids["sam"]},true)""")
    for tab, count in ((visitor, 0), (page, 1)):
        press(tab.get_by_role("main"), "Refresh")
        expect(it.row(tab, afar)).to_be_visible()
        expect(it.row(tab, later)).to_have_count(count)
    world.sql(f"""UPDATE fedis.account_decisions SET reversed_at=now(),
        reversed_by=actor_id WHERE account_id={ids["sam"]}""")
    it.choose(it.row(page, afar), "Block @dave@peer.test")
    dialog = page.get_by_role("dialog")
    press(dialog, "Block")
    expect(it.row(page, afar)).to_have_count(0)
    press(main, "Refresh")
    expect(it.row(page, later)).to_be_visible()
    expect(it.row(page, afar)).to_have_count(0)
    visitor.context.close()

    # A first list. Without a name there is none.
    page.goto(FEDIS + "/home")
    page.get_by_role("navigation").first.get_by_role("link", name="Lists").click()
    at(page, "/lists", "Lists")
    expect(main).to_contain_text("There are no lists yet.")
    press(main, "New list")
    dialog = page.get_by_role("dialog", name="New list")
    press(dialog, "Save")
    expect(dialog.get_by_role("alert")).to_have_text("Give the list a name.")
    expect(dialog.get_by_label("Name")).to_be_focused()
    inspect(page)
    dialog.get_by_label("Name").fill("  Bakers  ")
    page.route("**/api/v1/lists", lambda route: route.abort())
    press(dialog, "Save")
    expect(dialog.get_by_role("alert")).to_have_text("Fedis isn't answering.")
    expect(dialog.get_by_label("Name")).to_have_value("  Bakers  ")
    page.unroute_all()
    dialog.get_by_label("Name").press("Enter")
    expect(page).to_have_url(re.compile(r"/lists/\d+/members$"))
    number = page.url.split("/")[-2]
    path = f"/lists/{number}"
    at(page, path + "/members", "Bakers")
    expect(main).to_contain_text("Nobody is on this list yet.")

    def members():
        return world.sql(
            f"SELECT count(*) FROM fedis.list_members WHERE list_id={number}"
        )

    # Only people whom Alex follows are offered.
    find = main.get_by_label("Add somebody you follow")
    find.fill("team")
    expect(main).to_contain_text("You follow nobody with this name.")
    find.fill("@sa")
    found = main.locator("section section li")
    expect(found).to_have_count(1)
    press(found, "Add")
    told("@sam is on “Bakers” now.")
    expect(found.get_by_role("button", name="Take off")).to_be_focused()
    expect(it.person("sam")).to_be_visible()
    assert members() == "1"
    inspect(page)
    undo("@sam is no longer on “Bakers”.")
    expect(it.person("sam")).to_have_count(0)
    assert members() == "0"
    undo("@sam is on “Bakers” now.")
    expect(it.person("sam")).to_be_visible()
    find.fill("")
    expect(found).to_have_count(0)

    # A hundred people more, across pages. Whoever is taken off stays in place.
    world.sql("""SELECT fedis.cache_actor('https://peer.test/users/b'||n,'b'||n,'peer.test',
            'https://peer.test/users/b'||n||'#key','unused','https://peer.test/b'||n,NULL)
        FROM generate_series(1,100) n""")
    world.sql(f"""INSERT INTO fedis.local_follows(follower,followed,active)
        SELECT {ids["alex"]},account_id,true FROM fedis.remote_actors
        WHERE handle ~ '^b[0-9]+@peer.test$'""")
    world.sql(f"""INSERT INTO fedis.list_members SELECT {ids["alex"]},{number},account_id
        FROM fedis.remote_actors WHERE handle ~ '^b[0-9]+@peer.test$'""")
    visit(path + "/members", "Bakers")
    rows = lists.locator("[data-id]")
    expect(rows).to_have_count(80)
    # Sam stands on a page that nobody has loaded yet.
    expect(it.person("sam")).to_have_count(0)
    find.fill("sam")
    expect(found.get_by_role("button", name="Take off")).to_be_visible()
    find.fill("")
    for _ in range(20):
        if "No more people" in main.inner_text():
            break
        wheel(page, 4000)
        page.wait_for_timeout(100)
    expect(rows).to_have_count(101)
    expect(main).to_contain_text("No more people")
    names = rows.locator(".handle").all_inner_texts()
    assert len(set(names)) == 101, "a person stands in the list twice"
    middle = rows.filter(has_text=re.compile(r"@b50@peer\.test"))
    middle.scroll_into_view_if_needed()
    press(middle, "Take off")
    told("@b50@peer.test is no longer on “Bakers”.")
    expect(middle.get_by_role("button", name="Add")).to_be_focused()
    expect(rows).to_have_count(101)
    assert members() == "100"

    # Posts arrive while somebody reads, and only those of the list.
    page.get_by_role("link", name="Posts", exact=True).click()
    at(page, path, "Bakers")
    expect(it.row(page, later)).to_be_visible()
    inspect(page)
    publish("Not for this list")
    live = publish("Live bread", it.sam)
    began = time.monotonic()
    press(lists, "Show 1 new post")
    assert time.monotonic() - began < 5, "the list waited for the look every minute"
    expect(it.row(page, live)).to_be_visible()
    it.sam("DELETE", f"/statuses/{live}")
    expect(it.row(page, live)).to_have_count(0)

    # The rule decides about replies.
    parent = world.sql(
        f"SELECT id FROM fedis.posts WHERE author_id={ids['alex']} LIMIT 1"
    )
    own = publish("More bread", it.sam, in_reply_to_id=later)
    other = publish("A question", it.sam, in_reply_to_id=publish("Which bread?"))
    followed = world.sql("""SELECT account_id FROM fedis.remote_actors
        WHERE handle='b50@peer.test'""")
    crumbs = world.sql(f"""WITH post AS (INSERT INTO fedis.posts(id,author_id,object_uri,url,
            published_at,received_at,content_html,audience)
        SELECT max(id)+1,{followed},'https://peer.test/b50/1','https://peer.test/b50/1',
            now(),now(),'<p>Crumbs</p>','public' FROM fedis.posts RETURNING id)
        SELECT id FROM post""")
    outside = publish("Crumbs of whom?", it.sam, in_reply_to_id=crumbs)
    assert parent
    for rule, text, shown in (
        ("To people on this list", "Replies only to people on this list", {own}),
        ("To anyone you follow", "Replies only to people you follow", {own, outside}),
        ("None", "No replies", set()),
    ):
        world.sql("DELETE FROM fedis.abuse_counts")
        press(main, "Change")
        dialog = page.get_by_role("dialog", name="Change list")
        dialog.get_by_label("Replies to show").select_option(label=rule)
        press(dialog, "Save")
        expect(dialog).to_have_count(0)
        expect(main).to_contain_text(text)
        page.reload()
        at(page, path, "Bakers")
        expect(it.row(page, later)).to_be_visible()
        for reply in (own, other, outside):
            expect(it.row(page, reply)).to_have_count(int(reply in shown))

    # An exclusive list takes its people out of home, at once and in all tabs.
    second = page.context.new_page()
    second.goto(FEDIS + "/home")
    expect(it.row(second, later)).to_be_visible()
    press(main, "Change")
    dialog = page.get_by_role("dialog", name="Change list")
    dialog.get_by_label("Name").fill("Night bakers")
    dialog.get_by_label("Keep these people out of Home").check()
    press(dialog, "Save")
    at(page, path, "Night bakers")
    expect(main).to_contain_text("Not in Home")
    expect(it.row(page, later)).to_be_visible()
    expect(it.row(second, later)).to_have_count(0)
    quiet = publish("Quiet bread", it.sam)
    press(lists, "Show 1 new post")
    expect(it.row(page, quiet)).to_be_visible()
    expect(second.get_by_role("button", name=re.compile("new post"))).to_have_count(0)

    # From the profile next to it. The list follows.
    page.evaluate("location.assign('/@sam')")
    at(page, "/@sam", "@sam", "sam")
    it.choose(detail.locator("header").first, "Choose lists")
    dialog = page.get_by_role("dialog", name="Lists with @sam")
    box = dialog.get_by_label("Night bakers")
    expect(box).to_be_checked()
    inspect(page)
    page.route("**/accounts", lambda route: route.abort())
    box.click()
    expect(dialog.get_by_role("alert")).to_have_text("Fedis isn't answering.")
    expect(box).to_be_checked()
    page.unroute_all()
    box.click()
    expect(box).not_to_be_checked()
    expect(it.row(second, later)).to_be_visible()
    box.click()
    expect(box).to_be_checked()
    press(dialog, "Done")
    expect(it.row(page, quiet)).to_be_visible()
    expect(it.row(second, later)).to_have_count(0)

    # Whoever is unfollowed leaves, also if they are followed again.
    press(detail, "Unfollow")
    expect(lists.locator(f"[data-id='{quiet}']")).to_have_count(0)
    undo("You follow @sam now. New posts appear in Home.")
    expect(it.row(second, later)).to_be_visible()
    assert members() == "99"
    it.alex("POST", f"/lists/{number}/accounts", {"account_ids": [ids["sam"]]})

    # The list ends while it is open here, on another computer and by its people.
    far, _ = elsewhere(world, browser, "alex")
    far.goto(FEDIS + path)
    far.get_by_role("main").get_by_role("button", name="@alex").click()
    at(far, path, "Night bakers")
    expect(it.row(far, quiet)).to_be_visible()
    second.goto(FEDIS + path + "/members")
    expect(second.locator("[data-id]").first).to_be_visible()
    # Nobody else learns that it exists.
    reader.goto(FEDIS + path)
    at(reader, path, "List")
    gone = "This list is gone, or it belongs to another profile."
    expect(reader.get_by_role("main")).to_contain_text(gone)
    visit(path, "Night bakers")
    far.wait_for_timeout(1500)
    press(main, "Delete list")
    dialog = page.get_by_role("dialog", name="Delete “Night bakers”?")
    expect(dialog).to_contain_text("their posts return to Home")
    press(dialog, "Cancel")
    assert members() == "100"
    press(main, "Delete list")
    press(dialog, "Delete list")
    at(page, "/lists", "Lists")
    expect(main).to_contain_text("There are no lists yet.")
    expect(second.get_by_role("main")).to_contain_text(gone)
    assert members() == "0"
    # Fedis ends the connection with the next event, so the client reads again.
    publish("After the list", it.sam)
    expect(far.get_by_role("main")).to_contain_text(gone)
    expect(it.row(far, quiet)).to_have_count(0)
    inspect(far)
    far.get_by_role("link", name="All lists").click()
    at(far, "/lists", "Lists")
    far.context.close()

    # An editor of the team reads why nothing can change.
    it.act_for("team")
    visit("/lists", "Lists")
    refusal = "Your role on @team doesn't allow this. Ask an owner."
    expect(main).to_contain_text(refusal)
    expect(main.get_by_role("button", name="New list")).to_have_attribute(
        "aria-disabled", "true"
    )
    it.act_for("alex")

    # In German on a phone
    reader.set_viewport_size({"width": 390, "height": 844})
    reader.goto(FEDIS + "/settings")
    reader.evaluate("localStorage.setItem('fedis-language', 'de')")
    reader.goto(FEDIS + "/lists")
    at(reader, "/lists", "Listen")
    press(reader.get_by_role("main"), "Neue Liste")
    dialog = reader.get_by_role("dialog", name="Neue Liste")
    dialog.get_by_label("Name").fill("Bäckereien " + "x" * 80)
    inspect(reader)
    press(dialog, "Speichern")
    expect(reader.get_by_role("main")).to_contain_text(
        "Auf dieser Liste steht noch niemand."
    )
    inspect(reader)


def befriend(world, browser):
    """Follow in both directions, here and on another server, and read the lists."""
    it = begin_with_people(world, browser)
    page, reader, main, detail = it.page, it.reader, it.main, it.detail
    follow, person, told, undo = it.follow, it.person, it.told, it.undo
    ids, visit, agree, choose = it.ids, it.visit, it.agree, it.choose
    news = it.publish("Fresh bread", it.sam)
    followed = "You follow @sam now. New posts appear in Home."
    unfollowed = "You no longer follow @sam. Their posts leave Home."
    asked = "Request sent. You follow @{} as soon as it is approved.".format

    # Somebody who approves nobody, next to home
    page.goto(FEDIS + "/home")
    expect(page.locator("#list article").first).to_be_visible()
    page.evaluate("location.assign('/@sam')")
    at(page, "/@sam", "@sam", "sam")
    expect(detail).to_contain_text("Follows you.")
    inspect(page)
    press(detail, "Follow")
    told(followed)
    expect(detail).to_contain_text("You follow each other.")
    expect(detail.get_by_role("button", name="Unfollow")).to_be_focused()
    assert follow("alex", "sam") == "t"
    here = page.locator(f"#list [data-id='{news}']")
    press(page.locator("#list"), "Show 1 new post")
    expect(here).to_be_visible()
    press(detail, "Unfollow")
    told(unfollowed)
    expect(here).to_have_count(0)
    assert follow("alex", "sam") == ""

    # An undo also brings the alerts back.
    undo(followed)
    choose(detail.locator("header").first, "Alert me about new posts")
    told("You get an alert when @sam posts.")
    expect(detail).to_contain_text("You get an alert about each new post.")
    alerted = f"""SELECT notify FROM fedis.local_follows
        WHERE follower={ids["alex"]} AND followed={ids["sam"]}"""
    assert world.sql(alerted) == "t"
    press(detail, "Unfollow")
    told(unfollowed)
    expect(detail).not_to_contain_text("You get an alert")
    undo(followed)
    assert world.sql(alerted) == "t"
    undo(unfollowed)
    assert follow("alex", "sam") == ""

    # Too often. Nothing changes and the page says when to go on.
    world.sql("UPDATE fedis.abuse_counts SET hits=1000000")
    press(detail, "Follow")
    expect(notice_of(page)).to_have_text(
        re.compile(r"^That was a lot in one minute\. Try again in \d+ (sec|min)")
    )
    expect(detail.get_by_role("button", name="Follow", exact=True)).to_be_focused()
    expect(detail).to_contain_text("Follows you.")
    world.sql("DELETE FROM fedis.abuse_counts")

    # The menu of a post, and an answer that got lost
    visit(f"/@sam/{news}", "Conversation")
    post = it.row(page, news)

    def lose(route):
        route.fetch()
        route.abort()

    page.route("**/follow", lose)
    choose(post, "Follow @sam")
    told(followed)
    page.unroute_all()
    choose(post, "Unfollow @sam")
    told(unfollowed)
    page.route("**/follow", lambda route: route.abort())
    choose(post, "Follow @sam")
    told("Fedis isn't answering.")
    page.unroute_all()
    assert follow("alex", "sam") == ""

    # Sam approves each follower from now on.
    world.sql("UPDATE fedis.accounts SET locked=true WHERE username='sam'")
    visit("/@sam", "@sam", "sam")
    press(detail, "Ask to follow")
    told(asked("sam"))
    expect(detail).to_contain_text("You asked to follow. There is no answer yet.")
    assert follow("alex", "sam") == "f"
    press(detail, "Withdraw request")
    told("Request to @sam withdrawn.")
    assert follow("alex", "sam") == ""
    undo(asked("sam"))
    assert follow("alex", "sam") == "f"

    # Sam answers from the list, too late, and then from the profile.
    asks = "Wants to follow you."
    visit("/follow_requests", "Follow requests", tab=reader)
    alex = person("alex", reader)
    expect(alex).to_contain_text(asks)
    inspect(reader)
    press(alex, "Reject")
    told("Request rejected. @alex can ask again.", reader)
    expect(alex).not_to_contain_text(asks)
    expect(alex.get_by_role("button", name="Approve")).to_have_count(0)
    page.reload()
    press(detail, "Ask to follow")
    told(asked("sam"))
    reader.reload()
    expect(alex).to_contain_text(asks)
    # Sam's page could learn of it by itself. Hold that back until the answer.
    late = []
    reader.route("**/relationships?*", late.append)
    press(detail, "Withdraw request")
    told("Request to @sam withdrawn.")
    known = len(late)
    press(alex, "Approve")
    # Requests only arrive here while the page is asked for something.
    admin.wait_for(lambda: reader.evaluate("0") == 0 and len(late) > known)
    for route in late:
        route.continue_()
    reader.unroute_all()
    told("This request from @alex is no longer open.", reader)
    expect(alex).not_to_contain_text(asks)
    assert follow("alex", "sam") == ""
    press(detail, "Ask to follow")
    told(asked("sam"))
    visit("/@alex", "@alex", "alex", tab=reader)
    theirs = reader.locator("#detail")
    expect(theirs).to_contain_text(asks)
    press(theirs, "Approve")
    told("@alex follows you now and can read your posts to followers.", reader)
    expect(theirs).to_contain_text("You follow each other.")
    assert follow("alex", "sam") == "t"
    page.reload()
    expect(detail).to_contain_text("You follow each other.")
    # Nobody but Sam could undo this, so the page asks first.
    press(detail, "Unfollow")
    agree(detail, "Unfollow @sam?", "To follow again you have to ask @sam.")
    told(unfollowed)
    expect(page.get_by_role("button", name="Undo")).to_have_count(0)
    assert follow("alex", "sam") == ""

    # Carol's server answers after a while, or refuses.
    pair = f"follower={ids['alex']} AND followed={ids['carol']}"
    world.sql(f"DELETE FROM fedis.local_follows WHERE {pair}")
    visit("/@carol@peer.test", "@carol@peer.test", "Carol")
    press(detail, "Follow")
    told(asked("carol@peer.test"))
    expect(detail).to_contain_text("You asked to follow.")
    accept = f"UPDATE fedis.local_follows SET active=true WHERE {pair}"
    world.sql(accept)
    expect(detail).to_contain_text("You follow this person.", timeout=15_000)
    press(detail, "Unfollow")
    told("You no longer follow @carol@peer.test. Their posts leave Home.")
    assert follow("alex", "carol") == ""
    undo(asked("carol@peer.test"))
    assert follow("alex", "carol") == "f"
    world.sql(f"DELETE FROM fedis.local_follows WHERE {pair}")
    expect(detail.get_by_role("button", name="Follow", exact=True)).to_be_visible(
        timeout=15_000
    )

    # She asks as well, and Alex reads all lists.
    world.sql(f"""UPDATE fedis.accounts SET locked=true WHERE username='alex';
        INSERT INTO fedis.local_follow_versions
            VALUES ({ids["carol"]},{ids["alex"]},1);
        INSERT INTO fedis.incoming_activities(uri,fingerprint)
            VALUES ('https://peer.test/follows/1','x');
        INSERT INTO fedis.incoming_follows(uri,follower,followed,generation)
            VALUES ('https://peer.test/follows/1',{ids["carol"]},{ids["alex"]},1);
        INSERT INTO fedis.local_follows(follower,followed,active)
            VALUES ({ids["carol"]},{ids["alex"]},false)""")
    page.goto(FEDIS + "/home")
    press(page.get_by_role("navigation"), "@alex")
    page.get_by_role("link", name="Followers and more").press("Enter")
    at(page, "/@alex/followers", "Followers")
    lists = main.get_by_role("navigation", name="Lists of people")
    expect(person("sam")).to_contain_text("Follows you.")
    expect(person("carol")).to_have_count(0)
    lists.get_by_role("link", name="Requests").press("Enter")
    at(page, "/follow_requests", "Follow requests")
    press(person("carol"), "Approve")
    told("@carol@peer.test follows you now and can read your posts to followers.")
    lists.get_by_role("link", name="Followers").press("Enter")
    at(page, "/@alex/followers", "Followers")
    expect(page.locator("#list h2")).to_have_text(
        [re.compile("@carol@peer.test"), re.compile("@sam")]
    )
    inspect(page)
    choose(person("carol"), "Remove follower @carol@peer.test")
    agree(person("carol"), "Remove follower @carol@peer.test?", "You can't undo this.")
    told("@carol@peer.test no longer follows you.")
    expect(page.get_by_role("button", name="Undo")).to_have_count(0)
    assert follow("carol", "alex") == ""
    # She stays on the list until the page is left. Sam opens beside it.
    expect(person("carol")).to_be_visible()
    person("sam").get_by_role("link").press("Enter")
    at(page, "/@sam", "@sam", "sam")
    expect(person("sam")).to_be_visible()
    visit("/@alex", "@alex", "alex")
    detail.get_by_role("link", name="1 follower").press("Enter")
    at(page, "/@alex/followers", "Followers")
    expect(page.locator("#list [data-id]")).to_have_count(1)
    lists.get_by_role("link", name="Following").press("Enter")
    at(page, "/@alex/following", "Following")
    expect(main).to_contain_text("@alex doesn't follow anybody yet.")
    visit("/@sam/followers", "Followers")
    expect(main).to_contain_text("Only people who act for @sam see this.")

    # An editor of the team may read, but not change whom it follows.
    it.act_for("team")
    denied = "Your role on @team doesn't allow this. Ask an owner."
    visit("/@sam", "@sam", "sam")
    button = detail.get_by_role("button", name="Ask to follow")
    expect(button).to_have_attribute("aria-disabled", "true")
    button.press("Enter")
    told(denied)
    choose(detail.locator("header").first, "Block @sam")
    told(denied)
    expect(page.get_by_role("dialog")).to_have_count(0)
    assert follow("team", "sam") == ""
    for path, title in (
        ("/blocks", "Blocked people"),
        ("/@team/followers", "Followers"),
    ):
        visit(path, title)
        expect(main).to_contain_text(denied)


def part_ways(world, browser):
    """Mute and block Sam while several pages show what he has written."""
    it = begin_with_people(world, browser)
    page, main, detail, sam = it.page, it.main, it.detail, it.sam
    follow, person, told, undo = it.follow, it.person, it.told, it.undo
    ids, visit, agree, choose = it.ids, it.visit, it.agree, it.choose
    team = elsewhere(world, browser, "jo")[1]("team")
    both = f"({ids['alex']},{ids['sam']},true),({ids['alex']},{ids['team']},true)"
    world.sql(f"""INSERT INTO fedis.local_follows(follower,followed,active)
        VALUES {both}""")
    own = it.publish("Who has a ladder?")
    bread = it.publish("Fresh bread", sam, quote_approval_policy="public")
    reply = it.publish("I have one", sam, in_reply_to_id=own)
    named = it.publish("Thanks to @sam", team)
    world.sql("DELETE FROM fedis.abuse_counts")
    boost = team("POST", f"/statuses/{bread}/reblog")["id"]
    quote = it.publish("Smells good", team, quoted_status_id=bread)
    sam("POST", f"/statuses/{own}/favourite")

    def shows(tab, *numbers, pane="#list"):
        for number in (bread, reply, named, boost, quote):
            found = tab.locator(f"{pane} [data-id='{number}']")
            expect(found).to_have_count(1 if number in numbers else 0)

    def open_all(tab=page):
        """Home with a conversation next to it"""
        world.sql("DELETE FROM fedis.abuse_counts")
        tab.goto(FEDIS + "/home")
        expect(tab.locator(f"#list [data-id='{own}']")).to_be_visible()
        tab.evaluate("path => location.assign(path)", f"/@alex/{own}")
        at(tab, f"/@alex/{own}", "Conversation")
        expect(tab.locator(f"#detail [data-id='{own}']")).to_be_visible()

    # Sam's boosted post stands in home once, as the boost or as the post.
    open_all()
    everything = [
        number
        for number in (bread, reply, named, boost, quote)
        if page.locator(f"#list [data-id='{number}']").count()
    ]
    assert {named, quote} < set(everything) and {bread, boost} & set(everything)
    shows(page, reply, pane="#detail")
    folded = page.locator(f"#list [data-id='{quote}'] .quote")
    expect(folded).to_contain_text("Fresh bread")

    # A mute says what it does and leaves the follow alone.
    choose(it.row(detail, reply), "Mute @sam")
    dialog = page.get_by_role("dialog", name="Mute @sam?")
    expect(dialog).to_contain_text("Follows stay as they are")
    dialog.get_by_label("Duration").select_option(label="1 hour")
    press(dialog, "Mute")
    expect(notice_of(page)).to_have_text(re.compile(r"^@sam is muted until \w+ \d"))
    shows(page, quote)
    shows(page, pane="#detail")
    expect(folded).to_contain_text("You muted @sam, who wrote this.")
    expect(folded).not_to_contain_text("Fresh bread")
    press(folded, "Show post")
    expect(folded).to_contain_text("Fresh bread")
    assert follow("alex", "sam") == "t"
    undo("@sam is no longer muted.")
    shows(page, *everything)
    shows(page, reply, pane="#detail")

    # An undo of the undo keeps the end and lets alerts through as before.
    ends = f"""SELECT round(extract(epoch FROM expires_at)/10),hide_alerts
        FROM fedis.mutes WHERE muter={ids["alex"]}"""
    it.alex(
        "POST",
        f"/accounts/{ids['sam']}/mute",
        {"duration": 86400, "notifications": False},
    )
    before = world.sql(ends)
    visit("/mutes", "Muted people")
    expect(person("sam")).to_contain_text("You muted this person until ")
    inspect(page)
    press(person("sam"), "Unmute")
    told("@sam is no longer muted.")
    expect(person("sam").get_by_role("button", name="Unmute")).to_have_count(0)
    assert world.sql(ends) == ""
    undo(re.compile("^@sam is muted until "))
    after = world.sql(ends)
    assert after.split("|")[1] == before.split("|")[1] == "f", "alerts are hidden"
    assert abs(int(after.split("|")[0]) - int(before.split("|")[0])) <= 1
    press(person("sam"), "Unmute")
    told("@sam is no longer muted.")

    # Three pages in two tabs. The block hides Sam before Fedis has answered.
    inbox = page.context.new_page()
    inbox.goto(FEDIS + "/notifications")
    liked = inbox.locator("#list h2").filter(has_text="liked your post")
    expect(liked).to_have_count(1)
    open_all()
    held = []
    page.route("**/block", held.append)
    choose(it.row(detail, reply), "Block @sam")
    agree(
        it.row(detail, reply),
        "Block @sam?",
        "Follows end in both directions and don't return if you unblock @sam later.",
    )
    shows(page, named, quote)
    shows(page, pane="#detail")
    expect(folded).not_to_contain_text("Fresh bread")
    expect(it.row(detail, own)).to_be_focused()
    expect(liked).to_have_count(1)
    # Without an answer everything is as before.
    admin.wait_for(lambda: held)
    held.pop().abort()
    told("Fedis isn't answering.")
    shows(page, *everything)
    shows(page, reply, pane="#detail")
    page.unroute_all()
    choose(it.row(detail, reply), "Block @sam")
    agree(it.row(detail, reply), "Block @sam?")
    blocked = "@sam is blocked. Undo ends the block, but follows don't return."
    unblocked = "@sam is no longer blocked. Earlier follows don't return."
    told(blocked)
    # Home also leaves out what names a blocked person.
    shows(page, quote)
    shows(page, pane="#detail")
    expect(liked).to_have_count(0)
    assert follow("alex", "sam") == follow("sam", "alex") == ""
    undo(unblocked)
    # Without the follow the boost by the team is all that is left of the post.
    shows(page, named, quote, boost)
    shows(page, reply, pane="#detail")
    # The like is back as well. If it is the latest entry, it waits like a new one.
    waiting = inbox.get_by_role("button", name="Show 1 new entry")
    expect(liked.or_(waiting)).to_have_count(1)
    if waiting.count():
        waiting.click()
    expect(liked).to_have_count(1)
    assert follow("alex", "sam") == follow("sam", "alex") == ""
    inbox.close()

    # The profile says who has blocked whom, as long as the page knows.
    visit("/@sam", "@sam", "sam")
    expect(detail.locator("article").first).to_be_visible()
    choose(detail.locator("header").first, "Block @sam")
    agree(detail, "Block @sam?")
    told(blocked)
    expect(detail).to_contain_text("You blocked this person.")
    expect(detail).to_contain_text("You see no posts of people you blocked.")
    expect(detail.get_by_role("article")).to_have_count(0)
    inspect(page)
    press(detail, "Unblock")
    told(unblocked)
    expect(detail.get_by_role("button", name="Follow", exact=True)).to_be_focused()
    expect(detail.locator("article").first).to_be_visible()
    undo(blocked)
    # Afterwards it looks like any missing profile, but it leads to the list.
    nobody(page, "sam")
    main.get_by_role("link", name="People you blocked").press("Enter")
    at(page, "/blocks", "Blocked people")
    expect(person("sam")).to_contain_text("You blocked this person.")
    inspect(page)
    press(person("sam"), "Unblock")
    told(unblocked)
    expect(person("sam").get_by_role("button", name="Follow")).to_be_visible()
    undo(blocked)

    # Both have blocked each other. Alex can only take back the own block.
    world.sql(f"INSERT INTO fedis.local_blocks VALUES ({ids['sam']},{ids['alex']})")
    press(person("sam"), "Unblock")
    told(unblocked)
    expect(person("sam").get_by_role("button", name="More")).to_be_visible()
    expect(person("sam").get_by_role("button", name="Follow")).to_have_count(0)
    nobody(page, "sam")

    # Sam blocks while Alex is looking at him.
    world.sql("DELETE FROM fedis.local_blocks")
    visit("/@sam", "@sam", "sam")
    expect(detail.locator("article").first).to_be_visible()
    world.sql(f"INSERT INTO fedis.local_blocks VALUES ({ids['sam']},{ids['alex']})")
    press(detail, "Follow")
    told("This profile is gone or not visible to you.")
    expect(detail.get_by_role("article")).to_have_count(0)
    assert follow("alex", "sam") == ""

    # In German on a phone, by touch as by keyboard
    world.sql("DELETE FROM fedis.local_blocks")
    page.set_viewport_size({"width": 320, "height": 640})
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.goto(FEDIS + "/@sam")
    choose_german = detail.locator("header").first
    press(choose_german, "Mehr")
    press(choose_german, "@sam blockieren")
    dialog = page.get_by_role("dialog", name="@sam blockieren?")
    expect(dialog).to_contain_text("Follows enden in beide Richtungen")
    press(dialog, "Blockieren")
    told(re.compile("^@sam ist blockiert"))
    page.goto(FEDIS + "/blocks")
    at(page, "/blocks", "Blockierte Personen")
    expect(person("sam")).to_contain_text("Du hast diese Person blockiert.")
    inspect(page)


PROFILE = "/settings/profile"
EDITOR = "Profile and new posts"
UPDATE = "**/api/v1/accounts/update_credentials"


def report(world, browser):
    """Report posts and people here and on another server. Compare each request
    with the page and look at what the reported person learns."""
    it = begin_with_people(world, browser)
    page, detail, ids, sam = it.page, it.detail, it.ids, it.sam
    visit, told, publish = it.visit, it.told, it.publish
    title, sent = "Report @sam", "The moderators of this server have your report."
    world.sql(f"""INSERT INTO fedis.local_follows(follower,followed,active)
        VALUES ({ids["alex"]},{ids["sam"]},true)""")
    dialog = page.get_by_role("dialog")
    alert, status = dialog.get_by_role("alert"), dialog.get_by_role("status")
    bodies = []

    def note(request):
        if request.url.endswith("/api/v1/reports"):
            bodies.append(request.post_data_json)

    page.on("request", note)

    def ask(place, name=title):
        it.choose(place, name)
        expect(page.get_by_role("dialog", name=name)).to_be_visible()

    def say(text):
        dialog.get_by_label("Comment").fill(text)

    def pick(name):
        dialog.get_by_role("radio", name=name).press("Space")

    def send(**expected):
        """The request says what the page has shown and the database agrees."""
        world.sql("DELETE FROM fedis.abuse_counts")
        press(dialog, "Send report")
        received = dialog.get_by_text(sent)
        expect(received).to_be_focused()
        expect(page.get_by_role("dialog", name="Report sent")).to_be_visible()
        body = bodies.pop()
        plain = {"account_id": ids["sam"], "comment": "", "forward": False}
        plain |= {"rule_ids": [], "status_ids": []} | expected
        assert body == plain, f"{body} is not {plain}"
        kept = world.sql("""SELECT jsonb_build_object('account_id',target::text,
                'comment',comment,'category',category,'rule_ids',
                (SELECT coalesce(jsonb_agg(r->>'id'),'[]') FROM jsonb_array_elements(rules) r),
                'status_ids',(SELECT coalesce(jsonb_agg(post_id::text ORDER BY post_id),'[]')
                    FROM fedis.report_posts WHERE report_id=id AND selected))
            FROM fedis.reports ORDER BY id DESC LIMIT 1""")
        wanted = {k: v for k, v in plain.items() if k != "forward"}
        wanted["status_ids"] = sorted(plain["status_ids"], key=int)
        assert json.loads(kept) == wanted, kept
        assert not bodies, "nothing is sent twice"
        return received

    # A server without rules. Nothing is chosen, so nothing leaves.
    before = [one["id"] for one in sam("GET", "/notifications")]
    visit("/@sam", "@sam", "sam")
    header = detail.locator("header").first
    ask(header)
    expect(dialog).to_contain_text("Nobody tells @sam.")
    expect(dialog.get_by_role("radio")).to_have_count(3)
    expect(dialog.get_by_label("Also send it")).to_have_count(0)
    press(dialog, "Send report")
    expect(alert).to_have_text("Choose what is wrong.")
    expect(dialog.get_by_role("radio").first).to_be_focused()
    pick("It is spam")
    expect(alert).to_have_count(0)
    send(category="spam")
    press(dialog, "Done")
    expect(dialog).to_have_count(0)
    expect(header.get_by_role("button", name="More")).to_be_focused()

    # A form that is closed too early still tells how it went.
    waiting = []
    page.route("**/api/v1/reports", waiting.append)
    ask(header)
    pick("Something else")
    press(dialog, "Send report")
    admin.wait_for(lambda: page.evaluate("0") == 0 and waiting)
    expect(dialog.get_by_role("radio").first).not_to_be_focused()
    page.keyboard.press("Escape")
    expect(dialog).to_have_count(0)
    waiting.pop().continue_()
    told(sent)
    page.unroute_all()
    bodies.clear()

    # A post to followers against a rule. The words survive a closed dialog.
    world.sql("""INSERT INTO fedis.report_rules(description)
        VALUES ('Be kind'),('No advertising')""")
    _kind, quiet = world.sql(
        "SELECT string_agg(id::text,' ' ORDER BY id) FROM fedis.report_rules"
    ).split()
    secret = publish("Buy my secret bread", sam, visibility="private")
    visit(f"/@sam/{secret}", "Conversation")
    row = it.row(page, secret)
    ask(row)
    chosen = dialog.get_by_role("checkbox", name="Buy my secret bread")
    expect(chosen).to_be_checked()
    expect(chosen).to_have_accessible_name(re.compile("Limited"))
    pick("It breaks a rule")
    press(dialog, "Send report")
    expect(alert).to_have_text("Choose at least one rule.")
    expect(dialog.get_by_label("Be kind")).to_be_focused()
    inspect(page)
    dialog.get_by_label("No advertising").press("Space")
    say("Every\nday")
    page.keyboard.press("Escape")
    expect(dialog).to_have_count(0)
    expect(row.get_by_role("button", name="More")).to_be_focused()
    ask(row)
    expect(dialog.get_by_label("Comment")).to_have_value("Every\nday")
    expect(dialog.get_by_label("No advertising")).to_be_checked()
    say("a" * 1001)
    expect(alert).to_have_text("This is too long by 1 character.")
    say("Every\nday")

    # An answer that gets lost, and too often. Everything stays where it was.
    def lose(route):
        route.fetch()
        route.abort()

    page.route("**/api/v1/reports", lose)
    press(dialog, "Send report")
    expect(alert).to_contain_text("the moderators can get it twice")
    page.unroute_all()
    world.sql("UPDATE fedis.abuse_counts SET hits=1000000")
    press(dialog, "Send report")
    expect(alert).to_have_text(
        re.compile(r"^That was a lot in one minute\. Try again in \d+ (sec|min)")
    )
    expect(dialog.get_by_role("button", name="Send report")).to_be_focused()
    bodies.clear()
    send(
        category="violation",
        rule_ids=[quiet],
        status_ids=[secret],
        comment="Every\nday",
    )

    # Less of this person, right from the end of the report
    inspect(page)
    press(dialog, "Mute @sam")
    question = page.get_by_role("dialog", name="Mute @sam?")
    press(question, "Mute")
    told("@sam is muted until you unmute them.")
    it.undo("@sam is no longer muted.")

    # Twenty posts. One is deleted in front of everybody and one unnoticed.
    numbers = [publish(f"Loaf {n}", sam) for n in range(1, 23)]
    visit("/@sam", "@sam", "sam")
    ask(header)
    pick("It breaks the law")
    press(dialog, "Choose posts by @sam")
    boxes = dialog.get_by_role("checkbox")
    expect(boxes).to_have_count(20)
    press(dialog, "Show older posts")
    first = dialog.get_by_role("checkbox", name=re.compile(r"Loaf 1$"))
    expect(first).to_be_visible()
    for n in range(1, 21):
        dialog.get_by_role("checkbox", name=re.compile(rf"Loaf {n}$")).check()
    expect(status).to_have_text("20 of 20 selected")
    spare = [
        dialog.get_by_role("checkbox", name=re.compile(rf"Loaf {n}$")) for n in (21, 22)
    ]
    expect(spare[0]).to_be_disabled()
    sam("DELETE", f"/statuses/{numbers[0]}")
    expect(first).to_have_count(0)
    lost = "A post you selected is gone or no longer visible to you."
    expect(status.first).to_contain_text(lost)
    expect(status.last).to_have_text("19 of 20 selected")
    spare[0].check()
    delete(world, numbers[1])
    press(dialog, "Send report")
    expect(alert).to_have_text("Nothing was sent. Check the report and send it again.")
    assert bodies.pop()["status_ids"], "Fedis has refused the first attempt"
    expect(status.first).to_contain_text("2 posts you selected are gone")
    expect(status.last).to_have_text("19 of 20 selected")
    spare[1].check()
    send(category="legal", status_ids=numbers[:1:-1])
    press(dialog, "Done")

    # The report outlives the post that led to it. So does the focus.
    fleeting = publish("Gone in a minute", sam)
    page.goto(FEDIS + "/home")
    row = it.row(page, fleeting)
    ask(row)
    say("It said that bread is bad")
    sam("DELETE", f"/statuses/{fleeting}")
    expect(row).to_have_count(0)
    expect(status).to_contain_text(lost)
    pick("Something else")
    send(category="other", comment="It said that bread is bad")
    press(dialog, "Done")
    expect(dialog).to_have_count(0)
    admin.wait_for(lambda: page.evaluate("document.activeElement !== document.body"))

    # Whoever loses access while writing sends nothing from that post.
    visit(f"/@sam/{secret}", "Conversation")
    ask(it.row(page, secret))
    pick("Something else")
    world.sql(f"DELETE FROM fedis.local_follows WHERE follower={ids['alex']}")
    world.sql(f"DELETE FROM fedis.post_recipients WHERE post_id={secret}")
    press(dialog, "Send report")
    expect(status).to_contain_text(lost)
    assert bodies.pop()["status_ids"] == [secret]
    page.keyboard.press("Escape")

    # Somebody on another server. Only an own choice tells that server.
    away = "carol@peer.test"
    visit(f"/@{away}", f"@{away}", "Carol")
    header = detail.locator("header").first
    flags = """SELECT count(*),count(grant_id),count(digest) FROM fedis.report_flags"""
    remote = {"account_id": ids["carol"], "category": "other"}
    for forward in (False, True):
        ask(header, f"Report @{away}")
        there = dialog.get_by_label("Also send it to peer.test")
        expect(there).not_to_be_checked()
        expect(dialog).to_contain_text("Both can still show who sent the report.")
        pick("Something else")
        if forward:
            there.press("Space")
            inspect(page)
        received = send(**remote, forward=forward)
        way = "It is on its way to peer.test as well."
        if not forward:
            expect(received).not_to_contain_text("peer.test")
            press(dialog, "Done")
            assert world.sql(flags) == "0|0|0"
    expect(received).to_contain_text(way)
    assert world.sql(flags) == "1|1|0"
    press(dialog, f"Block @{away}")
    it.agree(page, f"Block @{away}?", "Follows end in both directions")
    told(f"@{away} is blocked. Undo ends the block, but follows don't return.")
    assert (
        world.sql("""SELECT count(*) FROM fedis.report_flags f
            CROSS JOIN LATERAL fedis.flag_routes(f.report_id,f.digest,f.grant_id)""")
        == "1"
    ), "a block does not withdraw the report"
    # Nobody can report through a block, so nobody is offered it.
    header.get_by_role("button", name="More").press("Enter")
    expect(header.get_by_role("button", name="Unmute")).to_have_count(0)
    expect(header.get_by_role("button", name=f"Report @{away}")).to_have_count(0)

    # A member who loses the permission while writing, and one without it
    refused = "Your role on @alex doesn't allow this. Ask an owner."
    visit("/@sam", "@sam", "sam")
    header = detail.locator("header").first
    ask(header)
    pick("Something else")
    say("Still here")
    world.sql(f"""INSERT INTO fedis.membership_permissions
        SELECT id,'submit_reports',false FROM fedis.account_memberships
        WHERE account_id={ids["alex"]}""")
    press(dialog, "Send report")
    expect(alert).to_be_visible()
    if "didn't go through" in alert.inner_text():
        # The bearer has ended with the permission. The next one knows more.
        press(dialog, "Send report")
    expect(alert).to_have_text(refused)
    expect(dialog.get_by_label("Comment")).to_have_value("Still here")
    page.keyboard.press("Escape")
    page.reload()
    header.get_by_role("button", name="More").press("Enter")
    entry = header.get_by_role("button", name=title)
    expect(entry).to_have_attribute("aria-disabled", "true")
    expect(entry).to_have_attribute("title", refused)
    entry.press("Enter")
    told(refused)

    # The reported person has learned nothing.
    assert [one["id"] for one in sam("GET", "/notifications")] == before
    it.reader.goto(FEDIS + "/home")
    expect(it.reader.get_by_role("link", name="Inbox", exact=True)).to_be_visible()


def begin_with_profile(world, browser):
    """Open the profile of the team as Jo, an owner. Return the steps of both parts."""
    # Jo asks for bearers on another computer, so the page keeps its own.
    jo = elsewhere(world, browser, "jo")[1]
    page = elsewhere(world, browser, "jo")[0]
    visitor = new_context(world, browser).new_page()
    main = page.get_by_role("main")

    def verify(who=jo, profile="team"):
        return who(profile)("GET", "/accounts/verify_credentials")

    def form(name, tab=page):
        return tab.get_by_role("form", name=name, exact=True)

    def visit(tab=page, profile=None):
        world.sql("DELETE FROM fedis.abuse_counts")
        tab.goto(FEDIS + PROFILE)
        if profile:
            at(tab, PROFILE, "Choose a profile")
            tab.get_by_role("main").get_by_role("button", name=profile).press("Enter")
        at(tab, PROFILE, EDITOR)
        expect(form("Home", tab)).to_be_visible()

    def save(section, label, said, tab=page):
        button = form(section, tab).get_by_role("button", name=label, exact=True)
        expect(button).to_have_attribute("aria-disabled", "false")
        with tab.expect_response(lambda one: one.request.method in ("PATCH", "DELETE")):
            button.press("Enter")
        expect(notice_of(tab)).to_have_text(said)
        button = form(section, tab).locator("[type=submit]")
        expect(button).to_have_attribute("aria-disabled", "true")
        expect(button).to_be_focused()

    def save_profile(tab=page):
        save("Profile", "Save profile", "Profile saved.", tab)

    def public():
        visitor.goto(FEDIS + "/@team")
        expect(visitor.locator("#detail .handle").first).to_have_text("@team")
        return visitor.locator("#detail header").first

    return SimpleNamespace(
        jo=jo,
        page=page,
        visitor=visitor,
        main=main,
        name=main.get_by_label("Name", exact=True),
        note=main.get_by_label("Bio", exact=True),
        verify=verify,
        form=form,
        visit=visit,
        save=save,
        save_profile=save_profile,
        public=public,
    )


def introduce(world, browser):
    """Say who the team is, in words and images, and keep both after a failure."""
    it = begin_with_profile(world, browser)
    page, visitor, main, form = it.page, it.visitor, it.main, it.form
    verify, visit, public, save_profile = (
        it.verify,
        it.visit,
        it.public,
        it.save_profile,
    )
    sheet = main.locator(".sheet")

    def fails(words):
        press(form("Profile"), "Save profile")
        expect(form("Profile").get_by_role("alert")).to_have_text(words)

    def choose(label, data, kind="image/jpeg"):
        with page.expect_file_chooser() as chooser:
            press(main, label)
        chooser.value.set_files([{"name": "IMG", "mimeType": kind, "buffer": data}])

    # Texts. The preview and the public profile show the same.
    page.goto(FEDIS + "/settings")
    main.get_by_role("link", name=EDITOR).click()
    at(page, PROFILE, EDITOR)
    expect(form("Profile")).to_contain_text("For everybody who acts for @team.")
    expect(form("New posts")).to_contain_text("Only for you, also in other apps.")
    note = "Bread & <b>butter</b>\nEvery day"
    it.name.fill("Baking team")
    it.note.fill(note)
    main.get_by_label("Field 1").fill("Site")
    main.get_by_label("Content 1").fill("https://bread.test/")
    main.get_by_label("Field 2").fill("Pronouns")
    expect(main.get_by_label("Field 3")).to_be_visible()
    for text in ("Baking team", "<b>butter</b>\nEvery day", "bread.test"):
        expect(sheet).to_contain_text(text, use_inner_text=True)
    inspect(page)
    # Enter in a field saves as well.
    with page.expect_response(UPDATE):
        it.name.press("Enter")
    expect(notice_of(page)).to_have_text("Profile saved.")
    profile = public()
    for text in ("Baking team", "<b>butter</b>\nEvery day", "bread.test"):
        expect(profile).to_contain_text(text, use_inner_text=True)
    assert verify()["source"]["note"] == note, "a line break has changed"
    visit()
    expect(it.note).to_have_value(note)
    expect(main.get_by_label("Content 1")).to_have_value("https://bread.test/")
    expect(main.get_by_label("Field 2")).to_have_value("Pronouns")
    expect(main.get_by_label("Content 2")).to_have_value("")

    # Page and server count alike, up to the last character.
    limits = call(page, "GET", "/api/v2/instance")["configuration"]["accounts"]
    longest = {
        "Name": "\U0001f98a" * limits["max_display_name_length"],
        # Browsers take seconds to insert thousands of lines anywhere.
        "Bio": ("\U0001f98a" * 511 + "\n") * (limits["max_note_length"] // 512),
    }
    count = limits["max_profile_fields"]
    for at_ in range(1, count + 1):
        longest[f"Field {at_}"] = "\u732b" * limits["profile_field_name_limit"]
        longest[f"Content {at_}"] = "\u732b" * limits["profile_field_value_limit"]
    for label, text in longest.items():
        field = main.get_by_label(label, exact=True)
        field.fill(text + "x")
        press(form("Profile"), "Save profile")
        expect(form("Profile").get_by_role("alert")).to_have_text(
            "This is too long by 1 character."
        )
        expect(field).to_be_focused()
        field.fill(text)
    expect(main.get_by_label(f"Field {count + 1}")).to_have_count(0)
    save_profile()
    source = verify()["source"]
    assert source["note"] == longest["Bio"] and len(source["fields"]) == count
    main.get_by_label("Field 2").fill("")
    fails("Give this field a name.")
    expect(main.get_by_label("Field 2")).to_be_focused()

    # Whatever is empty disappears.
    for label in longest:
        main.get_by_label(label, exact=True).fill("")
    save_profile()
    expect(main.get_by_label("Field 2")).to_have_count(0)
    cleared = verify()
    assert cleared["display_name"] == cleared["note"] == "" and not cleared["fields"]
    expect(public().get_by_role("heading")).to_have_text("team")

    # A photo with 48 megapixels. A part of it is enough for a small picture.
    dialog = page.get_by_role("dialog")
    canvas = dialog.locator("canvas")
    color = """canvas => [...canvas.getContext("2d").getImageData(
        canvas.width / 2, canvas.height / 2, 1, 1).data]"""
    choose("Choose a profile picture", photo(page))
    expect(dialog).to_be_visible(timeout=30_000)
    dialog.get_by_label("Zoom").press("End")
    dialog.get_by_label("From top to bottom").press("Home")
    admin.wait_for(lambda: canvas.evaluate(color)[0] > 150)
    inspect(page)
    dialog.get_by_label("From left to right").press("End")
    box = canvas.bounding_box()
    middle = box["x"] + box["width"] / 2, box["y"] + box["height"] / 2
    for _ in range(6):
        page.mouse.move(*middle)
        page.mouse.down()
        page.mouse.move(middle[0], middle[1] - 60, steps=3)
        page.mouse.move(middle[0], middle[1] - 120)
        page.mouse.up()
    admin.wait_for(lambda: canvas.evaluate(color)[2] > 150)
    dialog.get_by_role("button", name="Use this part").press("Enter")
    expect(dialog).to_have_count(0)
    expect(main.get_by_role("button", name="Choose a profile picture")).to_be_focused()
    assert loaded(sheet.locator(".avatar img")).startswith("blob:")
    assert verify()["avatar"] == "", "an image left before somebody saved it"
    # Closing the dialog changes nothing, and neither does a file without an image.
    choose("Choose a header image", png(90, 40, (10, 200, 10)), "image/png")
    press(dialog, "Close")
    expect(sheet.locator(".banner")).to_have_count(0)
    choose("Choose a header image", b"no image", "image/png")
    expect(main.get_by_role("alert")).to_have_text(
        "This browser can't open it as an image."
    )
    choose("Choose a header image", transparent(), "image/png")
    press(dialog, "Use this part")
    expect(sheet.locator(".banner img")).to_be_visible()
    expect(main.get_by_role("alert")).to_have_count(0)
    save_profile()
    images = public().locator("img")
    kinds = []
    for image, size in ((images.nth(1), [400, 400]), (images.nth(0), [80, 27])):
        address = loaded(image)
        assert address.startswith(FEDIS + "/media/")
        found = image.evaluate("node => [node.naturalWidth, node.naturalHeight]")
        assert found == size, f"an image has {found} pixels"
        kind, private = visitor.evaluate(
            """async address => {
                const answer = await fetch(address);
                const text = new TextDecoder("latin1").decode(await answer.arrayBuffer());
                return [answer.headers.get("content-type"), text.includes("SecretCam")];
            }""",
            address,
        )
        assert not private, "an image tells about the camera"
        kinds.append(kind)
    assert kinds == ["image/jpeg", "image/png"], kinds

    # An image goes with the next save and can return until then.
    press(main, "Remove the profile picture")
    expect(sheet.locator(".avatar img")).to_have_count(0)
    expect(main.get_by_role("button", name="Choose a profile picture")).to_be_focused()
    expect(notice_of(page)).to_have_text("Removed as soon as you save the profile.")
    press(page.locator("main ~ div"), "Undo")
    expect(sheet.locator(".avatar img")).to_be_visible()
    press(main, "Remove the profile picture")
    save_profile()
    told = verify()
    assert told["avatar"] == "" and told["header"], "the wrong image is gone"
    visit()
    expect(sheet.locator(".avatar img")).to_have_count(0)
    expect(sheet.locator(".banner img")).to_be_visible()

    # A failure keeps the texts and the image, whatever the reason.
    it.name.fill("Kept")
    choose("Choose a profile picture", png(300, 200, (10, 10, 200)), "image/png")
    press(dialog, "Use this part")
    silence = "Fedis isn't answering. Your text is still here."
    for answer, words in (
        (lambda route: route.abort(), silence),
        (
            lambda route: route.fulfill(status=422, json={}),
            "Fedis didn't accept this. Check it and try again.",
        ),
        (
            lambda route: route.fulfill(status=507, json={}),
            "Fedis has no room left for this file.",
        ),
    ):
        page.route(UPDATE, answer)
        fails(words)
        expect(form("Profile").locator("[type=submit]")).to_be_focused()
        page.unroute(UPDATE)
        expect(it.name).to_have_value("Kept")
        assert loaded(sheet.locator(".avatar img")).startswith("blob:")
    inspect(page)
    assert verify()["display_name"] != "Kept"
    # Fedis has changed the profile, but nobody hears about it.
    page.evaluate(LOSE_IMAGE)
    fails(silence)
    assert verify()["display_name"] == "Kept"
    save_profile()
    expect(form("Profile").get_by_role("alert")).to_have_count(0)

    # A server without storage says so. Everything else still works.
    def bare(route):
        answer = route.fetch()
        body = answer.json()
        del body["configuration"]["media_attachments"]
        route.fulfill(response=answer, json=body)

    page.route("**/api/v2/instance", bare)
    visit()
    expect(form("Profile")).to_contain_text("This server doesn't store files.")
    expect(main.get_by_role("button", name=re.compile("^Choose"))).to_have_count(0)
    it.name.fill("Without images")
    save_profile()
    page.unroute("**/api/v2/instance")

    # The same page in German on a phone
    page.set_viewport_size({"width": 390, "height": 844})
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.reload()
    at(page, PROFILE, "Profil und neue Beiträge")
    expect(form("Finden und folgen")).to_be_visible()
    inspect(page)
    it.name.fill("Backstube")
    it.save("Profil", "Profil speichern", "Profil gespeichert.")
    for context in {one.context for one in (page, visitor)}:
        context.close()


def share_profile(world, browser):
    """Change the profile together with Sam and write for it as Alex, an editor."""
    world.sql("""INSERT INTO fedis.account_memberships(account_id,user_id,role)
        SELECT a.id,u.id,'manager' FROM fedis.accounts a, fedis.users u
        WHERE a.username='team' AND u.email='sam@one.test'""")
    it = begin_with_profile(world, browser)
    jo, page, main, form = it.jo, it.page, it.main, it.form
    verify, visit, public = it.verify, it.visit, it.public
    save, save_profile = it.save, it.save_profile
    alex, sam = (elsewhere(world, browser, name)[1] for name in ("alex", "sam"))
    other, writer = (elsewhere(world, browser, name)[0] for name in ("sam", "alex"))

    # Rules count for everybody who acts for the team.
    rules = ("Approve each new follower", "Find the profile by its bio")
    rules += ("Find public posts by their text",)
    kept = [verify(who, "team")["source"]["privacy"] for who in (alex, sam)]
    assert kept == ["public", "public"]
    for on in (True, False):
        visit()
        for rule in rules:
            main.get_by_label(rule).set_checked(on)
        save("Finding and following", "Save rules", "Rules saved.")
        told = verify(sam)
        found = [told["locked"], told["discoverable"], told["source"]["indexable"]]
        assert found == [on] * 3, found
        hint = public().get_by_text("Approves each new follower.")
        expect(hint).to_have_count(1 if on else 0)

    # A colleague changes the profile at the same time. What only one of them has
    # touched stays, and nobody replaces the rest unseen.
    visit()
    visit(other, "@team")
    their = other.get_by_role("main")
    their.get_by_label("Name", exact=True).fill("Sam's team")
    their.get_by_label("Bio", exact=True).fill("Sam wrote this.")
    save_profile(other)
    it.name.fill("Jo's team")
    press(form("Profile"), "Save profile")
    alert = form("Profile").get_by_role("alert")
    expect(alert).to_have_text(
        "Someone else has changed the name since you opened this page. "
        "If you save anyway, your version replaces theirs."
    )
    expect(it.note).to_have_value("Sam wrote this.")
    expect(it.name).to_have_value("Jo's team")
    assert verify()["display_name"] == "Sam's team"
    inspect(page)
    # The current profile opens beside, and the texts stay here.
    main.get_by_role("link", name="Show the current profile").click()
    at(page, "/@team", "@team", "Sam's team")
    page.go_back()
    at(page, PROFILE, EDITOR)
    expect(it.name).to_have_value("Jo's team")
    press(main, "Use their version")
    expect(it.name).to_have_value("Sam's team")
    expect(alert).to_have_count(0)
    expect(form("Profile").locator("[type=submit]")).to_be_focused()
    press(page.locator("main ~ div"), "Undo")
    expect(it.name).to_have_value("Jo's team")
    their.get_by_label("Name", exact=True).fill("Sam's own team")
    save_profile(other)
    # Another section brings the news along and must not hide it.
    main.get_by_label("Order").select_option("original")
    save("Home", "Save order", "Order saved.")
    expect(it.name).to_have_value("Jo's team")
    press(form("Profile"), "Save profile")
    expect(alert).to_contain_text("Someone else has changed the name")
    save("Profile", "Save anyway", "Profile saved.")
    told = verify()
    assert told["display_name"] == "Jo's team"
    assert told["source"]["note"] == "Sam wrote this."

    # Somebody loses the right to edit while writing.
    visit(other)
    world.sql("""INSERT INTO fedis.membership_permissions
        SELECT m.id,'edit_profile',false FROM fedis.account_memberships m
        JOIN fedis.users u ON u.id=m.user_id JOIN fedis.accounts a ON a.id=m.account_id
        WHERE u.email='sam@one.test' AND a.username='team'""")
    denied = "Your role on @team doesn't allow this. Ask an owner."
    their.get_by_label("Name", exact=True).fill("Too late")
    press(form("Profile", other), "Save profile")
    expect(form("Profile", other).get_by_role("alert")).to_have_text(denied)
    expect(their.get_by_label("Name", exact=True)).to_have_value("Too late")
    assert verify()["display_name"] == "Jo's team"

    # Alex sees the profile and decides only about own posts and the own home.
    others = [(jo, "team"), (sam, "team"), (alex, "alex")]
    before = [verify(*one)["source"] for one in others]
    visit(writer, "@team")
    mine = writer.get_by_role("main")
    for section in ("Profile", "Finding and following"):
        expect(form(section, writer)).to_contain_text(denied)
        expect(form(section, writer).get_by_role("button")).to_have_count(0)
    expect(mine.locator(".sheet")).to_contain_text("Jo's team")
    expect(mine.get_by_label("Name", exact=True)).to_have_count(0)
    for rule in rules:
        expect(mine.get_by_label(rule)).to_be_disabled()
    inspect(writer)
    audience = mine.get_by_label("Who can read this")
    expect(audience.locator("option")).to_have_text(["Public", "Quiet public"])
    audience.select_option("unlisted")
    mine.get_by_label("Language").select_option("de")
    mine.get_by_label("Who can quote this").select_option("nobody")
    saved = "Saved. Your new posts begin like this."
    save("New posts", "Save for new posts", saved, writer)
    mine.get_by_label("Order").select_option("original")
    save("Home", "Save order", "Order saved.", writer)
    assert [verify(*one)["source"] for one in others] == before, "a habit has spread"
    habits = verify(alex)["source"]
    assert [
        habits[key] for key in ("privacy", "language", "quote_policy", "home_order")
    ] == [*("unlisted", "de", "nobody", "original")]

    # New posts begin like that, also in a composer that was open before.
    def begins(audience, language, quotes):
        writer.get_by_role("link", name="Write", exact=True).click()
        at(writer, "/publish", "Write")
        expect(mine.get_by_role("button", name=audience, exact=True)).to_be_visible()
        expect(mine.get_by_label("Language")).to_have_value(language)
        expect(mine.get_by_label("Who can quote this")).to_have_value(quotes)

    begins("To everyone, quietly", "de", "nobody")
    visit(writer)
    for label, value in (
        ("Who can read this", "unlisted"),
        ("Language", "de"),
        ("Who can quote this", "nobody"),
        ("Order", "original"),
    ):
        expect(mine.get_by_label(label)).to_have_value(value)
    begins("To everyone, quietly", "de", "nobody")
    writer.go_back()
    at(writer, PROFILE, EDITOR)
    audience.select_option("public")
    mine.get_by_label("Language").select_option("")
    mine.get_by_label("Who can quote this").select_option("manual")
    save("New posts", "Save for new posts", saved, writer)
    begins("To everyone", "en", "manual")
    habits = verify(alex)["source"]
    assert habits["language"] is habits["quote_policy"] is None

    # A boost of an old post stands where the member wants it.
    number = world.posts["team", "public"]
    alex("alex")("POST", f"/statuses/{number}/reblog")
    visit(other)
    press(other.get_by_role("navigation"), "@team")
    other.get_by_role("group", name="Act for").get_by_text("@sam").click()
    expect(notice_of(other)).to_have_text("You now act for @sam.")
    other.get_by_role("link", name="Home", exact=True).click()
    at(other, "/home", "Home")
    top = other.locator("#list article").first
    expect(top).to_contain_text("team writes public")
    visit(other)
    their.get_by_label("Order").select_option("original")
    save("Home", "Save order", "Order saved.", other)
    other.get_by_role("link", name="Home", exact=True).click()
    at(other, "/home", "Home")
    expect(other.locator("#list article").first).to_be_visible()
    expect(top).not_to_contain_text("team writes public")
    for context in {one.context for one in (page, other, writer, it.visitor)}:
        context.close()


ACCESS = "/settings/access"
METHODS = "Sign-in and access"
# Whatever a browser keeps longer than a page
KEPT = """async () => JSON.stringify([
    {...localStorage}, {...sessionStorage}, document.cookie, location.href, history.state,
    window.navigation?.entries().map(entry => [entry.url, entry.getState()]),
    await indexedDB.databases(), await caches.keys(),
])"""


def begin_with_access(world, browser, name="sam"):
    """Open a browser for somebody. Return the steps of all parts."""
    person = world.people[name]
    page = new_context(world, browser).new_page()
    main = page.get_by_role("main")

    def dialog(name, tab=page):
        return tab.get_by_role("dialog", name=name, exact=True)

    def closed(left=0):
        """Chromium reports the end of a dialog one frame after it has gone."""
        expect(page.locator("dialog")).to_have_count(left)

    def said(text):
        expect(notice_of(page)).to_have_text(text)

    def answer(question, button, text):
        """Press the button of a question that names what is about to go."""
        window = page.get_by_role("dialog", name=question)
        press(window, button)
        said(text)

    def outdate():
        """Let the last login be older than five minutes."""
        world.sql("""UPDATE fedis.browser_sessions
            SET authenticated_at=authenticated_at-interval '5 minutes'
            WHERE user_id IS NOT NULL""")

    def confirm(person, inside=None):
        """Repeat the login with the password."""
        form = (inside or dialog("Confirm that it's you")).get_by_role(
            "form", name="Confirm that it's you"
        )
        instead = form.get_by_role("button", name="Use a password instead")
        expect(form.get_by_role("button").first).to_be_visible()
        if instead.is_visible():
            press(form, "Use a password instead")
        form.get_by_label("Email address").fill(person.email)
        form.get_by_label("Password").fill(person.password)
        form.get_by_label("Password").press("Enter")
        enter_code(form, one_time_code(person))

    def keep():
        """Every cookie that a login brings is a secret of its own."""
        hidden.update(cookie["value"] for cookie in page.context.cookies())
        kept = page.evaluate(KEPT)
        assert not any(secret in kept for secret in hidden), "a secret is kept"

    return SimpleNamespace(
        person=person,
        page=page,
        main=main,
        dialog=dialog,
        closed=closed,
        said=said,
        answer=answer,
        outdate=outdate,
        confirm=confirm,
        keep=keep,
    )


def oversee(world, browser):
    """See and end what has access, with a login that is older than its page."""
    it = begin_with_access(world, browser)
    page, main, sam = it.page, it.main, it.person
    world.sql("""INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,callbacks,scopes)
        SELECT 'client'||i,sha256(('secret'||i)::bytea),'App '||i,'{https://a.test/}',
            '{read:statuses,push}' FROM generate_series(1,3) i;
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,application_id,
            grant_generation,callback,scopes,used_at)
        SELECT sha256(('token'||a.id)::bytea),sha256(('used'||a.id)::bytea),m.id,a.id,0,
            'https://a.test/','{read:statuses,push}',now()-a.id*interval '1 day'
        FROM fedis.oauth_applications a, fedis.account_memberships m
        JOIN fedis.users u ON u.id=m.user_id
        WHERE a.name LIKE 'App %' AND u.email='sam@one.test'""")
    if browser.browser_type.name == "chromium":
        # Without a window nobody can answer whether a page may copy.
        page.context.grant_permissions(["clipboard-read", "clipboard-write"])
    page.goto(FEDIS + ACCESS)
    sign_in(page, sam)
    at(page, ACCESS, METHODS)
    expect(main).to_contain_text("This is about you and sam@one.test")
    inspect(page)

    # The seed has signed in as well. All others go, this one stays.
    press(main, "Sign out all others")
    it.answer("Sign out all other browsers?", "Sign out all others", "Signed out.")
    expect(main.get_by_role("button", name="Sign out all others")).to_have_count(0)

    # Another computer reads home. It loses access while nobody touches it.
    other = elsewhere(world, browser, "sam")[0]
    other.goto(FEDIS + "/home")
    at(other, "/home", "Home")
    page.reload()
    rows = main.get_by_role("listitem")
    here = rows.filter(has_text="This browser")
    expect(here).to_have_count(1)
    expect(here.get_by_role("button")).to_have_count(0)
    unknown = rows.filter(has_text="Used within the last hour")
    expect(unknown).to_have_count(1)
    press(unknown, re.compile("^Sign out"))
    window = page.get_by_role("dialog")
    press(window, "Cancel")
    expect(unknown.get_by_role("button")).to_be_focused()
    at(other, "/home", "Home")
    it.outdate()
    unknown.get_by_role("button").press("Enter")
    press(page.get_by_role("dialog"), "Sign out")
    # Nothing has happened before the login is repeated, or without it.
    window = it.dialog("Confirm that it's you")
    expect(window).to_be_visible()
    inspect(page)
    page.keyboard.press("Escape")
    it.closed()
    expect(unknown.get_by_role("button")).to_be_focused()
    at(other, "/home", "Home")
    unknown.get_by_role("button").press("Enter")
    press(page.get_by_role("dialog"), "Sign out")
    it.confirm(sam)
    it.said("Signed out.")
    expect(unknown).to_have_count(0)
    at(other, "/home", "Sign in")
    expect(other.get_by_role("main")).to_contain_text("You're signed out.")
    expect(main.get_by_role("heading", name="Where you're signed in")).to_be_focused()

    # Apps end one by one or all at once. Browsers stay out of it.
    app = rows.filter(has_text="App 2")
    expect(app).to_contain_text("Can read and receive alerts for @sam. Last used")
    press(app, "End access of App 2")
    it.answer("End access of App 2?", "End access", "Access ended.")
    expect(app).to_have_count(0)
    expect(rows.filter(has_text="App 1")).to_have_count(1)
    press(main, "End access of all apps")
    it.answer("End access of all apps?", "End access of all apps", "Access ended.")
    expect(main).to_contain_text("No app has access.")
    act(page)

    # The codes appear once, on the screen and on paper.
    expect(main).to_contain_text("You have no recovery codes.")
    # A second click while they are on their way would replace them again.
    sent = []
    page.on("request", lambda one: one.url == FEDIS + "/recovery" and sent.append(one))
    page.evaluate(LOSE.replace("/api/v1/statuses", "/recovery"))
    main.get_by_role("button", name="Create recovery codes").evaluate(
        "button => { button.click(); button.click(); }"
    )
    expect(notice_of(page)).to_contain_text("Fedis hasn't confirmed new codes.")
    assert len(sent) == 1, "two requests for codes at once"
    press(main, "Replace recovery codes")
    press(it.dialog("Replace your recovery codes?"), "Replace recovery codes")
    window = it.dialog("Your recovery codes")
    expect(window.locator("code")).to_have_count(10)
    codes = [hide(code) for code in window.locator("code").all_text_contents()]
    assert len(set(codes)) == 10
    inspect(page)
    press(window, "Copy")
    expect(window.get_by_role("status")).to_have_text(
        "Copied. Clear the clipboard afterwards."
    )
    page.emulate_media(media="print")
    expect(window.locator("li").last).to_be_visible()
    for name in ("Copy", "Print", "Close"):
        expect(page.get_by_role("button", name=name)).to_have_count(0)
    expect(page.get_by_role("navigation")).to_have_count(0)
    expect(page.get_by_role("heading")).to_have_count(0)
    page.emulate_media(media="null")
    it.keep()
    press(window, "I have saved them")
    it.closed()
    expect(main).to_contain_text("10 codes are left.")
    assert not any(code in page.content() for code in codes)
    press(main, "Replace recovery codes")
    press(it.dialog("Replace your recovery codes?"), "Cancel")
    expect(it.dialog("Your recovery codes")).to_have_count(0)
    assert (
        world.sql("SELECT count(*) FROM fedis.users WHERE recovery_codes<>'{}'") == "1"
    )

    # The login of somebody else beside the page changes nothing for either.
    world.sql("DELETE FROM fedis.browser_sessions")
    page.reload()
    at(page, ACCESS, METHODS)
    expect(main).to_contain_text("Your last sign-in was a while ago.")
    expect(main).not_to_contain_text("sam@one.test")
    inspect(page)
    jo = world.people["jo"]
    it.confirm(jo, main)
    alert = main.get_by_role("alert")
    expect(alert).to_contain_text("This login belongs to somebody else.")
    expect(main).not_to_contain_text("@one.test")
    # The answer to the last step got lost, but the login counts.
    sessions = "SELECT count(*) FROM fedis.browser_sessions WHERE user_id IS NOT NULL"
    assert world.sql(sessions) == "0"
    page.evaluate(LOSE.replace("/api/v1/statuses", "/totp"))
    it.confirm(sam, main)
    expect(alert).to_have_text("Fedis isn't answering.")
    press(main, "Confirm")
    expect(main).to_contain_text("This is about you and sam@one.test")
    expect(here).to_have_count(1)
    expect(rows.filter(has_text="Used within the last hour")).to_have_count(0)
    it.keep()

    # Without a passkey at hand there is no new password.
    if browser.browser_type.name != "chromium":
        world.sql("DELETE FROM fedis.passkeys WHERE NOT second_factor")
        page.reload()
        button = main.get_by_role("button", name=re.compile("^Change password"))
        expect(button).to_have_attribute("aria-disabled", "true")
        expect(main).to_contain_text(re.compile("Add a passkey first|Use a newer one"))
        press(main, "Remove password")
        press(it.dialog("Remove your password?"), "Remove")
        it.said("This is your last way to sign in. Add another one first.")
        expect(main).to_contain_text("You have only one way to sign in.")


WORKSPACE = "/admin/instance"
CASES = "/admin/reports"
AUDIT = "/admin/action_logs"
ADMIN = "/api/v1/admin"
DOCUMENTS = {
    "one": "/api/v1/instance",
    "two": "/api/v2/instance",
    "rules": "/api/v1/instance/rules",
    "text": "/api/v1/instance/extended_description",
    "policy": "/api/v1/instance/privacy_policy",
}
LONG_TEXT = "Alex & Jo run <b>this</b> server.\nSince 2026.\n\n" + "\n\n".join(
    f"Paragraph {n} about https://news.test/{n}?a=1&b=2, and more. " + "Word " * 60
    for n in range(30)
)


def begin_with_staff(world, browser):
    """Alex and Jo are administrators, Sam is staff without the right to settings."""
    world.sql("""SELECT fedis.set_staff(m.user_id,m.id,'{read_audit}',ARRAY[m.user_id::text])
        FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
        WHERE u.email='sam@one.test'""")
    it = begin_with_access(world, browser, "alex")
    it.guest = new_context(world, browser).new_page()
    it.guest.goto(FEDIS + "/about")

    def visit(tab, path, title, name=None):
        world.sql("DELETE FROM fedis.abuse_counts")
        tab.goto(FEDIS + path)
        at(tab, path.partition("#")[0], title, name)

    def documents():
        return {name: call(it.guest, "GET", path) for name, path in DOCUMENTS.items()}

    def events():
        """What the audit trail says about settings and rules, oldest first"""
        return json.loads(
            world.sql("""SELECT coalesce(json_agg(json_build_object('who',u.email,
                'what',e.action,'old',e.old_state,'new',e.new_state) ORDER BY e.id),'[]')
            FROM fedis.audit_events e JOIN fedis.users u ON u.id=e.actor_user_id
            WHERE e.action IN ('manage_instance','manage_rule')""")
        )

    def end_bearers():
        """End every staff bearer and let the last login grow old."""
        world.sql("DELETE FROM fedis.issued_tokens WHERE session_id IS NOT NULL")
        it.outdate()

    def section(name, tab=it.page):
        heading = tab.get_by_role("heading", name=name, exact=True)
        return tab.locator(".page > section").filter(has=heading)

    def rule(text, tab=it.page):
        return section("Rules", tab).get_by_role("listitem").filter(has_text=text)

    def told(text, tab=it.page):
        expect(notice_of(tab)).to_have_text(text)

    it.visit, it.documents, it.events = visit, documents, events
    it.end_bearers, it.section, it.rule, it.told = end_bearers, section, rule, told
    return it


def govern(world, browser):
    """Introduce the instance, edit its settings and rules and open sign-up."""
    it = begin_with_staff(world, browser)
    page, main, guest = it.page, it.main, it.guest
    alex = world.people["alex"]
    lobby = guest.get_by_role("main")

    # Visitors of an instance without any settings
    it.visit(guest, "/", "one.test")
    for name, path in (("About this server", "/about"), ("Privacy policy", "/about")):
        lobby.get_by_role("link", name=name, exact=True).click()
        at(guest, path + ("#privacy" if "policy" in name else ""), "About this server")
        for text in (
            "This server has no rules of its own.",
            "Nobody is named as a contact.",
            "This server has published no privacy policy.",
        ):
            expect(lobby).to_contain_text(text)
        policy = lobby.get_by_role("heading", name="Privacy policy")
        if "policy" in name:
            expect(policy).to_be_focused()
        expect(lobby.get_by_role("heading", name="More about")).to_have_count(0)
        inspect(guest)
        guest.go_back()
        at(guest, "/", "one.test")
    configuration = it.documents()["two"]["configuration"]
    assert configuration["urls"]["about"] == FEDIS + "/about"
    assert configuration["urls"]["privacy_policy"] == FEDIS + "/about#privacy"
    # A visitor signs in first and finds the page there.
    guest.goto(FEDIS + WORKSPACE)
    at(guest, WORKSPACE, "Sign in")

    # The login has just happened, so nobody asks for another one.
    page.goto(FEDIS)
    sign_in(page, alex)
    main.get_by_role("button", name="@team").click()
    navigation = page.get_by_role("navigation", name="Main")
    entry = navigation.get_by_role("link", name="Moderation")
    expect(navigation.get_by_role("button", name="@team")).to_be_visible()
    # The appointment belongs to the other profile.
    expect(entry).to_have_count(0)
    page.goto(FEDIS + WORKSPACE)
    expect(main).to_contain_text("@team isn't appointed as staff for this page.")
    navigation.get_by_role("button", name="@team").click()
    page.get_by_role("group", name="Act for").get_by_text("@alex").click()
    it.said("You now act for @alex.")
    entry.click()
    at(page, CASES, "Moderation")
    main.get_by_role("link", name="Instance").press("Enter")
    at(page, WORKSPACE, "Moderation")
    expect(entry).to_have_attribute("aria-current", "page")
    expect(main).to_contain_text("Nobody has changed a setting yet.")
    save = main.get_by_role("button", name="Save texts")
    expect(save).to_have_attribute("aria-disabled", "true")
    expect(it.section("Rules")).to_contain_text("There are no rules yet.")
    inspect(page)

    # Every field, once with mistakes that never leave the page
    main.get_by_label("Name", exact=True).fill("n" * 101)
    main.get_by_label("Contact address").fill("help")
    save.press("Enter")
    expect(main.get_by_label("Name", exact=True)).to_be_focused()
    expect(main).to_contain_text("This is too long by 1 character.")
    expect(main).to_contain_text("Enter one address such as help@example.org.")
    values = {
        "Name": "Rain & <i>Shine</i>",
        "Short description": "A place for https://garden.test and weather.",
        "Contact address": "help@one.test",
        "Contact profile": "@Nobody",
        "More about this server": LONG_TEXT,
        "Privacy policy": "We keep little. See https://one.test/about.",
    }
    for label, value in values.items():
        main.get_by_label(label, exact=True).fill(value)
    main.get_by_label("Language 1").select_option("de")
    main.get_by_label("Language 2").select_option("en")
    # What somebody has chosen is not on offer again.
    expect(main.get_by_label("Language 3").locator("option[value=de]")).to_have_count(0)
    assert it.documents()["two"]["title"] == "one.test"
    save.press("Enter")
    contact = main.get_by_label("Contact profile")
    expect(contact).to_be_focused()
    expect(main).to_contain_text("There is no such profile on this server")
    contact.fill("@Team@ONE.test")
    inspect(page)
    save.press("Enter")
    it.said("Texts saved. Visitors see them now.")
    expect(contact).to_have_value("team")
    expect(main).to_contain_text("Settings last changed by @alex on")
    preview = main.locator(".sheet")
    shown = preview.inner_text()

    # The public page says the same as the preview, and so do both documents.
    it.visit(guest, "/about", "About this server")
    said = lobby.locator("section, [lang], .name, p, ol")
    expect(lobby).to_contain_text("Rain & <i>Shine</i>")
    expect(lobby.get_by_role("link", name="@team")).to_have_attribute("href", "/@team")
    expect(lobby.get_by_role("link", name="help@one.test")).to_have_attribute(
        "href", "mailto:help@one.test"
    )
    expect(lobby).to_contain_text("Languages here: German and English")
    expect(said.first).to_be_visible()
    public = lobby.locator("h1 + div").inner_text().splitlines()
    dated = [line for line in public if line.startswith("Last changed on")]
    assert len(dated) == 1, "the policy has one date"
    lines = [line for line in public if line and line not in (*dated, "one.test")]
    assert lines == [line for line in shown.splitlines() if line], "another preview"
    expect(lobby.locator("b, i, script")).to_have_count(0)
    links = "nodes => nodes.map(node => node.getAttribute('href'))"
    assert lobby.locator("a").evaluate_all(links) == preview.locator("a").evaluate_all(
        links
    ), "the preview has other links"
    found = it.documents()
    for document in (found["one"], found["two"]):
        assert document["title"] == values["Name"]
        assert document["languages"] == ["de", "en"]
    assert found["one"]["short_description"] == values["Short description"]
    assert found["two"]["description"] == values["Short description"]
    assert found["one"]["email"] == found["two"]["contact"]["email"] == "help@one.test"
    assert found["one"]["contact_account"]["acct"] == "team"
    assert found["two"]["contact"]["account"]["acct"] == "team"
    assert "Paragraph 29" in found["text"]["content"]
    assert "We keep little" in found["policy"]["content"]
    (event,) = it.events()
    assert (event["who"], event["what"]) == (alex.email, "manage_instance")
    assert len(event["new"]["changed"]) == 7
    assert "help@one.test" not in json.dumps(event)
    inspect(guest)
    it.visit(guest, "/", "Rain & <i>Shine</i>")
    expect(lobby).to_contain_text("A place for garden.test and weather.")
    expect(lobby.get_by_role("link", name="help@one.test")).to_be_visible()
    expect(lobby.get_by_role("heading", name="Rules")).to_have_count(0)

    # Rules, with a link and more than one line
    rules = it.section("Rules")
    field = rules.get_by_label("New rule")
    for text in ("Be kind.\nSee https://kind.test/a_(b).", "No <b>ads</b>", "r" * 1000):
        field.fill(text)
        press(rules, "Add rule")
        it.said("Rule added. Visitors see it now.")
        expect(field).to_have_value("")
    field.fill("r" * 1001)
    press(rules, "Add rule")
    expect(field).to_be_focused()
    expect(rules).to_contain_text("This is too long by 1 character.")
    field.fill("")
    press(rules, "Edit rule 2")
    edited = rules.get_by_label("Rule 2", exact=True)
    expect(edited).to_be_focused()
    expect(edited).to_have_value("No <b>ads</b>")
    edited.fill("No advertising")
    inspect(page)
    press(rules, "Save rule")
    it.said("Rule saved.")
    expect(rules.get_by_role("button", name="Edit rule 2")).to_be_focused()
    press(rules, "Retire rule 3")
    question = it.dialog("Retire rule 3?")
    expect(question).to_contain_text("Cases keep its words.")
    inspect(page)
    press(question, "Cancel")
    it.closed()
    expect(rules.get_by_role("listitem")).to_have_count(3)
    press(rules, "Retire rule 3")
    it.answer("Retire rule 3?", "Retire rule 3", "Rule retired.")
    expect(rules.get_by_role("listitem")).to_have_count(2)
    expect(rules.get_by_role("heading", name="Rules")).to_be_focused()
    found = it.documents()
    texts = ["Be kind.\nSee https://kind.test/a_(b).", "No advertising"]
    for listed in (found["rules"], found["one"]["rules"], found["two"]["rules"]):
        assert [rule["text"] for rule in listed] == texts
    trail = [
        (event["who"], (event["old"] or {}).get("text"), event["new"]["text"])
        for event in it.events()[1:]
    ]
    assert trail == [
        (alex.email, None, texts[0]),
        (alex.email, None, "No <b>ads</b>"),
        (alex.email, None, "r" * 1000),
        (alex.email, "No <b>ads</b>", "No advertising"),
        (alex.email, "r" * 1000, "r" * 1000),
    ]
    for path, title, name in (
        ("/", "Rain & <i>Shine</i>", None),
        ("/about", "About this server", None),
    ):
        it.visit(guest, path, title, name)
        expect(lobby.get_by_role("listitem").first).to_contain_text("Be kind.")
        expect(lobby.get_by_role("link", name="kind.test/a_(b)")).to_have_attribute(
            "href", "https://kind.test/a_(b)"
        )
        inspect(guest)

    # Sign-up opens only after a question and only with mail.
    signing = it.section("Sign-up")
    expect(signing).to_contain_text("Sign-up is closed.")
    press(signing, "Open sign-up")
    question = it.dialog("Open sign-up to everyone?")
    expect(question).to_contain_text("Nobody approves it first")
    inspect(page)
    press(question, "Cancel")
    it.closed()
    assert not it.documents()["two"]["registrations"]["enabled"]
    press(signing, "Open sign-up")
    it.answer("Open sign-up to everyone?", "Open sign-up", "Sign-up is open.")
    assert it.documents()["two"]["registrations"]["enabled"]
    for path in ("/", "/about"):
        guest.goto(FEDIS + path)
        expect(lobby.get_by_role("link", name="Create an account")).to_be_visible()

    # Staff can edit a block with the keyboard while sign-up stays open.
    expect(signing).to_contain_text("No email domains are blocked.")
    domain = signing.get_by_label("Email domain", exact=True)
    domain.fill("person@bücher.test")
    domain.press("Enter")
    expect(signing.get_by_role("alert")).to_have_text(
        "Enter a domain such as example.org."
    )
    domain.fill("BÜCHER.test")
    domain.press("Enter")
    it.told("Email domain blocked.")
    blocked = "xn--bcher-kva.test"
    remove = signing.get_by_role("button", name=f"Remove block on {blocked}")
    expect(remove).to_be_visible()
    expect(domain).to_have_value("")
    inspect(page)

    guest.goto(FEDIS + "/signup")
    expect(
        lobby.get_by_role("heading", name="Create an account on one.test")
    ).to_be_visible()
    guest.get_by_label("Email address").fill("new@SUB.BÜCHER.test")
    press(lobby, "Send me an email")
    expect(lobby.get_by_role("status")).to_contain_text("If this address is available")
    assert (
        world.sql(
            "SELECT count(*) FROM fedis.signup_requests WHERE email LIKE '%xn--bcher-kva.test'"
        )
        == "0"
    )

    remove.press("Enter")
    question = it.dialog(f"Remove the block on {blocked}?")
    press(question, "Cancel")
    it.closed()
    expect(remove).to_be_focused()
    remove.press("Enter")
    press(question, "Remove block")
    it.closed()
    it.told("Email domain block removed.")
    expect(signing.get_by_role("heading", name="Blocked email domains")).to_be_focused()
    expect(signing).to_contain_text("No email domains are blocked.")

    press(signing, "Close sign-up")
    it.answer("Close sign-up?", "Close sign-up", "Sign-up is closed.")
    assert not it.documents()["two"]["registrations"]["enabled"]

    def without_mail(route):
        answer = route.fetch()
        route.fulfill(response=answer, json=answer.json() | {"mail_delivery": False})

    page.route("**" + ADMIN + "/instance", without_mail)
    page.reload()
    expect(signing).to_contain_text("This server can't send email")
    button = signing.get_by_role("button", name="Open sign-up")
    expect(button).to_have_attribute("aria-disabled", "true")
    button.press("Enter")
    it.closed()
    inspect(page)
    page.unroute_all()

    world.sql("""INSERT INTO fedis.email_domain_blocks(domain)
        SELECT 'blocked-'||n||'.test' FROM generate_series(1,41) n;""")
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.set_viewport_size({"width": 390, "height": 844})
    page.reload()
    signing = it.section("Registrierung")
    title = signing.get_by_role("heading", name="Gesperrte E-Mail-Domains")
    expect(title).to_be_visible()
    expect(signing.get_by_label("E-Mail-Domain")).to_be_visible()
    rows = signing.get_by_role("listitem")
    expect(rows).to_have_count(40)
    press(signing, "Ältere Sperren")
    expect(rows).to_have_count(1)
    expect(rows).to_contain_text("blocked-1.test")
    expect(title).to_be_focused()
    press(signing, "Erste Seite")
    expect(rows).to_have_count(40)
    inspect(page)


def govern_together(world, browser):
    """Two staff members at once, a bearer that ends and somebody without the right."""
    it = begin_with_staff(world, browser)
    page, main = it.page, it.main
    alex, jo, sam = (world.people[name] for name in ("alex", "jo", "sam"))
    world.sql("""UPDATE fedis.instance SET title='Ours',description='Start',languages='{de,en}';
        INSERT INTO fedis.report_rules(description) VALUES ('Be kind'),('No advertising')""")
    page.goto(FEDIS + WORKSPACE)
    sign_in(page, alex)
    main.get_by_role("button", name="@alex").click()
    at(page, WORKSPACE, "Moderation")
    # A change by SQL names nobody.
    expect(main).to_contain_text("by an operator or a former member of staff")
    save = main.get_by_role("button", name="Save texts").or_(
        main.get_by_role("button", name="Save anyway")
    )
    rules = it.section("Rules")
    title = main.get_by_label("Name", exact=True)

    # Two staff members at once. Jo needs no other login either.
    other = begin_with_access(world, browser, "jo")
    second, desk = other.page, other.main
    second.goto(FEDIS + "/admin")
    sign_in(second, jo)
    at(second, "/admin", "Moderation")
    # The workspace opens on the queue.
    expect(desk).to_contain_text("No case is waiting.")
    second.get_by_role("navigation", name="Main").get_by_role(
        "link", name="Moderation"
    ).click()
    at(second, CASES, "Moderation")
    desk.get_by_role("link", name="Instance").click()
    at(second, WORKSPACE, "Moderation")
    expect(desk.get_by_label("Name", exact=True)).to_have_value("Ours")
    title.fill("Alex's garden")
    save.press("Enter")
    it.said("Texts saved. Visitors see them now.")
    # Another field does not get in the way, the same one does.
    desk.get_by_label("Short description").fill("By Jo")
    press(desk, "Save texts")
    other.said("Texts saved. Visitors see them now.")
    expect(desk.get_by_label("Name", exact=True)).to_have_value("Alex's garden")
    expect(desk).to_contain_text("Settings last changed by @team on")
    main.get_by_label("Short description").fill("By Alex")
    title.fill("Garden")
    save.press("Enter")
    warning = main.get_by_role("alert")
    expect(warning).to_contain_text(
        "Someone else has changed the short description since you opened this page."
    )
    expect(main.get_by_label("Short description")).to_have_value("By Alex")
    expect(main).to_contain_text("Settings last changed by @team on")
    assert it.documents()["two"]["title"] == "Alex's garden"
    inspect(page)
    press(main, "Use their version")
    it.said("Now you see their version.")
    expect(main.get_by_label("Short description")).to_have_value("By Jo")
    page.get_by_role("button", name="Undo").press("Enter")
    expect(main.get_by_label("Short description")).to_have_value("By Alex")
    save.press("Enter")
    it.said("Texts saved. Visitors see them now.")
    two = it.documents()["two"]
    assert (two["title"], two["description"]) == ("Garden", "By Alex")

    # The same rule, changed and then retired by the other one
    theirs = it.section("Rules", second)
    press(theirs, "Edit rule 1")
    press(rules, "Edit rule 1")
    rules.get_by_label("Rule 1", exact=True).fill("Alex says be kind")
    theirs.get_by_label("Rule 1", exact=True).fill("Jo says be kind")
    press(theirs, "Save rule")
    other.said("Rule saved.")
    press(rules, "Save rule")
    expect(rules.get_by_role("alert")).to_contain_text("“Jo says be kind”")
    expect(rules.get_by_label("Rule 1", exact=True)).to_have_value("Alex says be kind")
    assert it.documents()["rules"][0]["text"] == "Jo says be kind"
    press(rules, "Save anyway")
    it.said("Rule saved.")
    press(theirs, "Retire rule 1")
    other.answer(
        "Retire rule 1?",
        "Retire rule 1",
        "Someone else has just changed this rule, so it is still there. "
        "Read it again first.",
    )
    expect(theirs).to_contain_text("Alex says be kind")
    press(rules, "Edit rule 1")
    rules.get_by_label("Rule 1", exact=True).fill("Always be kind")
    press(theirs, "Retire rule 1")
    other.answer("Retire rule 1?", "Retire rule 1", "Rule retired.")
    press(rules, "Save rule")
    expect(rules.get_by_role("alert")).to_contain_text("has retired this rule")
    inspect(page)
    rules.get_by_role("listitem").get_by_role("button", name="Add rule").press("Enter")
    it.said("Rule added. Visitors see it now.")
    listed = [rule["text"] for rule in it.documents()["rules"]]
    assert listed == ["No advertising", "Always be kind"]

    # In German at the width of a phone
    phone = other.page
    phone.set_viewport_size({"width": 390, "height": 844})
    phone.evaluate("localStorage.setItem('fedis-language', 'de')")
    phone.goto(FEDIS + "/settings")
    phone.get_by_role("navigation").get_by_role("button", name="@team").click()
    phone.get_by_role("link", name="Moderation").click()
    at(phone, CASES, "Moderation")
    desk.get_by_role("link", name="Instanz").click()
    at(phone, WORKSPACE, "Moderation")
    expect(desk.get_by_role("button", name="Texte speichern")).to_be_visible()
    inspect(phone)
    phone.get_by_role("navigation").get_by_role("button", name="@team").click()
    phone.get_by_role("link", name="Über diesen Server").click()
    at(phone, "/about", "Über diesen Server")
    expect(desk).to_contain_text("Sprachen hier: Deutsch und Englisch")
    inspect(phone)

    # The bearer ends while Alex is typing.
    title.fill("Typed before the end")
    it.end_bearers()
    save.press("Enter")
    window = it.dialog("Confirm that it's you")
    expect(window).to_contain_text("Staff work needs a fresh login.")
    inspect(page)
    press(window, "Close")
    it.closed()
    expect(save).to_be_focused()
    expect(title).to_have_value("Typed before the end")
    assert it.documents()["two"]["title"] == "Garden"
    save.press("Enter")
    it.confirm(alex)
    it.said("Texts saved. Visitors see them now.")
    it.closed()
    assert it.documents()["two"]["title"] == "Typed before the end"
    it.keep()

    # An old login shows nothing. That of somebody else does not help.
    it.end_bearers()
    it.visit(page, WORKSPACE, "Moderation")
    expect(main).to_contain_text("Staff work needs a login from the last five minutes.")
    expect(main.get_by_role("textbox")).to_have_count(0)
    inspect(page)
    # Fedis refuses everybody else as long as a login is open.
    world.sql("DELETE FROM fedis.browser_sessions")
    press(main, "Confirm that it's you")
    it.confirm(sam)
    expect(window.get_by_role("alert")).to_have_text(
        "This login has no staff rights for @alex. Use your own."
    )
    # Sam is staff as well, but not for this. The routes stay closed.
    seat = world.sql("""SELECT membership_id FROM fedis.staff_profiles p
        JOIN fedis.users u ON u.id=p.user_id WHERE u.email='sam@one.test'""")
    elevate = {"action": "elevate", "membership": seat}
    bearer = hide(post(page, "/browser", elevate, 200)["access_token"])
    before = it.documents()
    for method, path, body in (
        ("GET", "/instance", None),
        ("PATCH", "/instance", {"title": "Sam's"}),
        ("GET", "/rules", None),
        ("POST", "/rules", {"text": "Sam's"}),
        ("DELETE", f"/rules/{before['rules'][0]['id']}", None),
    ):
        call(page, method, ADMIN + path, body, status=403, bearer=bearer)
    assert it.documents() == before
    press(window, "Close")
    it.closed()
    expect(main.get_by_role("textbox")).to_have_count(0)
    world.sql("DELETE FROM fedis.browser_sessions")
    press(main, "Confirm that it's you")
    it.confirm(alex)
    expect(title).to_have_value("Typed before the end")
    it.closed()

    # Sam does not even see the place.
    stranger, _ = elsewhere(world, browser, "sam")
    stranger.goto(FEDIS + WORKSPACE)
    at(stranger, WORKSPACE, "Moderation")
    expect(stranger.get_by_role("main")).to_contain_text(
        "@sam isn't appointed as staff for this page."
    )
    navigation = stranger.get_by_role("navigation", name="Main")
    expect(navigation.get_by_role("link", name="Inbox")).to_be_visible()
    expect(navigation.get_by_role("link", name="Moderation")).to_have_attribute(
        "href", AUDIT
    )
    inspect(stranger)

    # Alex loses the appointment while typing. The text stays.
    page.reload()
    title.fill("Too late")
    world.sql("""SELECT fedis.set_staff(id,NULL,'{}','{}') FROM fedis.users
        WHERE email='alex@one.test'""")
    save.press("Enter")
    it.confirm(alex)
    expect(window.get_by_role("alert")).to_contain_text("has no staff rights")
    press(window, "Close")
    it.closed()
    expect(title).to_have_value("Too late")
    assert it.documents() == before
    assert {event["who"] for event in it.events()} == {alex.email, jo.email}


TEAM = "/settings/team"


def begin_with_cases(world, browser):
    """Alex and Jo are administrators. Collect every answer about cases."""
    it = begin_with_staff(world, browser)
    world.sql("""INSERT INTO fedis.report_rules(description)
        VALUES ('Be kind'),('No advertising \u202eevil <b>bold</b>')""")
    it.ids = {
        name: world.sql(f"SELECT id FROM fedis.accounts WHERE username='{name}'")
        for name in ("alex", "sam", "team")
    }
    it.ids["a1ex"] = world.sql(
        "SELECT account_id FROM fedis.remote_actors WHERE handle='a1ex@peer.test'"
    )
    it.answers = {}

    _page, caller = elsewhere(world, browser, "sam")
    publish = caller("sam")

    def write(text, visibility="public", **more):
        """A post by Sam"""
        body = {"status": text, "visibility": visibility} | more
        return publish("POST", "/statuses", body)["id"]

    def file(target, comment="", posts=(), hours=0, category="other", rules=()):
        """A case from another server, with the evidence that Fedis keeps"""
        chosen = ",".join(map(str, rules)) or "0"
        case = world.sql(f"""INSERT INTO fedis.reports(flag_uri,flag_sender,target,comment,
                category,rules,created_at)
            SELECT 'https://peer.test/flags/'||gen_random_uuid(),'https://peer.test/actor',
                {it.ids[target]},$body${comment}$body$,'{category}',
                (SELECT coalesce(jsonb_agg(to_jsonb(r)-'retired_at' ORDER BY id),'[]')
                    FROM fedis.report_rules r WHERE id IN ({chosen})),
                now()-interval '{hours} hours' RETURNING id""")
        if posts:
            world.sql(f"""INSERT INTO fedis.report_posts
                SELECT {case},id,version,true,jsonb_build_object('uri',object_uri,'content',
                    content_html,'warning',spoiler_text,'audience',audience,'poll',NULL,
                    'documents',NULL,'boost_of_id',boost_of_id)
                FROM fedis.posts WHERE id IN ({",".join(posts)})""")
        return case

    def watch(name, tab):
        """Remember what Fedis has answered about cases."""
        kept = it.answers[name] = []

        def note(response):
            path = urlsplit(response.url).path
            if path.startswith("/api/v1/admin/reports") and response.ok:
                kept.append((response.request.method, path.split("/")[5:]))

        tab.on("response", note)

    def recorded(name):
        """Expect one audit event for each answer and nothing else."""
        words = []
        for method, parts in it.answers[name]:
            case, step, post = (*parts, None, None, None)[:3]
            action = (
                "list_reports"
                if case is None
                else "update_report"
                if method == "PUT"
                else "read_evidence"
                if step == "evidence"
                else step or "read_report"
            )
            words.append([action, case, post])
        email = world.people[name].email
        events = json.loads(
            world.sql(f"""SELECT coalesce(json_agg(json_build_array(e.action,
                    e.case_id::text,e.inspected_id::text) ORDER BY e.id),'[]')
                FROM fedis.audit_events e JOIN fedis.users u ON u.id=e.actor_user_id
                WHERE u.email='{email}' AND (e.case_id IS NOT NULL OR e.action='list_reports')""")
        )
        # Two requests at once can arrive in either order.
        key = json.dumps
        assert sorted(events, key=key) == sorted(words, key=key), (events, words)
        return words

    def rows(tab):
        return tab.locator("#list [data-id]")

    def enter(tab, person, profile=None):
        """Sign in at the queue."""
        tab.goto(FEDIS + CASES)
        sign_in(tab, world.people[person])
        if profile:
            tab.get_by_role("main").get_by_role("button", name=profile).click()
        at(tab, CASES, "Moderation")

    it.write, it.file, it.watch, it.recorded = write, file, watch, recorded
    it.publish = publish
    it.rows, it.enter = rows, enter
    return it


def case_of(tab, case, name):
    """Expect a case next to the queue and return it."""
    at(tab, f"{CASES}/{case}", f"Case about @{name}")
    detail = tab.locator("#detail")
    expect(detail.get_by_role("heading", name="Reason", exact=True)).to_be_visible()
    return detail


def staff_alert_inbox(world, browser):
    """The report and sign-up entries lead an appointed member to the queues."""
    world.sql("""SELECT fedis.set_staff(m.user_id,m.id,ARRAY['instance_admin'],ARRAY['instance'])
        FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
        JOIN fedis.accounts a ON a.id=m.account_id
        WHERE a.username='team' AND u.email='alex@one.test';
        SELECT fedis.set_staff(id,NULL,'{}','{}') FROM fedis.users WHERE email='jo@one.test';""")
    ordinary, submit = elsewhere(world, browser, "jo")
    sam = world.sql("SELECT id FROM fedis.accounts WHERE username='sam'")
    case = submit("team")(
        "POST", "/reports", {"account_id": sam, "comment": "Synthetic case comment"}
    )["id"]
    # The passkey activation itself is exercised with local mail in the Rust drill.
    world.sql("""SELECT fedis.provision_owner('newcomer@one.test','newcomer',sha256('fixture'));
        UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL
            WHERE email='newcomer@one.test';
        SELECT fedis.queue_staff_alert('admin.sign_up',id,clock_timestamp())
            FROM fedis.accounts WHERE username='newcomer';""")
    alerts = """SELECT coalesce(string_agg(n.kind,',' ORDER BY n.kind),'')
        FROM fedis.notifications n JOIN fedis.account_memberships m ON m.id=n.staff_member_id
        JOIN fedis.users u ON u.id=m.user_id WHERE u.email='alex@one.test'"""
    try:
        admin.wait_for(lambda: world.sql(alerts) == "admin.report,admin.sign_up")
    except RuntimeError as error:
        found = world.sql(alerts)
        queued = world.sql("""SELECT coalesce(string_agg(kind,','),'') FROM fedis.jobs
            WHERE kind IN ('admin.report','admin.sign_up')""")
        raise AssertionError(
            f"Alex's staff alerts: {found}. Pending jobs: {queued}."
        ) from error

    page = new_context(world, browser).new_page()
    page.goto(FEDIS + "/notifications")
    sign_in(page, world.people["alex"])
    page.get_by_role("main").get_by_role("button", name="@team").click()
    at(page, "/notifications", "Inbox")
    expect(page.get_by_role("heading", name="New report", exact=True)).to_be_visible()
    expect(
        page.get_by_role("heading", name=re.compile("newcomer.*signed up"))
    ).to_be_visible()
    expect(page.get_by_role("main")).not_to_contain_text("Synthetic case comment")
    inspect(page)
    page.get_by_role("link", name="Open the case").press("Enter")
    expect(page).to_have_url(FEDIS + f"/admin/reports/{case}")

    page.evaluate("localStorage.setItem('fedis-language','de')")
    page.goto(FEDIS + "/notifications")
    expect(page.get_by_role("heading", name="Neue Meldung", exact=True)).to_be_visible()
    expect(
        page.get_by_role("heading", name=re.compile("newcomer.*hat sich registriert"))
    ).to_be_visible()
    inspect(page)
    page.get_by_role("link", name="Personenliste öffnen").press("Enter")
    expect(page).to_have_url(FEDIS + "/admin/accounts")

    ordinary.goto(FEDIS + "/notifications")
    at(ordinary, "/notifications", "Inbox")
    expect(ordinary.get_by_role("link", name="Open the case")).to_have_count(0)
    expect(ordinary.get_by_role("link", name="Open the people queue")).to_have_count(0)
    world.sql(
        "SELECT fedis.set_staff(id,NULL,'{}','{}') FROM fedis.users WHERE email='alex@one.test'"
    )
    page.goto(FEDIS + "/notifications")
    at(page, "/notifications", "Eingang")
    expect(page.get_by_role("link", name="Fall öffnen")).to_have_count(0)
    expect(page.get_by_role("link", name="Personenliste öffnen")).to_have_count(0)


def work_through(world, browser):
    """Read hostile cases, open evidence one by one and finish 50 cases by keyboard."""
    it = begin_with_cases(world, browser)
    page, main, rows = it.page, it.main, it.rows
    lists, detail = page.locator("#list"), page.locator("#detail")
    it.watch("alex", page)
    places = lists.get_by_role("navigation", name="Parts of the workspace")

    # Nothing to do yet
    page.goto(FEDIS)
    sign_in(page, world.people["alex"])
    main.get_by_role("button", name="@alex").click()
    at(page, "/", "Home")
    page.get_by_role("navigation", name="Main").get_by_role(
        "link", name="Moderation"
    ).press("Enter")
    at(page, CASES, "Moderation")
    expect(lists.get_by_role("status")).to_have_text("No case is waiting.")
    expect(places.get_by_role("link", name="Queue", exact=True)).to_have_attribute(
        "aria-current", "page"
    )
    inspect(page)
    lists.get_by_role("link", name="Closed cases").press("Enter")
    at(page, CASES + "?resolved=1", "Moderation")
    expect(lists.get_by_role("status")).to_have_text("No case has been closed yet.")

    # The team reports Sam, everything else comes from another server.
    plain = it.write("Buy now")
    secret = it.write("Only for followers", "private")
    private = it.write("@alex Only for one person", "direct")
    warned = it.write("Behind a warning", spoiler_text="Watch out")
    evil = (
        """</p><script>window.ran = 'comment'</script><img src=x onerror="window.ran = 1">
https://elsewhere.test/ \u202egnihtemos\u2067 """
        + "a"
        + "\u0301\u0489" * 200
        + " "
        + "w" * 300
    )
    first = it.file("a1ex", evil, list(world.strangers.values())[:8], hours=77)
    second = it.file(
        "sam", "", (plain, secret, private, warned), 5, "violation", rules=(1, 2)
    )
    neighbor, caller = elsewhere(world, browser, "jo")
    caller("team")("POST", "/reports", {"account_id": it.ids["sam"], "comment": "Rude"})
    neighbor.context.close()
    third = world.sql("SELECT max(id) FROM fedis.reports")
    world.sql(f"""INSERT INTO fedis.abuse_counts SELECT 'duplicate',0,
        sha256(convert_to(actor_uri,'UTF8')),'drill',4,now()+interval '1 hour'
        FROM fedis.account_ids WHERE id={it.ids["a1ex"]}""")
    lists.get_by_role("link", name="Waiting cases").press("Enter")
    at(page, CASES, "Moderation")
    expect(rows(page)).to_have_count(3)
    signal = "The same text was sent several times."
    expect(lists.get_by_text(signal)).to_have_count(1)
    expect(rows(page).first).to_contain_text(signal)
    expect(places.get_by_role("link", name="Queue 3", exact=True)).to_be_visible()
    # The oldest one comes first, with its age, reason, comment and posts.
    expect(rows(page).first).to_contain_text("@a1ex@peer.test")
    for text in ("Something else", "</p><script>window.ran", "3 days ago", "8 posts"):
        expect(rows(page).first).to_contain_text(text)
    for text in ("@sam", "Be kind", "<b>bold</b>", "5 hours ago", "4 posts"):
        expect(rows(page).nth(1)).to_contain_text(text)
    assert not page.evaluate("window.ran"), "a comment ran a script"
    inspect(page)

    # Every hostile post at once, as text and without leaving the page
    page.keyboard.press("j")
    expect(rows(page).first.get_by_role("article")).to_be_focused()
    page.keyboard.press("Enter")
    case = case_of(page, first, "a1ex@peer.test")
    expect(case.get_by_role("heading", level=1)).to_be_focused()
    expect(case).to_contain_text("Reported by peer.test, 3 days ago")
    expect(case).to_contain_text(signal)
    expect(case.locator("blockquote").first).to_contain_text("<script>window.ran")
    expect(
        case.get_by_role("listitem").filter(has=page.locator("article"))
    ).to_have_count(8)
    expect(case.get_by_role("button", name="Reply")).to_have_count(0)
    expect(case.get_by_role("link", name="Reply")).to_have_count(0)
    page.wait_for_timeout(300)
    assert not page.evaluate("window.ran"), "a post ran a script"
    expect(lists.get_by_role("link", name="@a1ex@peer.test")).to_have_attribute(
        "aria-current", "true"
    )
    inspect(page)

    # Restricted posts say what a look means and open one at a time.
    page.go_back()
    expect(rows(page).first.get_by_role("article")).to_be_focused()
    page.keyboard.press("j")
    page.keyboard.press("o")
    case = case_of(page, second, "sam")
    expect(case).to_contain_text("Fedis records who opens which one")
    looks = case.get_by_role("button", name="Open and record")
    expect(looks).to_have_count(2)
    expect(case).to_contain_text("Buy now")
    for text in ("Only for followers", "Only for one person", "Behind a warning"):
        expect(case).not_to_contain_text(text)
    assert not [one for one in it.recorded("alex") if one[0] == "read_evidence"]
    press(case, "Show post")
    expect(case).to_contain_text("Behind a warning")
    inspect(page)
    looks.first.press("Enter")
    opened = case.locator(f"[data-id='{secret}'] article")
    expect(opened).to_be_focused()
    expect(opened).to_contain_text("Only for followers")
    expect(opened).to_contain_text("This is the post as it was reported.")
    expect(looks).to_have_count(1)
    expect(case).not_to_contain_text("Only for one person")
    inspect(page)
    seen = [one for one in it.recorded("alex") if one[0] == "read_evidence"]
    assert seen == [["read_evidence", second, secret]], seen

    # Who has reported somebody here stays hidden.
    rows(page).last.get_by_role("link").press("Enter")
    case = case_of(page, third, "sam")
    expect(case).to_contain_text("Reported by someone on this server")
    for text in ("@team", "@jo"):
        expect(case).not_to_contain_text(text)
    rows(page).nth(1).get_by_role("link").press("Enter")
    case_of(page, second, "sam")
    # Whoever returns has to look again.
    expect(looks).to_have_count(2)

    # An edited public post keeps the version that was reported.
    world.sql(f"""UPDATE fedis.posts SET content_html='<p>Harmless</p>',version=version+1,
        edited_at=now() WHERE id={plain}""")
    page.reload()
    case = case_of(page, second, "sam")
    expect(case).to_contain_text("Edited since the report.")
    expect(case).to_contain_text("Harmless")
    expect(looks).to_have_count(2)
    press(case, "Open the reported version and record")
    expect(case.locator(f"[data-id='{plain}'] article")).to_contain_text("Buy now")

    # Correct the reason, take the case, release it and take it again.
    press(case, "Correct")
    expect(case.get_by_role("radio", name="Breaks a rule")).to_be_checked()
    expect(case.get_by_role("checkbox")).to_have_count(2)
    case.get_by_role("checkbox", name="Be kind").press("Space")
    expect(case.get_by_role("checkbox", name="Be kind")).not_to_be_checked()
    inspect(page)
    # Going on now would lose the choice.
    press(case, "Close case")
    expect(case.get_by_role("alert")).to_have_text(
        "Save the reason first, or cancel the correction."
    )
    press(case, "Cancel")
    expect(case.get_by_role("alert")).to_have_count(0)
    expect(case).to_contain_text("Be kind")
    press(case, "Correct")
    case.get_by_role("checkbox", name="Be kind").press("Space")
    press(case, "Save reason")
    it.said("Reason saved.")
    expect(case.get_by_role("button", name="Correct")).to_be_focused()
    expect(rows(page).nth(1)).not_to_contain_text("Be kind")
    press(case, "Take")
    line = case.get_by_role("status")
    expect(line).to_have_text("Open. You have taken this case.")
    expect(line).to_be_focused()
    expect(rows(page).nth(1)).to_contain_text("You")
    press(case, "Release")
    expect(line).to_have_text("Open. Nobody has taken this case.")
    press(case, "Take")
    expect(line).to_have_text("Open. You have taken this case.")
    inspect(page)

    # 50 cases by keyboard alone
    numbers = [
        it.file("a1ex" if n % 2 else "sam", f"case {n}", (plain,) if n % 3 else (), 1)
        for n in range(47)
    ]
    page.goto(FEDIS + CASES)
    at(page, CASES, "Moderation")
    expect(rows(page)).to_have_count(50)
    expect(places.get_by_role("link", name="Queue 50", exact=True)).to_be_visible()
    page.keyboard.press("j")
    page.keyboard.press("Enter")
    keys = 0
    order = [first, second, third, *numbers]
    for index, number in enumerate(order):
        expect(page).to_have_url(f"{FEDIS}{CASES}/{number}")
        expect(detail.get_by_role("button", name="Close case")).to_be_visible()
        expect(detail.get_by_role("heading", level=1)).to_be_focused()
        while True:
            page.keyboard.press("Tab")
            keys += 1
            name = page.evaluate("document.activeElement.textContent.trim()")
            if name == "Close case":
                break
            assert keys < 60 * (index + 1), f"nothing closes case {number}"
        page.keyboard.press("Enter")
        if index == 0:
            # The next one opens by itself. A key takes the step back.
            case_of(page, second, "sam")
            it.said("Case closed.")
            page.keyboard.press("u")
            it.said("Case reopened.")
            case = case_of(page, first, "a1ex@peer.test")
            # Behind it the earlier decisions can still be on their way.
            expect(case.get_by_role("status").first).to_have_text(
                "Open. Nobody has taken this case."
            )
            expect(rows(page)).to_have_count(50)
            press(case, "Close case")
    it.said("Case closed. No other case is waiting for you.")
    expect(lists.get_by_role("status")).to_have_text("No case is waiting.")
    expect(places.get_by_role("link", name="Queue", exact=True)).to_be_visible()
    status = detail.get_by_role("status")
    expect(status).to_have_text("Closed now by you")
    expect(status).to_be_focused()
    inspect(page)
    say(f"50 cases took {keys / 50:.0f} presses of Tab each")
    left = world.sql("SELECT count(*) FROM fedis.reports WHERE resolved_at IS NULL")
    assert left == "0", left

    # A step back leads to the queue. A closed case can return later.
    page.go_back()
    at(page, CASES, "Moderation")
    lists.get_by_role("link", name="Closed cases").press("Enter")
    at(page, CASES + "?resolved=1", "Moderation")
    expect(rows(page)).to_have_count(50)
    expect(rows(page).first).to_contain_text("by you")
    selected = rows(page).filter(has=page.get_by_role("link", name="@sam")).first
    reopened = selected.get_attribute("data-id")
    assert reopened is not None
    selected.get_by_role("link", name="@sam").press("Enter")
    press(detail, "Reopen")
    expect(detail.get_by_role("status")).to_have_text(
        "Open. Nobody has taken this case."
    )
    expect(rows(page)).to_have_count(49)

    # The original of a reported boost is kept and opened separately.
    original = it.write("Evidence from the saved original")
    neighbor, caller = elsewhere(world, browser, "jo")
    boost = caller("team")("POST", f"/statuses/{original}/reblog")["id"]
    neighbor.context.close()
    boosted = it.publish(
        "POST", "/reports", {"account_id": it.ids["team"], "status_ids": [boost]}
    )["id"]
    it.publish("DELETE", f"/statuses/{original}")
    page.goto(f"{FEDIS}{CASES}/{boosted}")
    case = case_of(page, boosted, "team")
    reveal = "Open the saved original and record"
    expect(case.get_by_role("button", name=reveal)).to_have_count(0)
    with page.expect_response(
        lambda response: urlsplit(response.url).path.endswith(
            f"/reports/{boosted}/evidence/{boost}"
        )
    ) as snapshot:
        press(case, "Open and record")
    assert snapshot.value.json()["evidence"]["boost_of_id"] == original
    expect(case).not_to_contain_text("Evidence from the saved original")
    assert ["read_evidence", boosted, original] not in it.recorded("alex")
    press(case, reveal)
    saved = case.get_by_role("article", name="Original post")
    expect(saved).to_be_focused()
    expect(saved).to_contain_text("Evidence from the saved original")
    reads = [
        one for one in it.recorded("alex") if one[:2] == ["read_evidence", boosted]
    ]
    assert reads == [
        ["read_evidence", boosted, boost],
        ["read_evidence", boosted, original],
    ], reads
    inspect(page)

    # The case was opened directly, so closing it must load the waiting list.
    before = len(it.answers["alex"])
    press(case, "Close case")
    case_of(page, reopened, "sam")
    assert ("GET", []) in it.answers["alex"][before:], it.answers["alex"][before:]
    it.recorded("alex")
    it.guest.close()


def work_together(world, browser):
    """Two staff members at the same cases, scoped staff, a phone and a bearer
    that ends in the middle of a case."""
    it = begin_with_cases(world, browser)
    page, rows, detail = it.page, it.rows, it.page.locator("#detail")
    secret = it.write("Only for followers", "private")
    cases = [it.file("sam", f"case {n}", (secret,), 9 - n) for n in range(3)]
    theirs = it.file("a1ex", "about somebody else", (), 1)
    it.watch("alex", page)
    page.clock.install()
    it.enter(page, "alex", "@alex")
    other = begin_with_access(world, browser, "jo")
    second = other.page
    it.watch("jo", second)
    it.enter(second, "jo")
    beside = second.locator("#detail")

    def choose(tab, number, name="sam"):
        tab.locator(f"#list [data-id='{number}']").get_by_role("link").press("Enter")
        return case_of(tab, number, name)

    def confirm(name="alex", at_work=it):
        """Each code counts once. Nobody has to wait for the next one here."""
        world.sql("UPDATE fedis.users SET totp_step=0")
        world.people[name].step = 0
        at_work.confirm(world.people[name])

    newer = "Someone else changed this case. This is its current state."
    for tab in (page, second):
        expect(rows(tab)).to_have_count(4)
        choose(tab, cases[0])

    # Jo is faster. Alex learns that and changes nothing.
    press(beside, "Take")
    expect(beside.get_by_role("status").first).to_have_text(
        "Open. You have taken this case."
    )
    press(detail, "Take")
    expect(detail.get_by_role("alert")).to_have_text(newer)
    line = detail.get_by_role("status")
    expect(line).to_have_text("Open. A colleague has taken this case.")
    expect(line).to_be_focused()
    expect(rows(page).first).to_contain_text("A colleague")
    inspect(page)

    # Both correct the reason. The second one is asked first.
    for case in (detail, beside):
        press(case, "Correct")
    beside.get_by_role("radio", name="Spam").press("Space")
    detail.get_by_role("radio", name="Breaks the law").press("Space")
    press(beside, "Save reason")
    other.said("Reason saved.")
    path = f"**/api/v1/admin/reports/{cases[0]}"
    held = []

    def hold_save(route):
        if route.request.method == "PUT":
            held.append(route)
        else:
            route.continue_()

    page.route(path, hold_save)
    press(detail, "Save reason")
    admin.wait_for(lambda: page.wait_for_timeout(50) or held)
    for name in ("Cancel", "Correct"):
        expect(detail.get_by_role("button", name=name)).to_be_disabled()
        press(detail, name)
    expect(detail.get_by_role("radio", name="Breaks the law")).to_be_checked()
    held.pop().continue_()
    page.unroute(path, hold_save)
    expect(detail.get_by_role("alert")).to_contain_text("It now says: Spam.")
    expect(detail.get_by_role("radio", name="Breaks the law")).to_be_checked()
    inspect(page)
    press(detail, "Save reason")
    it.said("Reason saved.")
    kept = "SELECT category,revision FROM fedis.reports WHERE id="
    assert world.sql(kept + cases[0]) == "legal|4", world.sql(kept + cases[0])

    # Jo has not read that yet, so her first attempt only shows it. She then closes the
    # case and goes on. Alex sees it a minute later without a key.
    press(beside, "Close case")
    expect(beside.get_by_role("alert")).to_have_text(newer)
    expect(beside).to_contain_text("Breaks the law")
    press(beside, "Close case")
    other.said("Case closed.")
    case_of(second, cases[1], "sam")
    fifth = it.file("sam", "a new one", (), 0)
    page.clock.fast_forward(61_000)
    expect(line).to_contain_text("by a colleague")
    expect(rows(page)).to_have_count(4)
    expect(page.locator(f"#list [data-id='{fifth}']")).to_contain_text("a new one")
    expect(page.locator(f"#list [data-id='{cases[0]}']")).to_have_count(0)
    # Nobody refreshes a queue that nobody sees.
    before = len(it.answers["alex"])
    page.evaluate("""() => { Object.defineProperty(document, "visibilityState",
        { value: "hidden", configurable: true }) }""")
    page.clock.fast_forward(180_000)
    # A wrong request would have its answer by then.
    page.wait_for_timeout(500)
    assert len(it.answers["alex"]) == before, "a hidden queue was read again"
    page.evaluate("""() => { delete document.visibilityState;
        document.dispatchEvent(new Event("visibilitychange")) }""")
    page.wait_for_timeout(500)
    assert len(it.answers["alex"]) == before + 1, it.answers["alex"][before:]

    # Alex reads the next case while Jo closes it. The stale step shows that.
    choose(page, cases[1])
    press(beside, "Close case")
    other.said("Case closed.")
    press(detail, "Close case")
    expect(detail.get_by_role("alert")).to_have_text(newer)
    expect(line).to_contain_text("by a colleague")
    by = world.sql(f"""SELECT u.email FROM fedis.reports r JOIN fedis.users u
        ON u.id=r.resolved_by WHERE r.id={cases[1]}""")
    assert by == world.people["jo"].email, by

    # The bearer ends in the middle of a case.
    choose(page, cases[2])
    press(detail, "Open and record")
    expect(detail).to_contain_text("Only for followers")
    press(detail, "Correct")
    detail.get_by_role("radio", name="Spam").press("Space")
    it.end_bearers()
    revision = world.sql(kept + cases[2])
    press(detail, "Take")
    window = it.dialog("Confirm that it's you")
    expect(window).to_contain_text("Staff work needs a fresh login.")
    press(window, "Close")
    it.closed()
    assert world.sql(kept + cases[2]) == revision
    page.clock.fast_forward(61_000)
    lists = page.locator("#list")
    expect(lists).to_contain_text("Your login for staff work has ended.")
    expect(rows(page)).to_have_count(3)
    expect(detail).to_contain_text("Only for followers")
    expect(detail.get_by_role("radio", name="Spam")).to_be_checked()
    inspect(page)
    press(detail, "Save reason")
    confirm()
    it.said("Reason saved.")
    it.closed()
    expect(lists).not_to_contain_text("Your login for staff work has ended.")
    assert world.sql(kept + cases[2]) == "spam|2"

    # An old login opens nothing and the page says why.
    it.end_bearers()
    # The queue still knows the next case, but nobody has recorded a look at it.
    page.locator(f"#list [data-id='{theirs}']").get_by_role("link").press("Enter")
    at(page, f"{CASES}/{theirs}", "Case about @a1ex@peer.test")
    expect(detail).to_contain_text(
        "Staff work needs a login from the last five minutes."
    )
    expect(detail).not_to_contain_text("about somebody else")
    page.goto(f"{FEDIS}{CASES}/{cases[2]}")
    at(page, f"{CASES}/{cases[2]}", "Case")
    expect(detail).to_contain_text(
        "Staff work needs a login from the last five minutes."
    )
    expect(detail).not_to_contain_text("case 2")
    inspect(page)
    press(detail, "Confirm that it's you")
    confirm()
    case_of(page, cases[2], "sam")
    expect(line).to_be_focused()
    page.goto(FEDIS + CASES + "/999999")
    at(page, CASES + "/999999", "Case")
    missing = "This case is gone, or your staff rights don't cover it."
    expect(detail).to_contain_text(missing)

    # Sam may only read cases about one account, and only as long as that lasts.
    def appoint(actions, targets):
        world.sql(f"""SELECT fedis.set_staff(m.user_id,m.id,'{actions}','{targets}')
            FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
            WHERE u.email='sam@one.test'""")

    seat, stranger = it.ids["sam"], it.ids["a1ex"]
    appoint("{read_report,assign_report}", f"{{{seat},{seat}}}")
    scoped = begin_with_access(world, browser, "sam")
    tab, narrow = scoped.page, scoped.page.locator("#detail")
    it.watch("sam", tab)
    tab.goto(FEDIS + CASES)
    sign_in(tab, world.people["sam"])
    at(tab, CASES, "Moderation")
    expect(rows(tab)).to_have_count(2)
    expect(tab.locator("#list")).not_to_contain_text("somebody else")
    expect(tab.locator("#list").get_by_role("link", name="Instance")).to_have_count(0)
    choose(tab, cases[2])
    # Reading and taking is allowed, closing is not.
    press(narrow, "Take")
    expect(narrow.get_by_role("status").first).to_contain_text("You have taken")
    press(narrow, "Close case")
    expect(narrow.get_by_role("alert")).to_have_text(missing)
    expect(narrow).to_contain_text("case 2")
    tab.goto(f"{FEDIS}{CASES}/{theirs}")
    at(tab, f"{CASES}/{theirs}", "Case")
    expect(narrow).to_contain_text(missing)
    inspect(tab)
    # The grant moves to another account while the case is open.
    tab.goto(f"{FEDIS}{CASES}/{cases[2]}")
    case_of(tab, cases[2], "sam")
    appoint("{read_report}", f"{{{stranger}}}")
    press(narrow, "Open and record")
    window = scoped.dialog("Confirm that it's you")
    alert = narrow.get_by_role("alert")
    expect(window.or_(alert).first).to_be_visible()
    if window.is_visible():
        confirm("sam", scoped)
    expect(alert).to_contain_text("your staff rights don't cover it")
    expect(narrow).not_to_contain_text("Only for followers")
    appoint("{read_audit}", "{instance}")
    tab.goto(FEDIS + CASES)
    at(tab, CASES, "Moderation")
    expect(tab.get_by_role("main")).to_contain_text("isn't appointed as staff")

    # In German at the width of a phone, with a login of this minute
    world.sql(f"""UPDATE fedis.browser_sessions SET authenticated_at=now() WHERE user_id=
        (SELECT id FROM fedis.users WHERE email='{world.people["jo"].email}')""")
    second.set_viewport_size({"width": 390, "height": 844})
    second.evaluate("localStorage.setItem('fedis-language', 'de')")
    second.goto(FEDIS + CASES)
    at(second, CASES, "Moderation")
    expect(rows(second)).to_have_count(3)
    inspect(second)
    rows(second).filter(has_text="case 2").get_by_role("link").click()
    at(second, f"{CASES}/{cases[2]}", "Fall zu @sam")
    expect(second.locator("#list")).to_be_hidden()
    expect(beside).to_contain_text("Jemand anderes hat diesen Fall übernommen.")
    inspect(second)
    beside.get_by_role("button", name="Fall abschließen").click()
    other.said("Fall abgeschlossen.")
    expect(beside.get_by_role("heading", level=1)).to_have_text(
        "Fall zu @a1ex@peer.test"
    )
    inspect(second)
    beside.get_by_role("link", name="Alle wartenden Fälle").click()
    at(second, CASES, "Moderation")
    expect(rows(second)).to_have_count(2)

    for name in ("alex", "jo", "sam"):
        assert it.recorded(name), name
    it.guest.close()


# What staff choose, the button that takes it and what the page then says
VERDICTS = {
    "none": ("Warn", "Warn", "@{} warned."),
    "mark_as_sensitive": (
        *("Cover media in posts", "Cover media", "Media in 1 post covered."),
    ),
    "delete": ("Remove posts", "Remove post", "Post removed."),
    "sensitive": ("Cover all media", "Cover all media", "All media of @{} covered."),
    "silence": ("Limit", "Limit", "@{} limited."),
    "suspend": ("Suspend", "Suspend", "@{} suspended."),
    "disable": ("Freeze a login", "Freeze login", "Login frozen."),
}


def begin_with_decisions(world, browser):
    """Everything to decide about cases and to see what that does"""
    it = begin_with_cases(world, browser)

    def choose(case, kind):
        """Select a decision and return its button."""
        radio, button, _ = VERDICTS[kind]
        case.get_by_role("radio", name=radio, exact=True).press("Space")
        expect(case.get_by_role("radio", name=radio, exact=True)).to_be_checked()
        return case.get_by_role("button", name=button + " and close case")

    def told(kind, name, last=True):
        return VERDICTS[kind][2].format(name) + (
            " Case closed. No other case is waiting for you."
            if last
            else " Case closed."
        )

    def made(case):
        """Every decision that belongs to a case, with its audit events"""
        found = json.loads(
            world.sql(f"""SELECT coalesce(json_agg(json_build_array(d.action,d.post,d.reason,(
                    SELECT count(*) FROM fedis.audit_events e WHERE e.case_id={case}
                        AND e.action IN ('account_action','post_action')
                        AND e.new_state->>'decision'=d.id::text)) ORDER BY d.id),'[]')
                FROM (SELECT id,action,NULL AS post,reason,report_id FROM fedis.account_decisions
                    UNION ALL SELECT id,'disable',NULL,reason,report_id FROM fedis.login_freezes
                    UNION ALL SELECT id,action,post_id::text,reason,report_id
                        FROM fedis.post_decisions) d WHERE d.report_id={case}""")
        )
        assert all(events == 1 for *_, events in found), found
        return [tuple(one[:3]) for one in found]

    def closed(case):
        return world.sql(
            f"SELECT resolved_at IS NOT NULL FROM fedis.reports WHERE id={case}"
        )

    it.choose, it.told_about, it.made, it.is_closed = choose, told, made, closed
    return it


def judge(world, browser, names=("sam", "team", "a1ex@peer.test")):
    """Take every decision about a local, a shared and a remote profile. Compare what
    the page has announced with what the owner, a follower and a visitor can do."""
    it = begin_with_decisions(world, browser)
    page, detail = it.page, it.page.locator("#detail")
    remote = "a1ex@peer.test"
    world.sql(f"""INSERT INTO fedis.local_follows(follower,followed,active) VALUES
        ({it.ids["alex"]},{it.ids["sam"]},true),({it.ids["alex"]},{it.ids["team"]},true),
        ({it.ids["alex"]},{it.ids["a1ex"]},true)""")
    people = {}
    for name in ("alex", "sam", "jo"):
        people[name], _ = elsewhere(world, browser, name)

    def enter(name, profile):
        """A new bearer, as an app or a page gets one"""
        tab = people[name]
        return tab, act(tab, membership(act(tab), profile))["access_token"]

    def ask(viewer, path):
        tab, bearer = viewer
        headers = {"Authorization": "Bearer " + bearer} if bearer else {}
        return tab.evaluate(CALL, ["GET", "/api/v1" + path, None, headers])

    def publish(name, text):
        """A post with a picture"""
        if name == remote:
            number = world.sql("SELECT max(id)+1 FROM fedis.posts WHERE id<100000")
            world.sql(f"""INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
                    received_at,audience,content_html)
                VALUES ({number},{it.ids["a1ex"]},'https://peer.test/notes/{number}',
                    'https://peer.test/@a1ex/{number}',now(),now(),'public','<p>{text}</p>');
                INSERT INTO fedis.remote_documents VALUES ({number},1,'[{{"name":"A bell"}}]')""")
            return number
        tab, bearer = owners[name]
        file = upload(tab, bearer, png(40, 30, (90, 120, 160)), "image/png")
        body = {"status": text, "visibility": "public", "media_ids": [file]}
        return call(tab, "POST", "/api/v1/statuses", body, bearer=bearer)["id"]

    owners = {"sam": enter("sam", "sam"), "team": enter("jo", "team")}
    visitor = (it.guest, None)
    follower = enter("alex", "alex")
    it.enter(page, "alex", "@alex")
    for name in names:
        login = {"sam": "sam", "team": "jo"}.get(name)
        key = "a1ex" if name == remote else name
        for kind in VERDICTS:
            local = name != remote
            text = f"{kind} about {key}"
            post = publish(name, text)
            case = it.file(key, text, (post,), category="violation", rules=(1,))
            page.goto(f"{FEDIS}{CASES}/{case}")
            case_of(page, case, name)
            radios = detail.get_by_role("radio", name=VERDICTS[kind][0], exact=True)
            expect(
                detail.get_by_role("radio", name="Limit", exact=True)
            ).to_be_visible()
            if not local and kind in ("none", "disable"):
                expect(radios).to_have_count(0)
                press(detail, "Close case")
                it.said("Case closed. No other case is waiting for you.")
                assert it.made(case) == []
                continue
            button = it.choose(detail, kind)
            expect(detail).to_contain_text(
                "learns neither who decided nor who reported this."
                if kind == "disable"
                else "They learn neither who decided nor who reported this."
                if local
                else "Nobody is notified, neither the profile nor its server."
            )
            if kind == "disable":
                logins = detail.get_by_role("group", name="Which login")
                if name == "team":
                    # Nobody is chosen as long as there are several.
                    expect(logins.get_by_role("radio", checked=True)).to_have_count(0)
                    logins.get_by_role("radio", name="Owner").press("Space")
                expect(logins.get_by_role("radio", name="Owner")).to_be_checked()
                expect(detail).to_contain_text("This login acts for one profile:")
                expect(detail.get_by_role("listitem").last).to_have_text("@" + name)
            detail.get_by_label("Private note").fill("Why " + text)
            # Selecting something has not decided anything.
            assert it.made(case) == []
            button.press("Enter")
            it.said(it.told_about(kind, name))
            subject = post if kind in ("mark_as_sensitive", "delete") else None
            assert it.made(case) == [(kind, subject, "Why " + text)], it.made(case)
            assert it.is_closed(case) == "t"

            # The same post and profile for everybody whom the page has named
            seen = {}
            for who, viewer in {
                "owner": owners.get(name),
                "follower": follower,
                "visitor": visitor,
            }.items():
                if not viewer:
                    continue
                code, status = ask(viewer, f"/statuses/{post}")
                _, profile = ask(viewer, f"/accounts/{it.ids[key]}")
                _, public = ask(viewer, "/timelines/public?limit=40")
                listed = code == 200 and any(one["id"] == post for one in public)
                seen[who] = (
                    *(code, code == 200 and status["sensitive"], listed),
                    bool(isinstance(profile, dict) and profile.get("limited")),
                )
            open_, hidden = (200, False, True, False), (404, False, False, False)
            covered, gone = (200, True, True, False), (401, False, False, False)
            expected = {
                "none": (open_, open_, open_),
                "mark_as_sensitive": (covered, covered, covered),
                "delete": (hidden, hidden, hidden),
                "sensitive": (covered, covered, covered),
                "silence": (
                    (*open_[:3], True),
                    (*open_[:3], True),
                    (200, False, False, True),
                ),
                "suspend": (gone, hidden, hidden),
                "disable": (gone, open_, open_),
            }[kind]
            wanted = dict(zip(("owner", "follower", "visitor"), expected, strict=True))
            if not local:
                del wanted["owner"]
            assert seen == wanted, (name, kind, seen)
            # Whoever can appeal has the notice. Remote profiles get none.
            notified = world.sql(f"""SELECT coalesce(string_agg(split_part(u.email,'@',1),',' ORDER BY u.id),'')
                FROM fedis.appeals a JOIN fedis.decision_inbox i USING (decision)
                JOIN fedis.users u ON u.id=i.user_id WHERE a.report_id={case}""")
            assert notified == ({"sam": "sam", "team": "jo"}.get(name, "")), notified

            # Lift it again, so the next decision stands alone.
            world.sql("""UPDATE fedis.account_decisions SET reversed_at=now(),reversed_by=actor_id
                    WHERE reversed_at IS NULL;
                UPDATE fedis.login_freezes SET ended_at=now(),ended_by=actor_id WHERE ended_at IS NULL;
                UPDATE fedis.users SET state='active' WHERE state='disabled'""")
            if kind == "suspend" and local:
                owners[name] = enter(login, name)

    # All of them are listed, with the notes and those of other cases behind a link.
    # The two about posts still hold.
    count = 5 if name == remote else 7
    page.goto(f"{FEDIS}{CASES}/{case}")
    case_of(page, case, name)
    history = detail.get_by_role("region", name="Earlier decisions")
    entries = history.get_by_role("listitem")
    if count > 5:
        expect(entries).to_have_count(6 if kind == "disable" else 5)
        press(detail, "Show all 7 decisions")
        expect(entries.nth(6)).to_be_focused()
    expect(entries).to_have_count(count)
    suspended = entries.filter(has_text="Why suspend about")
    for text in ("Suspended", "by you", "lifted"):
        expect(suspended).to_contain_text(text)
    inspect(page)
    link = suspended.get_by_role("link", name="Open that case")
    if name == remote:
        link.press("Enter")
        case_of(page, int(case) - 1, name)
        expect(suspended).to_contain_text("in this case")
    it.guest.close()


def judge_together(world, browser):
    """Lost answers, a failure after the decision, a colleague at the same case, a
    login with several profiles and staff who may not decide about all of them."""
    it = begin_with_decisions(world, browser)
    page, detail = it.page, it.page.locator("#detail")
    alert = detail.get_by_role("alert")
    posts = [it.write(text) for text in ("First post", "Second post")]
    secret = it.write("Only for followers", "private")
    numbers = [it.file("sam", f"case {n}", (*posts, secret), 20 - n) for n in range(7)]
    it.enter(page, "alex", "@alex")

    def open_case(tab, number, name="sam"):
        tab.goto(f"{FEDIS}{CASES}/{number}")
        case = case_of(tab, number, name)
        expect(case.get_by_role("radio", name="Only close the case")).to_be_visible()
        return case

    # Twice at once is once, and the next case opens.
    open_case(page, numbers[0])
    inspect(page)
    button = it.choose(detail, "silence")
    expect(detail).to_contain_text("Followers keep seeing it.")
    inspect(page)
    button.dblclick()
    it.said(it.told_about("silence", "sam", last=False))
    assert it.made(numbers[0]) == [("silence", None, "")]
    case_of(page, numbers[1], "sam")
    expect(detail).to_contain_text("This profile is limited.")
    expect(detail).to_contain_text("Limited")

    # The answer to a second one gets lost. The profile is limited already.
    button = it.choose(detail, "silence")
    expect(detail).to_contain_text("it lasts until both have been lifted")
    detail.get_by_label("Private note").fill("</p><b>Again</b> \u202egnihtemos")
    path = f"**/api/v1/admin/accounts/{it.ids['sam']}/action"

    def lose(route):
        route.fetch()
        route.abort()

    page.route(path, lose)
    button.press("Enter")
    expect(alert).to_have_text(
        "Fedis hasn't confirmed this decision. Try again. It counts only once."
    )
    assert len(it.made(numbers[1])) == 1
    inspect(page)
    page.unroute(path)
    button.press("Enter")
    it.said(it.told_about("silence", "sam", last=False))
    note = "</p><b>Again</b> \u202egnihtemos"
    assert it.made(numbers[1]) == [("silence", None, note)]

    # Closing fails after the decision. The case stays open and says what counts.
    case_of(page, numbers[2], "sam")
    expect(detail).to_contain_text("</p><b>Again</b>")
    button = it.choose(detail, "sensitive")
    path = f"**/api/v1/admin/reports/{numbers[2]}/resolve"
    page.route(path, lambda route: route.fulfill(status=503))
    button.press("Enter")
    expect(alert).to_contain_text(
        "All media of @sam covered. The case is still open. Fedis isn't answering."
    )
    expect(detail.get_by_role("radio", name="Only close the case")).to_be_checked()
    expect(detail.get_by_role("region", name="Earlier decisions")).to_contain_text(
        "All media covered"
    )
    assert it.is_closed(numbers[2]) == "f"
    inspect(page)
    page.unroute(path)
    press(detail, "Close case")
    it.said("Case closed.")
    assert it.made(numbers[2]) == [("sensitive", None, "")]

    # Two of three posts, and only one of them goes through at first.
    case_of(page, numbers[3], "sam")
    button = detail.get_by_role("button", name="Remove posts and close case")
    it.choose(detail, "delete")
    expect(detail.get_by_role("checkbox")).to_have_count(3)
    button.press("Enter")
    expect(alert).to_have_text("Choose at least one post first.")
    detail.get_by_role("checkbox", name="Post 1").press("Space")
    detail.get_by_role("checkbox", name="Post 2: Second post").press("Space")
    path = f"**/api/v1/admin/statuses/{posts[1]}/action"
    page.route(path, lambda route: route.fulfill(status=404))
    press(detail, "Remove 2 posts and close case")
    expect(alert).to_contain_text("Post removed. The case is still open.")
    assert it.is_closed(numbers[3]) == "f"
    expect(detail).to_contain_text("Staff have removed this post.")
    expect(detail.get_by_role("checkbox")).to_have_count(2)
    inspect(page)
    page.unroute(path)
    press(detail, "Remove post and close case")
    it.said("Post removed. Case closed.")
    made = it.made(numbers[3])
    assert sorted(made) == [("delete", one, "") for one in sorted(posts)], made

    # Jo decides first and closes. Alex keeps the note and learns what has happened.
    other = begin_with_access(world, browser, "jo")
    beside = other.page.locator("#detail")
    it.enter(other.page, "jo")
    for tab in (page, other.page):
        open_case(tab, numbers[4])
    button = it.choose(detail, "suspend")
    detail.get_by_label("Private note").fill("My own reasons")
    it.choose(beside, "silence").press("Enter")
    other.said(it.told_about("silence", "sam", last=False))
    button.press("Enter")
    changed = "Nothing was decided. This case or this profile has changed since you read it. Check it and go on."
    expect(alert).to_have_text(changed)
    line = detail.get_by_role("status")
    expect(line).to_contain_text("by a colleague")
    expect(line).to_be_focused()
    history = detail.get_by_role("region", name="Earlier decisions")
    expect(history.get_by_role("listitem").first).to_contain_text("by a colleague")
    inspect(page)
    press(detail, "Reopen")
    expect(detail.get_by_label("Private note")).to_have_value("My own reasons")
    expect(detail.get_by_role("radio", name="Suspend")).to_be_checked()
    assert it.made(numbers[4]) == [("silence", None, "")]

    # Both decide at the same moment. One of them counts.
    for tab in (page, other.page):
        open_case(tab, numbers[5])
    held = []
    path = f"**/api/v1/admin/accounts/{it.ids['sam']}/action"
    for tab in (page, other.page):
        tab.route(path, held.append)
    it.choose(detail, "none").press("Enter")
    it.choose(beside, "none").press("Enter")
    admin.wait_for(lambda: page.wait_for_timeout(50) or len(held) == 2)
    for route in held:
        route.continue_()
    for tab in (page, other.page):
        tab.unroute(path)
    late = page.get_by_text(changed).or_(page.get_by_text("@sam warned."))
    expect(late).to_be_visible()
    expect(
        other.page.get_by_text(changed).or_(other.page.get_by_text("@sam warned."))
    ).to_be_visible()
    assert it.made(numbers[5]) == [("none", None, "")]
    world.sql("""UPDATE fedis.account_decisions SET reversed_at=now(),reversed_by=actor_id
        WHERE reversed_at IS NULL""")

    # The queue learns of a newer change before the own answer is there.
    page.clock.install()
    page.goto(FEDIS + CASES)
    it.rows(page).last.get_by_role("link").press("Enter")
    case_of(page, numbers[6], "sam")
    expect(detail.get_by_role("radio", name="Limit", exact=True)).to_be_visible()
    page.clock.fast_forward(55_000)
    waiting = []
    page.route(path, waiting.append)
    it.choose(detail, "silence").press("Enter")
    admin.wait_for(lambda: page.wait_for_timeout(50) or waiting)
    answer = waiting[0].fetch()
    world.sql(f"UPDATE fedis.reports SET revision=revision+1 WHERE id={numbers[6]}")
    with page.expect_response(lambda one: "/admin/reports?min_id" in one.url):
        page.clock.fast_forward(10_000)
    waiting[0].fulfill(response=answer)
    page.unroute(path)
    expect(alert).to_have_text(
        "@sam limited. The case is still open. Someone else changed this case. This is its current state."
    )
    assert it.is_closed(numbers[6]) == "f"
    press(detail, "Close case")
    # The one that was opened again still waits.
    it.said("Case closed.")
    assert it.made(numbers[6]) == [("silence", None, "")]
    it.guest.close()


def judge_within_rights(world, browser):
    """A login with several profiles, staff who may not decide about all of them and
    the same page in German on a phone."""
    it = begin_with_decisions(world, browser)
    page = it.page
    secret = it.write("Only for followers", "private")
    number = it.file("sam", "about Sam", (secret,), 2)
    it.enter(page, "alex", "@alex")

    def open_case(tab, number, name="sam"):
        tab.goto(f"{FEDIS}{CASES}/{number}")
        case = case_of(tab, number, name)
        expect(case.get_by_role("radio", name="Only close the case")).to_be_visible()

    # Alex's own login acts for two profiles. Sam may decide about only one of them.
    team = it.file("team", "about the team", (), 1)

    def appoint(actions, *targets):
        world.sql(f"""SELECT fedis.set_staff(m.user_id,m.id,
                (SELECT array_agg(a) FROM unnest('{{{actions}}}'::text[]) a, unnest(ARRAY{list(targets)}::text[]) t),
                (SELECT array_agg(t) FROM unnest('{{{actions}}}'::text[]) a, unnest(ARRAY{list(targets)}::text[]) t))
            FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
            WHERE u.email='sam@one.test';
            -- Another appointment asks for another login.
            UPDATE fedis.browser_sessions SET authenticated_at=now()
            WHERE user_id=(SELECT id FROM fedis.users WHERE email='sam@one.test')""")

    scoped = begin_with_access(world, browser, "sam")
    tab, narrow = scoped.page, scoped.page.locator("#detail")
    appoint("read_report,resolve_report,moderate_account", it.ids["team"])
    it.enter(tab, "sam")
    open_case(tab, team, "team")
    it.choose(narrow, "disable")
    logins = narrow.get_by_role("group", name="Which login")
    expect(logins.get_by_role("radio")).to_have_count(2)
    press(narrow, "Freeze login and close case")
    expect(narrow.get_by_role("alert")).to_contain_text("Choose a login first")
    logins.get_by_role("radio", name="Editor").press("Space")
    refusal = "Your staff rights don't cover every profile of this login, so you can't freeze it."
    expect(narrow.get_by_text(refusal)).to_be_visible()
    inspect(tab)
    assert it.made(team) == []
    # Whoever returns to that choice learns the same again.
    it.choose(narrow, "silence")
    expect(narrow.get_by_text(refusal)).to_have_count(0)
    it.choose(narrow, "disable")
    expect(narrow.get_by_text(refusal)).to_be_visible()
    # A warning needs a right of its own.
    it.choose(narrow, "none").press("Enter")
    expect(narrow.get_by_role("alert")).to_contain_text("Nothing was decided.")
    assert it.made(team) == []
    # Whoever may judge only posts is told so.
    appoint("read_report,resolve_report,moderate_post", it.ids["team"])
    open_case(tab, team, "team")
    expect(narrow).to_contain_text("cover no decision about the profile itself")
    expect(narrow.get_by_role("radio", name="Limit", exact=True)).to_have_count(0)

    # With both rights the list names both profiles. It grows before the second press.
    appoint(
        "read_report,resolve_report,moderate_account",
        it.ids["team"],
        it.ids["alex"],
        it.ids["sam"],
    )
    open_case(tab, team, "team")
    button = it.choose(narrow, "disable")
    logins.get_by_role("radio", name="Editor").press("Space")
    expect(narrow).to_contain_text(
        "This login acts for 2 profiles and ends for all of them:"
    )
    for name in ("@alex", "@team"):
        expect(narrow.get_by_role("listitem").filter(has_text=name)).to_be_visible()
    inspect(tab)
    world.sql(f"""INSERT INTO fedis.account_memberships(account_id,user_id,role)
        SELECT {it.ids["sam"]},id,'editor' FROM fedis.users WHERE email='alex@one.test'""")
    button.press("Enter")
    expect(narrow.get_by_role("alert")).to_contain_text(
        "This login acts for other profiles now."
    )
    expect(narrow).to_contain_text(
        "This login acts for 3 profiles and ends for all of them:"
    )
    assert it.made(team) == []
    button.press("Enter")
    scoped.said(it.told_about("disable", "team", last=False))
    assert it.made(team) == [("disable", None, "")]
    # Alex was signed out by that, also as staff.
    assert (
        world.sql("SELECT state FROM fedis.users WHERE email='alex@one.test'")
        == "disabled"
    )
    page.goto(f"{FEDIS}{CASES}/{number}")
    expect(page.get_by_role("heading", name="Sign in")).to_be_visible()

    # In German at the width of a phone, by the colleague who is left
    other = begin_with_access(world, browser, "jo")
    phone, beside = other.page, other.page.locator("#detail")
    it.enter(phone, "jo")
    phone.set_viewport_size({"width": 390, "height": 844})
    phone.evaluate("localStorage.setItem('fedis-language', 'de')")
    phone.goto(f"{FEDIS}{CASES}/{team}")
    expect(beside).to_contain_text("Eine Anmeldung dieses Profils ist eingefroren.")
    phone.goto(f"{FEDIS}{CASES}/{number}")
    beside.get_by_role("radio", name="Beiträge entfernen").press("Space")
    expect(beside).to_contain_text("Niemand kann den Beitrag mehr lesen.")
    # There is only one, so it is chosen.
    expect(beside.get_by_role("checkbox")).to_be_checked()
    inspect(phone)
    press(beside, "Beitrag entfernen und Fall abschließen")
    other.said(
        "Beitrag entfernt. Fall abgeschlossen. Kein anderer Fall wartet auf dich."
    )
    assert it.made(number) == [("delete", secret, "")]
    it.guest.close()


PEOPLE = "/admin/accounts"


def begin_with_judging(world, browser):
    """Everything to find people as staff, to judge them and to lift that again"""
    it = begin_with_cases(world, browser)

    def visit(tab, name=None, query=""):
        """Open the list, or one profile, and return its half of the page."""
        path = PEOPLE + (f"/{it.ids[name.partition('@')[0]]}" if name else query)
        tab.goto(FEDIS + path)
        at(tab, path, f"@{name}" if name else "Moderation")
        half = tab.locator("#detail" if name else "#list")
        if name:
            expect(
                half.get_by_role("heading", name="Decisions in force")
            ).to_be_visible()
        return half

    def region(half, name):
        return half.get_by_role("region", name=name, exact=True)

    def holding(half):
        return region(half, "Decisions in force").get_by_role("listitem")

    def decide(tab, half, kind, name, note=""):
        """Take a decision without a case."""
        choice, _, told = VERDICTS[kind]
        half.get_by_role("radio", name=choice, exact=True).press("Space")
        half.get_by_label("Private note").fill(note)
        press(half, choice)
        expect(notice_of(tab)).to_have_text(told.format(name))

    def ask(tab, entry):
        """Ask to lift a decision and return the question."""
        press(entry, "Lift")
        window = tab.get_by_role("dialog")
        expect(window).to_contain_text("Lift “")
        return window

    def decided(name):
        """Decisions about a profile itself, oldest first"""
        return json.loads(
            world.sql(f"""SELECT coalesce(json_agg(json_build_array(action,holds) ORDER BY id),'[]')
                FROM (SELECT id,action,reversed_at IS NULL AS holds,account_id FROM fedis.account_decisions
                    UNION ALL SELECT id,'disable',ended_at IS NULL,account_id FROM fedis.login_freezes) d
                WHERE account_id={it.ids[name]}""")
        )

    def access(name):
        """Sessions, grants and bearers of a person"""
        return world.sql(f"""SELECT (SELECT count(*) FROM fedis.browser_grants g WHERE g.user_id=u.id)
                +(SELECT count(*) FROM fedis.browser_sessions b WHERE b.user_id=u.id)
                +(SELECT count(*) FROM fedis.user_tokens t JOIN fedis.account_memberships m
                    ON m.id=t.membership_id WHERE m.user_id=u.id)
            FROM fedis.users u WHERE u.email='{name}@one.test'""")

    it.visit_people, it.region, it.holding, it.judge = visit, region, holding, decide
    it.lift, it.decided, it.access = ask, decided, access
    return it


def look_up(world, browser):
    """Find people, judge them without a case and lift one decision after the other."""
    it = begin_with_judging(world, browser)
    page, main, rows = it.page, it.main, it.rows
    lists, detail = page.locator("#list"), page.locator("#detail")
    more = detail.get_by_role("button", name="More", exact=True)
    entry = page.get_by_role("link", name="Show to staff")
    post = it.write("Sam writes something")

    # Nobody sees a way to that page before the login for staff work.
    page.goto(FEDIS)
    sign_in(page, world.people["alex"])
    main.get_by_role("button", name="@alex").click()
    at(page, "/", "Home")

    def look(shown):
        for path in ("/@sam", f"/@sam/{post}"):
            # A reload would end the login for staff work.
            page.evaluate("path => location.assign(path)", path)
            expect(detail.get_by_text("Sam writes something").first).to_be_visible()
            more.first.press("Enter")
            expect(page.get_by_role("button", name="Block @sam")).to_be_visible()
            expect(entry).to_have_count(1 if shown else 0)
            if not shown:
                page.keyboard.press("Escape")

    look(False)
    page.get_by_role("navigation", name="Main").get_by_role(
        "link", name="Moderation"
    ).press("Enter")
    at(page, CASES, "Moderation")
    expect(lists.get_by_role("status")).to_be_attached()
    look(True)
    entry.press("Enter")
    at(page, f"{PEOPLE}/{it.ids['sam']}", "@sam")
    expect(it.region(detail, "Decisions in force")).to_contain_text(
        "No decision restricts this profile."
    )
    expect(it.region(detail, "Logins")).to_contain_text("can sign in")
    expect(it.region(detail, "Cases")).to_contain_text("There are no cases")
    assert "sam@one.test" not in detail.inner_text()
    inspect(page)

    # Find them by handle, name, server and restriction.
    world.sql("""SELECT fedis.cache_actor('https://far.test/users/p'||n,'p'||n,'far.test',
        'https://far.test/users/p'||n||'#key','unused','https://far.test/inbox',NULL)
        FROM generate_series(1,45) n;
        UPDATE fedis.accounts SET display_name='Ann Bell <b>x</b>' WHERE username='p7'""")
    page.goto(FEDIS + CASES)
    lists.get_by_role("link", name="People", exact=True).press("Enter")
    at(page, PEOPLE, "Moderation")
    expect(rows(page)).to_have_count(40)
    press(lists, "Show more profiles")
    expect(rows(page).filter(has_text="@sam")).to_have_count(1)
    total = world.sql(
        "SELECT count(*) FROM fedis.accounts WHERE kind IN ('local','remote')"
    )
    expect(rows(page)).to_have_count(int(total))
    form = lists.get_by_role("search")
    field = form.get_by_label("Name or handle")

    def search(words, count, origin="Everywhere", server=None, restricted=False):
        field.fill(words)
        form.get_by_label("From").select_option(origin)
        if server is not None:
            form.get_by_label("Server", exact=True).fill(server)
        form.get_by_label("Only restricted profiles").set_checked(restricted)
        field.press("Enter")
        if server == "":
            expect(form.get_by_role("alert")).to_contain_text("Enter a server")
            expect(form.get_by_label("Server", exact=True)).to_be_focused()
            return
        expect(rows(page)).to_have_count(count)
        # The page that comes next begins with the same search.
        expect(field).to_have_value(words)

    search("bell", 1)
    expect(rows(page)).to_contain_text("Ann Bell <b>x</b>")
    expect(rows(page)).to_contain_text("@p7@far.test")
    search("p4", 7)
    search("@p7@far.test", 1)
    search("sam", 0, "Other servers")
    expect(lists.get_by_role("status")).to_contain_text("Nobody fits this search")
    search("sam", 1, "This server")
    search("", 0, "One server", "")
    search("", 2, "One server", "peer.test")
    search("", 0, restricted=True)
    inspect(page)

    # Two decisions of the same kind, one of them by Jo. The list learns of both.
    search("sam", 1)
    rows(page).get_by_role("link").press("Enter")
    at(page, f"{PEOPLE}/{it.ids['sam']}", "@sam")
    detail.get_by_role("radio", name="Limit", exact=True).press("Space")
    expect(detail).to_contain_text("They don't learn who decided.")
    it.judge(page, detail, "silence", "sam", "First <i>note</i>")
    expect(detail).to_contain_text("This profile is limited.")
    expect(rows(page)).to_contain_text("Limited")
    world.sql(f"""INSERT INTO fedis.account_decisions(account_id,actor_id,action,reason)
        SELECT {it.ids["sam"]},id,'silence','Second' FROM fedis.users WHERE email='jo@one.test'""")
    # Nobody decides past what a colleague has decided.
    detail.get_by_role("radio", name="Suspend", exact=True).press("Space")
    press(detail, "Suspend")
    expect(detail.get_by_role("alert")).to_contain_text("has changed since you read it")
    expect(it.holding(detail)).to_have_count(2)
    assert it.decided("sam") == [["silence", True]] * 2
    first = it.holding(detail).filter(has_text="First <i>note</i>")
    expect(first).to_contain_text("by you")
    window = it.lift(page, first)
    expect(window).to_contain_text("Another decision of the same kind stays in force")
    inspect(page)
    press(window, "Cancel")
    expect(first.get_by_role("button", name="Lift")).to_be_focused()
    assert it.decided("sam") == [["silence", True]] * 2
    press(it.lift(page, first), "Lift")
    it.told("Decision lifted. The restriction remains for another reason.")
    expect(
        it.region(detail, "Decisions in force").get_by_role("heading")
    ).to_be_focused()
    expect(detail).to_contain_text("This profile is limited.")
    expect(rows(page)).to_contain_text("Limited")
    assert it.decided("sam") == [["silence", False], ["silence", True]]
    expect(it.region(detail, "Lifted decisions and warnings")).to_contain_text("lifted")

    # Jo lifts the other one while Alex reads the question.
    second = it.holding(detail)
    expect(second).to_contain_text("by a colleague")
    window = it.lift(page, second)
    expect(window).to_contain_text("Search and public feeds show the profile again.")
    expect(window).to_contain_text("still need an answer")
    world.sql(
        "UPDATE fedis.account_decisions SET reversed_at=now(),reversed_by=actor_id WHERE reversed_at IS NULL"
    )
    press(window, "Lift")
    it.told("This decision had been lifted already.")
    expect(second).to_have_count(0)
    expect(detail).not_to_contain_text("This profile is limited.")
    expect(rows(page)).not_to_contain_text("Limited")
    assert (
        world.sql(
            "SELECT count(*) FROM fedis.audit_events WHERE action='reverse_action'"
        )
        == "1"
    )

    # An answer that gets lost counts once.
    lost = []

    def lose(route):
        lost.append(route.fetch())
        route.abort()

    page.route("**/action", lose)
    detail.get_by_role("radio", name="Cover all media").press("Space")
    press(detail, "Cover all media")
    expect(detail.get_by_role("alert")).to_contain_text("It counts only once.")
    page.unroute("**/action", lose)
    press(detail, "Cover all media")
    it.told("All media of @sam covered.")
    assert it.decided("sam")[2:] == [["sensitive", True]], it.decided("sam")
    page.route("**/action", lose)
    press(it.lift(page, it.holding(detail)), "Lift")
    expect(detail.get_by_role("alert")).to_contain_text("hasn't confirmed")
    page.unroute("**/action", lose)
    press(it.lift(page, it.holding(detail)), "Lift")
    it.told("This decision had been lifted already.")
    assert it.decided("sam")[2:] == [["sensitive", False]]

    # A lift counts, although the look after it fails.
    it.judge(page, detail, "sensitive", "sam")
    page.route("**/api/v1/admin/accounts/*", lambda route: route.abort())
    press(it.lift(page, it.holding(detail)), "Lift")
    it.told("Decision lifted.")
    expect(detail.get_by_role("alert")).to_contain_text("may be out of date")
    page.unroute("**/api/v1/admin/accounts/*")
    press(detail, "Try again")
    expect(detail.get_by_role("alert")).to_have_count(0)
    expect(detail).not_to_contain_text("All media of this profile are covered.")

    # A removed post returns, although its case has been deleted.
    case = it.file("sam", "about a post", (post,))
    act_on = call(
        *(page, "POST", f"/api/v1/admin/statuses/{post}/action"),
        {"type": "delete", "report_id": case},
        bearer=act_as_staff(page),
    )
    assert act_on["id"]
    detail = it.visit_people(page, "sam")
    removed = it.holding(detail)
    expect(removed).to_contain_text("Post removed")
    expect(it.region(detail, "Cases").get_by_role("link")).to_have_attribute(
        "href", f"{CASES}/{case}"
    )
    expect(removed.get_by_role("link", name="Open the post")).to_have_count(0)
    # The case leads to the same page.
    press_link(removed, "Open that case")
    case_of(page, case, "sam")
    press_link(detail, "Everything about this profile")
    at(page, f"{PEOPLE}/{it.ids['sam']}", "@sam")
    expect(removed).to_be_visible()
    world.sql(
        f"DELETE FROM fedis.report_posts WHERE report_id={case}; DELETE FROM fedis.reports WHERE id={case}"
    )
    detail = it.visit_people(page, "sam")
    expect(removed).to_contain_text("Its case is gone")
    expect(removed.get_by_role("link")).to_have_count(0)
    window = it.lift(page, removed)
    expect(window).to_contain_text("Copies on other servers don't come back.")
    press(window, "Lift")
    it.told("Decision lifted.")
    assert call(it.guest, "GET", f"/api/v1/statuses/{post}")["id"] == post
    press_link(detail, "Open the post")
    expect(page).to_have_url(f"{FEDIS}/@sam/{post}")
    expect(detail.get_by_text("Sam writes something")).to_be_visible()
    page.go_back()

    # The profile and its posts return after a suspension, apps and bearers do not.
    tab, _ = elsewhere(world, browser, "sam")
    bearer = act(tab, membership(act(tab), "sam"))["access_token"]
    asked = {"Authorization": "Bearer " + bearer}
    own = ["GET", "/api/v1/accounts/verify_credentials", None, asked]
    assert tab.evaluate(CALL, own)[0] == 200
    it.judge(page, detail, "suspend", "sam")
    expect(detail).to_contain_text("This profile is suspended.")
    expect(detail).not_to_contain_text("comes from a rule")
    assert (
        it.guest.evaluate(CALL, ["GET", f"/api/v1/statuses/{post}", None, {}])[0] == 404
    )
    window = it.lift(page, it.holding(detail))
    expect(window).to_contain_text("Members have to connect every app again.")
    press(window, "Lift")
    it.told("Decision lifted.")
    assert (
        it.guest.evaluate(CALL, ["GET", f"/api/v1/statuses/{post}", None, {}])[0] == 200
    )
    assert tab.evaluate(CALL, own)[0] == 401

    # Nobody is signed in again after a freeze.
    assert it.access("sam") != "0"
    detail.get_by_role("radio", name="Freeze a login").press("Space")
    expect(detail).to_contain_text("This login acts for one profile:")
    it.judge(page, detail, "disable", "sam")
    expect(it.region(detail, "Logins")).to_contain_text("frozen by staff")
    assert it.access("sam") == "0"
    window = it.lift(page, it.holding(detail))
    expect(window).to_contain_text("They stay signed out everywhere.")
    press(window, "Lift")
    it.told("Decision lifted.")
    expect(it.region(detail, "Logins")).to_contain_text("can sign in")
    assert it.access("sam") == "0"
    assert (
        world.sql("SELECT state FROM fedis.users WHERE email='sam@one.test'")
        == "active"
    )
    history = it.region(detail, "Lifted decisions and warnings")
    expect(history.get_by_role("listitem")).to_have_count(5)
    press(history, "Show all 7 decisions")
    expect(history.get_by_role("listitem").nth(5)).to_be_focused()
    inspect(page)

    # A restricted profile that is free again shows no other restriction.
    it.judge(page, detail, "silence", "sam")
    lists = it.visit_people(page, query="?restricted=1")
    expect(rows(page)).to_have_count(1)
    rows(page).get_by_role("link").press("Enter")
    press(it.lift(page, it.holding(detail)), "Lift")
    it.told("Decision lifted.")
    expect(rows(page)).to_contain_text("@sam")
    for text in ("Limited", "A login is frozen"):
        expect(rows(page)).not_to_contain_text(text)
    it.guest.close()


def manage_servers(world, browser):
    """Create overlapping rules, preview a suspension, recover a stale edit and lift it."""
    address = "/admin/domain_blocks"
    api = ADMIN + "/domain_blocks"
    parent = "xn--bcher-kva.test"
    child = "chat." + parent
    world.sql(f"""SELECT fedis.set_staff(m.user_id,m.id,ARRAY['manage_domain'],ARRAY['{parent}'])
        FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
        WHERE u.email='sam@one.test';
        SELECT fedis.cache_actor('https://{child}/users/reader','reader','{child}','key','pem',
            'https://{child}/inbox',NULL);
        INSERT INTO fedis.local_follows(follower, followed, active)
            SELECT here.id, peer.id, true FROM fedis.accounts here, fedis.account_ids peer
            WHERE here.kind='local' AND here.username IN ('alex','sam')
                AND peer.actor_uri='https://{child}/users/reader';""")
    page = new_context(world, browser).new_page()
    main = page.get_by_role("main")
    page.goto(FEDIS + address)
    sign_in(page, world.people["alex"])
    main.get_by_role("button", name="@alex").press("Enter")
    at(page, address, "Moderation")
    expect(main.get_by_role("link", name="Servers")).to_have_attribute(
        "aria-current", "page"
    )
    expect(main).to_contain_text("There are no server rules to show here.")

    press(main, "New server rule")
    expect(main.get_by_role("heading", name="New server rule")).to_be_focused()
    domain = main.get_by_label("Domain", exact=True)
    domain.fill("one.test")
    press(main, "Save rule")
    expect(domain).to_be_focused()
    expect(main).to_contain_text("This domain covers your own server.")
    domain.fill("BÜCHER.test")
    main.get_by_role("radio", name="Limit discovery").press("Space")
    main.get_by_label("Private comment").fill("Internal parent comment")
    main.get_by_label("Public comment").fill("Public parent comment")
    main.get_by_label("Refuse incoming reports").check()
    expect(main).to_contain_text(f"Stored as {parent}.")
    inspect(page)
    press(main, "Save rule")
    expect(notice_of(page)).to_have_text("Server rule saved.")
    expect(main.get_by_role("heading", name=parent, exact=True)).to_be_visible()
    press(main, "New server rule")
    domain.fill(child)
    main.get_by_label("Refuse media").check()
    press(main, "Save rule")
    expect(main.get_by_role("heading", name=child, exact=True)).to_be_visible()

    search = main.get_by_role("searchbox", name="Search server rules")
    search.fill("chat.bücher.test")
    search.press("Enter")
    preview = main.get_by_role("region", name=f"Rules that apply to {child}")
    expect(preview).to_contain_text(f"Level set by {parent}")
    expect(preview).to_contain_text(f"Media refused by {child}.")
    expect(preview).to_contain_text(f"Reports refused by {parent}.")
    press(preview, f"Edit rule for {parent}")
    expect(main.get_by_label("Private comment")).to_have_value(
        "Internal parent comment"
    )
    expect(main.get_by_label("Public comment")).to_have_value("Public parent comment")
    main.get_by_role("radio", name="Suspend").press("Space")
    press(main, "Save changes")
    confirmation = page.get_by_role("dialog", name=f"Suspend {parent}?")
    expect(confirmation).to_contain_text("2 active follows from local accounts")
    expect(confirmation).to_contain_text(
        "Federation with this server and its subdomains stops."
    )
    press(confirmation, "Cancel")
    expect(preview).to_contain_text("Limit discovery")
    press(main, "Save changes")
    press(confirmation, "Suspend")
    expect(preview).to_contain_text("Suspend")

    scoped = new_context(world, browser).new_page()
    scoped.goto(FEDIS + "/admin")
    sign_in(scoped, world.people["sam"])
    at(scoped, "/admin", "Moderation")
    places = scoped.get_by_role("navigation", name="Parts of the workspace")
    expect(places.get_by_role("link")).to_have_text(["Servers"])
    scoped.get_by_role("searchbox", name="Search server rules").fill(child)
    scoped.get_by_role("searchbox", name="Search server rules").press("Enter")
    limited = scoped.get_by_role("region", name=f"Rules that apply to {child}")
    expect(limited).to_contain_text(f"Level set by {parent}")
    expect(limited).to_contain_text("This preview shows rules within your grants.")
    expect(limited).not_to_contain_text("Media refused by")

    press(main, f"Edit rule for {child}")
    written = main.get_by_label("Private comment")
    written.fill("Unsent text")
    bearer = act_as_staff(page)
    rule = call(page, "GET", f"{api}?q={child}", bearer=bearer)[0]
    changed = call(
        page,
        "PUT",
        f"{api}/{rule['id']}",
        {"public_comment": "From a colleague"},
        bearer=bearer,
    )
    assert changed["revision"] == rule["revision"] + 1
    press(main, "Save changes")
    expect(main.get_by_role("alert")).to_contain_text("Your draft is still here.")
    expect(written).to_have_value("Unsent text")
    press(main, "Discard draft and reopen rule")
    expect(main.get_by_label("Public comment")).to_have_value("From a colleague")
    press(main, "Cancel")

    press(preview, f"Edit rule for {parent}")
    press(main, "Lift rule")
    lifting = page.get_by_role("dialog", name=f"Lift the rule for {parent}?")
    expect(lifting).to_contain_text("Already rejected deliveries and reports are lost.")
    expect(lifting).to_contain_text("Evicted images need to be fetched again.")
    press(lifting, "Lift rule")
    expect(preview).to_contain_text(f"Level set by {child}")
    expect(notice_of(page)).to_have_text("Server rule lifted.")

    world.sql("""INSERT INTO fedis.domain_rules(domain,severity,created_by,reject_media,reject_reports,
        obfuscate,private_comment,public_comment)
        SELECT 'peer-'||n||'.test','noop',1,false,false,false,'','' FROM generate_series(1,41) n;""")
    press(main, "Clear search")
    rows = main.get_by_role("listitem")
    expect(rows).to_have_count(40)
    press(main, "More server rules")
    expect(rows).to_have_count(42)

    scoped.evaluate("localStorage.setItem('fedis-language', 'de')")
    scoped.set_viewport_size({"width": 390, "height": 844})
    scoped.reload()
    expect(scoped.get_by_role("heading", name="Serverregeln")).to_be_visible()
    press(scoped.get_by_role("main"), "Neue Serverregel")
    expect(
        scoped.get_by_role("radio", name="Sichtbarkeit einschränken")
    ).to_be_visible()
    inspect(scoped)


def press_link(half, name):
    half.get_by_role("link", name=name, exact=True).press("Enter")


def act_as_staff(tab):
    """A staff bearer of its own, as the page gets one"""
    elevate = {"action": "elevate", "membership": membership(act(tab), "alex")}
    return hide(call(tab, "POST", "/browser", elevate, form=True)["access_token"])


def look_up_within_rights(world, browser):
    """Staff who judge only one profile, a rule for a server, a member without any
    rights and the same place in German on a phone."""
    it = begin_with_judging(world, browser)
    world.sql(f"""SELECT fedis.set_staff(m.user_id,m.id,'{{moderate_account}}','{{{it.ids["team"]}}}')
        FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
        WHERE u.email='sam@one.test'""")
    scoped = begin_with_access(world, browser, "sam")
    tab, detail = scoped.page, scoped.page.locator("#detail")
    tab.goto(FEDIS + "/admin")
    sign_in(tab, world.people["sam"])
    at(tab, "/admin", "Moderation")
    places = tab.get_by_role("navigation", name="Parts of the workspace")
    expect(places.get_by_role("link")).to_have_text(["People"])
    expect(it.rows(tab)).to_have_count(1)
    expect(it.rows(tab)).to_contain_text("@team")
    tab.goto(f"{FEDIS}{PEOPLE}/{it.ids['alex']}")
    expect(detail).to_contain_text("or your staff rights don't cover it.")
    assert "@alex" not in detail.inner_text()

    # Alex writes for the team as well. Sam sees the freeze and cannot end it.
    freeze = world.sql(f"""WITH f AS (INSERT INTO fedis.login_freezes(actor_id,user_id,account_id,profiles,reason)
            SELECT j.id,a.id,{it.ids["team"]},ARRAY[{it.ids["alex"]},{it.ids["team"]}]::bigint[],'' FROM fedis.users j, fedis.users a
            WHERE j.email='jo@one.test' AND a.email='alex@one.test' RETURNING id,user_id),
        d AS (SELECT fedis.disable_user(user_id) FROM f) SELECT id FROM f, d""")
    assert freeze
    world.sql("UPDATE fedis.login_freezes SET ended_at=NULL,ended_by=NULL")
    detail = it.visit_people(tab, "team")
    expect(it.region(detail, "Cases")).to_contain_text(
        "Your staff rights don't cover cases."
    )
    expect(detail).to_contain_text("A login of this profile is frozen.")
    press(it.lift(tab, it.holding(detail)), "Lift")
    expect(detail.get_by_role("alert")).to_contain_text("Nothing was lifted.")
    expect(detail).not_to_contain_text("through another profile")
    assert it.decided("team") == [["disable", True]]
    # A warning needs a right of its own.
    detail.get_by_role("radio", name="Warn", exact=True).press("Space")
    expect(detail).to_contain_text("The owners receive a notice without a reason.")
    press(detail, "Warn")
    expect(detail.get_by_role("alert")).to_contain_text("Nothing was decided.")
    it.judge(tab, detail, "silence", "team")
    assert it.decided("team") == [["disable", True], ["silence", True]]
    inspect(tab)

    # Without the appointment the same page says no more than to any other member.
    world.sql(
        """SELECT fedis.set_staff(id,NULL,'{}','{}') FROM fedis.users WHERE email='sam@one.test'"""
    )
    tab.goto(f"{FEDIS}{PEOPLE}/{it.ids['team']}")
    expect(tab.get_by_role("main")).to_contain_text(
        "isn't appointed as staff for this page."
    )
    expect(tab.get_by_role("link", name="Moderation")).to_have_count(0)
    tab.goto(FEDIS + "/@team")
    tab.get_by_role("button", name="More", exact=True).first.press("Enter")
    expect(tab.get_by_role("button", name="Block @team")).to_be_visible()
    expect(tab.get_by_role("link", name="Show to staff")).to_have_count(0)

    # Jo works in German on a phone. A rule limits everybody on the other server.
    world.sql("""INSERT INTO fedis.domain_rules(domain,created_by,severity,reject_media,reject_reports,
        obfuscate,private_comment,public_comment) SELECT 'peer.test',id,'silence',false,false,false,'',''
        FROM fedis.users WHERE email='jo@one.test'""")
    other = begin_with_access(world, browser, "jo")
    phone = other.page
    phone.set_viewport_size({"width": 390, "height": 844})
    it.enter(phone, "jo")
    phone.evaluate("localStorage.setItem('fedis-language', 'de')")
    phone.goto(f"{FEDIS}{PEOPLE}?restricted=1")
    expect(it.rows(phone)).to_have_count(4)
    expect(it.rows(phone).filter(has_text="@a1ex@peer.test")).to_contain_text(
        "Eingeschränkt"
    )
    expect(it.rows(phone).filter(has_text="@alex")).to_contain_text(
        "Niemand kann sich anmelden"
    )
    inspect(phone)
    it.rows(phone).filter(has_text="@a1ex@peer.test").get_by_role("link").click()
    beside = phone.locator("#detail")
    expect(beside).to_contain_text("Das kommt von einer Regel für seinen Server")
    phone.go_back()
    it.rows(phone).filter(has_text="@alex").get_by_role("link").click()
    expect(beside).to_contain_text("über ein anderes Profil dieser Person")
    phone.go_back()
    it.rows(phone).filter(has_text="@a1ex@peer.test").get_by_role("link").click()
    expect(beside).to_contain_text("Das kommt von einer Regel für seinen Server")
    expect(beside.get_by_role("radio", name="Eine Anmeldung einfrieren")).to_have_count(
        0
    )
    beside.get_by_role("radio", name="Einschränken").press("Space")
    press(beside, "Einschränken")
    other.said("@a1ex@peer.test eingeschränkt.")
    press(beside, "Aufheben")
    window = phone.get_by_role("dialog")
    expect(window).to_contain_text(
        "Eine Regel für peer.test oder eine Sperre dort gilt weiter."
    )
    inspect(phone)
    press(window, "Aufheben")
    other.said(
        "Entscheidung aufgehoben. Die Einschränkung bleibt aus einem anderen Grund."
    )
    beside.get_by_role("link", name="Alle Profile").click()
    at(phone, PEOPLE + "?restricted=1", "Moderation")
    expect(it.rows(phone)).to_have_count(4)
    it.guest.close()


APPEALS = "/admin/appeals"
# What the question before an approval names for each kind of decision
RETURNS = {
    "none": "The warning no longer counts. It restricted nothing.",
    "mark_as_sensitive": "unless the author has covered them.",
    "delete": "Copies on other servers don't come back.",
    "sensitive": "Other servers keep covering the media",
    "silence": "Search and public feeds show the profile again.",
    "suspend": "Connected apps, their notifications and open invitations don't come back.",
    "disable": "They stay signed out everywhere.",
}


def begin_with_appeals(world, browser):
    """Everything to decide something, to appeal and to answer that"""
    it = begin_with_cases(world, browser)
    # Each proof is the name. A real one arrives by mail.
    world.sql("""INSERT INTO fedis.appeal_keys SELECT id,sha256(split_part(email,'@',1)::bytea),
        now()+interval '1 day' FROM fedis.users""")
    it.logins = {
        name: world.sql(f"SELECT id FROM fedis.users WHERE email='{name}@one.test'")
        for name in ("alex", "sam", "jo")
    }
    seen = []

    def follow(tab):
        """Remember every answer about appeals."""

        def note(response):
            path = urlsplit(response.url).path
            if path.startswith("/api/v1/admin/appeals") and response.ok:
                body = json.loads(response.request.post_data or "{}")
                seen.append([body.get("action", "list_appeals"), path.split("/")[5:]])

        tab.on("response", note)

    def recorded(name):
        """Expect one audit event for each answer that this person has seen."""
        found = json.loads(
            world.sql(f"""SELECT coalesce(json_agg(json_build_array(action,CASE WHEN action='list_appeals'
                    THEN '[]' ELSE json_build_array(new_state->>'decision') END) ORDER BY id),'[]')
                FROM fedis.audit_events WHERE actor_user_id={it.logins[name]}
                AND action IN ('list_appeals','read_appeal','approve','reject')""")
        )
        key = json.dumps
        assert sorted(found, key=key) == sorted(seen, key=key), (found, seen)
        return [action for action, _ in seen]

    def decide(staff, kind, name="sam", post=None, **more):
        """Take a decision with the staff bearer of somebody and return its ID."""
        tab, bearer = staff
        path = f"/statuses/{post}" if post else f"/accounts/{it.ids[name]}"
        note = {} if kind == "reverse" else {"text": "Private note"}
        body = {"type": kind} | note | more
        address = f"/api/v1/admin{path}/action"
        return call(tab, "POST", address, body, bearer=bearer)["id"]

    def object_to(decision, message, who="sam"):
        """Send the one appeal that a decision can have."""
        body = {"action": "submit", "proof": who, "id": decision, "message": message}
        call(it.guest, "POST", "/appeals", body, status=204)

    def show(tab, appeal, title="Appeal about @sam"):
        """Open an appeal by its address and return its half of the page."""
        tab.goto(f"{FEDIS}{APPEALS}/{appeal}")
        at(tab, f"{APPEALS}/{appeal}", title)
        return tab.locator("#detail")

    def reply(tab, choice, *effects):
        """Read what an answer does and give it."""
        press(tab.locator("#detail"), choice)
        window = tab.get_by_role("dialog", name=f"{choice} this appeal?")
        for effect in effects:
            expect(window).to_contain_text(effect)
        press(window, choice)
        expect(window).to_have_count(0)

    it.follow, it.recorded, it.decide = follow, recorded, decide
    it.object_to, it.show, it.reply = object_to, show, reply
    return it


def read_audit_log(world, browser):
    """Produce each kind of event through the staff interfaces and read it in Log."""
    it = begin_with_appeals(world, browser)
    page = it.page
    main = page.locator("#list")
    it.enter(page, "alex", "@alex")
    bearer = act_as_staff(page)

    def staff(method, path, body=None):
        return call(page, method, ADMIN + path, body, bearer=bearer)

    def inspect_count():
        return int(
            world.sql(
                "SELECT count(*) FROM fedis.audit_events WHERE action='list_audit'"
            )
        )

    def logged(predicate):
        return main.get_by_text(
            f"Login #{it.logins['alex']} {predicate}.", exact=True
        ).first

    sam, alex = (it.logins[name] for name in ("sam", "alex"))
    world.sql(f"SELECT fedis.set_staff({sam},NULL,'{{}}','{{}}')")
    post(page, "/admin/appointment", {"user": sam})
    inspected = world.sql(
        "SELECT inspected_id FROM fedis.audit_events WHERE action='read_audit' ORDER BY id DESC LIMIT 1"
    )

    evidence = it.write("Synthetic post evidence", "private")
    case = it.file("sam", "Synthetic report comment", (evidence,))
    profile = it.ids["sam"]
    staff("GET", "/reports")
    staff("GET", f"/reports/{case}")
    staff("GET", f"/reports/{case}/evidence/{evidence}")
    staff("PUT", f"/reports/{case}", {"category": "spam"})
    for action in ("assign_to_self", "unassign", "resolve", "reopen"):
        staff("POST", f"/reports/{case}/{action}")

    staff("GET", "/accounts")
    staff("GET", f"/accounts/{profile}")
    accepted = it.decide((page, bearer), "none", report_id=case)
    rejected = it.decide((page, bearer), "none")
    it.object_to(accepted, "Synthetic appeal text")
    it.object_to(rejected, "Another synthetic appeal text")
    staff("GET", "/appeals")
    staff("POST", f"/appeals/{accepted}", {"action": "read_appeal"})
    staff("POST", f"/appeals/{accepted}", {"action": "approve"})
    staff("POST", f"/appeals/{rejected}", {"action": "reject"})
    removed_post = it.decide((page, bearer), "delete", post=evidence, report_id=case)
    it.decide((page, bearer), "reverse", post=evidence, decision_id=removed_post)

    server = staff(
        "POST",
        "/domain_blocks",
        {
            "domain": "log-only.test",
            "severity": "silence",
            "private_comment": "Synthetic rule comment",
        },
    )["id"]
    staff("GET", "/domain_blocks")
    staff("GET", f"/domain_blocks/{server}")
    staff("GET", "/domain_blocks/preview?domain=log-only.test")
    staff("DELETE", f"/domain_blocks/{server}")
    staff("PATCH", "/instance", {"description": "Synthetic instance description"})
    rule = staff("POST", "/rules", {"text": "Synthetic instance rule"})["id"]
    staff("DELETE", f"/rules/{rule}")
    mail = staff("POST", "/email_domain_blocks", {"domain": "mail-only.test"})["id"]
    staff("GET", "/email_domain_blocks")
    staff("GET", f"/email_domain_blocks/{mail}")
    staff("DELETE", f"/email_domain_blocks/{mail}")

    # The first inspection becomes an event and can be found on another page.
    staff("GET", "/action_logs?limit=1")
    before = inspect_count()
    page.goto(FEDIS + AUDIT + "?limit=200")
    at(page, AUDIT + "?limit=200", "Moderation")
    expect(main.get_by_role("link", name="Log", exact=True)).to_have_attribute(
        "aria-current", "page"
    )
    expect(
        main.get_by_text(
            f"An operator appointed login #{sam} as staff.", exact=True
        ).first
    ).to_be_visible()
    expect(
        main.get_by_text(
            f"An operator ended the staff appointment for login #{sam}.", exact=True
        )
    ).to_be_visible()
    for predicate in (
        f"inspected audit event #{inspected}",
        "read a page of the audit log",
        "read a list of cases",
        "read the case",
        f"inspected the evidence for post #{evidence}",
        "corrected the case",
        "assigned the case to themselves",
        "released the case",
        "closed the case",
        "reopened the case",
        "read a list of profiles",
        "read the profile",
        f"warned the profile (decision #{accepted})",
        "read a list of appeals",
        f"read appeal #{accepted}",
        f"approved appeal #{accepted}",
        f"rejected appeal #{rejected}",
        f"removed post #{evidence}",
        f"restored post #{evidence}",
        f"removed server rule #{server}",
        "read a list of server rules",
        f"read server rule #{server}",
        "checked which rules apply to a server",
        "changed the instance settings",
        f"retired instance rule #{rule}",
        "read a list of email domain blocks",
        f"read email domain block #{mail}",
        f"removed email domain block #{mail}",
    ):
        expect(logged(predicate)).to_be_visible()
    assert inspect_count() == before + 1
    row = main.locator("li", has_text=f"Login #{alex} closed the case.")
    expect(row.get_by_role("link", name=f"Case #{case}")).to_have_attribute(
        "href", f"{CASES}/{case}"
    )
    expect(row.get_by_role("link", name=f"Profile #{profile}")).to_have_attribute(
        "href", f"{PEOPLE}/{profile}"
    )
    for private in (
        "Synthetic post evidence",
        "Synthetic report comment",
        "Synthetic appeal text",
        "Private note",
        "Synthetic rule comment",
        "Synthetic instance rule",
        "Synthetic instance description",
    ):
        expect(main).not_to_contain_text(private)
    expect(
        main.get_by_role("search", name="Filter log").get_by_role("button")
    ).to_have_text(["Filter log"])
    assert not any(secret in main.inner_text() for secret in hidden)
    inspect(page)

    page.goto(FEDIS + AUDIT + "?limit=2")
    first = main.locator("li > p:first-child").first
    expect(first).to_be_visible()
    text = first.inner_text()
    main.get_by_role("link", name="Older events").press("Enter")
    expect(page).to_have_url(re.compile(r"/admin/action_logs\?.*max_id=\d+"))
    expect(first).not_to_have_text(text)
    expect(main.get_by_role("link", name="Newer events")).to_be_visible()
    expect(main.get_by_role("link", name="Latest events")).to_be_visible()

    world.sql(
        f"DELETE FROM fedis.report_posts WHERE report_id={case}; DELETE FROM fedis.reports WHERE id={case}"
    )
    before = inspect_count()
    main.get_by_label("Audit subject login ID").fill(alex)
    main.get_by_label("Staff login ID").fill(alex)
    main.get_by_label("Action", exact=True).select_option("resolve")
    main.get_by_label("From date (UTC)").fill("2000-01-01")
    main.get_by_label("Before date (UTC)").fill("2099-01-01")
    assert inspect_count() == before
    main.get_by_role("button", name="Filter log").press("Enter")
    expect(logged("closed the case")).to_be_visible()
    expect(main.get_by_text(f"Case #{case}", exact=True)).to_be_visible()
    expect(main.get_by_role("link", name=f"Case #{case}")).to_have_count(0)
    assert inspect_count() == before + 1

    world.sql(f"""SELECT fedis.set_staff(m.user_id,m.id,'{{read_audit}}',ARRAY['{alex}'])
        FROM fedis.account_memberships m WHERE m.user_id={sam} AND m.account_id={profile}""")
    scoped = new_context(
        world, browser, viewport={"width": 390, "height": 844}, color_scheme="dark"
    ).new_page()
    scoped.goto(FEDIS + "/admin")
    sign_in(scoped, world.people["sam"])
    at(scoped, "/admin", "Moderation")
    narrow = scoped.locator("#list")
    expect(
        narrow.get_by_role("navigation", name="Parts of the workspace").get_by_role(
            "link"
        )
    ).to_have_text(["Log"])
    scoped.evaluate("localStorage.setItem('fedis-language','de')")
    scoped.goto(FEDIS + AUDIT + "?action=resolve")
    at(scoped, AUDIT + "?action=resolve", "Moderation")
    expect(
        narrow.get_by_text(f"Anmeldung #{alex} hat den Fall geschlossen.", exact=True)
    ).to_be_visible()
    expect(narrow.get_by_text(f"Fall #{case}", exact=True)).to_be_visible()
    expect(narrow.get_by_role("link", name=f"Profil #{profile}")).to_have_count(0)
    narrow.get_by_label("Aktion", exact=True).select_option("remove_staff")
    narrow.get_by_role("button", name="Protokoll filtern").press("Enter")
    expect(narrow).to_contain_text("Es gibt keine passenden Ereignisse.")
    inspect(scoped)


def browser_case(world, browser, *, viewport):
    """Follow three anonymous reports about Sam, and appeal one of the decisions."""
    drill = case_drill.Drill(world, hide, admin.wait_for)
    owner_name = case_drill.OWNER
    removed_post, _ = drill.posts

    def watch_staff(who, tab):
        def watch_admin(response):
            path = urlsplit(response.url).path
            if response.ok and path.startswith(ADMIN + "/"):
                request = response.request
                drill.record(who, request.method, path, request.post_data_json)

        def watch_body(request):
            path = urlsplit(request.url).path
            if not (path.startswith(ADMIN + "/") or "/notifications" in path):
                return
            response = request.response()
            if response.headers.get("content-type", "").startswith("application/json"):
                body = response.json()
                drill.anonymous(body)
                if response.ok and path == "/api/v2/notifications/unread_count":
                    drill.record_staff_badge(who, body["count"])

        def watch_live(socket):
            def received(frame):
                event = json.loads(frame)
                if event.get("event") == "notification":
                    alert = json.loads(event["payload"])
                    drill.anonymous(alert)
                    assert alert["type"] == "admin.report"
                    drill.record_staff_stream(who)

            socket.on("framereceived", received)

        tab.on("response", watch_admin)
        tab.on("requestfinished", watch_body)
        tab.on("websocket", watch_live)

    def badge(tab):
        expect(tab).to_have_title(re.compile(r"^\(1\) "))

    tabs = {}
    for who in (
        *case_drill.REPORTERS,
        owner_name,
        case_drill.FOLLOWER,
        *case_drill.STAFF,
    ):
        prepare = partial(watch_staff, who) if who in case_drill.STAFF else None
        tab, _ = elsewhere(world, browser, who, prepare=prepare, viewport=viewport)
        tabs[who] = tab
    tabs["visitor"] = new_context(world, browser, viewport=viewport).new_page()
    alex, jo = (tabs[who] for who in case_drill.STAFF)

    def observe(step, **changes):
        drill.compare(step, **changes)
        for who in (*case_drill.REPORTERS, owner_name, case_drill.FOLLOWER, "visitor"):
            tab = tabs[who]
            with tab.expect_response(
                lambda response: (
                    urlsplit(response.url).path == "/api/v1/timelines/public"
                    and response.ok
                )
            ):
                tab.goto(FEDIS + "/public", wait_until="commit")
            expect(tab.get_by_role("heading", level=1)).to_have_text("Public posts")
            feed = tab.locator("#list")
            expect(feed.get_by_role("button", name="Refresh")).to_be_visible()
            limited = drill.state["limited"] and who not in (
                owner_name,
                case_drill.FOLLOWER,
            )
            numbers = (removed_post["id"], drill.posts[1]["id"], case_drill.PEER_POST)
            visible = (
                not drill.state["removed"] and not limited,
                not limited,
                not drill.state["blocked"],
            )
            for number, appears in zip(numbers, visible, strict=True):
                expect(feed.locator(f"[data-id='{number}']")).to_have_count(
                    int(appears)
                )
        say(f"Role views agree {step}")

    def keyboard(tab, control, key="Enter"):
        reach(tab, control, wait_for_paint=True)
        tab.keyboard.press(key)

    def open_case(tab, number):
        here = case_of(tab, number, owner_name)
        drill.anonymous(tab.locator("body").inner_html())
        return here

    observe("before reports")
    for index, who in enumerate(case_drill.REPORTERS):
        tab = tabs[who]
        path = (
            f"/@{owner_name}/{removed_post['id']}" if index == 0 else f"/@{owner_name}"
        )
        tab.goto(FEDIS + path)
        detail = tab.locator("#detail")
        within = (
            detail.locator(f"[data-id='{removed_post['id']}']")
            if index == 0
            else detail.locator("header").first
        )
        press(within, "More")
        press(tab, f"Report @{owner_name}")
        dialog = tab.get_by_role("dialog", name=f"Report @{owner_name}")
        radio = dialog.get_by_role("radio", name="It breaks a rule of this server")
        radio.press("Space")
        dialog.get_by_label(case_drill.RULE).press("Space")
        if index == 0:
            expect(
                dialog.get_by_role("checkbox", name=case_drill.POST_WORDS[0])
            ).to_be_checked()
            inspect(tab)
        dialog.get_by_label("Comment").fill(case_drill.REASONS[index])
        press(dialog, "Send report")
        expect(tab.get_by_role("dialog", name="Report sent")).to_be_visible()
        drill.saved_reports(index + 1)
        observe(case_drill.REASONS[index])

    drill.peer.report(drill.actor)
    first, second, third = drill.saved_reports(3)
    drill.peer.report(drill.actor)
    admin.wait_for(
        lambda: (
            world.sql("SELECT count(*) FROM fedis.jobs WHERE kind='incoming_flag'")
            == "0"
        )
    )
    drill.saved_reports(3)
    observe("after the peer report and its redelivery")
    for tab in (alex, jo):
        badge(tab)

    def queue(tab):
        with tab.expect_response(
            lambda response: (
                urlsplit(response.url).path == ADMIN + "/reports" and response.ok
            )
        ) as cases:
            tab.goto(FEDIS + CASES)
        cases.value.finished()
        at(tab, CASES, "Moderation")
        badge(tab)
        drill.anonymous(tab.locator("body").inner_html())

    for who, tab in zip(case_drill.STAFF, (alex, jo), strict=True):
        # A fresh authentication fixture lets the page obtain its own staff bearer.
        session = hide(secrets.token_hex(32))
        digest = hashlib.sha256(session.encode()).hexdigest()
        world.sql(f"""
            INSERT INTO fedis.browser_sessions(digest,user_id,method,authenticated_at,idle_until,ends_at)
            VALUES (decode('{digest}','hex'),{drill.users[who]},'password_totp',clock_timestamp(),
                now()+interval '30 minutes',now()+interval '12 hours');
        """)
        tab.context.add_cookies(
            [
                {
                    "name": "__Host-fedis",
                    "value": session,
                    "url": FEDIS + "/",
                    "secure": True,
                    "httpOnly": True,
                    "sameSite": "Strict",
                }
            ]
        )
        queue(tab)

    def case_link(tab, number):
        return tab.locator(f'#list a[href="{CASES}/{number}"]')

    inspect(alex)
    for tab, number, reported_by in (
        (alex, first, "someone on this server"),
        (jo, second, "someone on this server"),
    ):
        keyboard(tab, case_link(tab, number))
        detail = open_case(tab, number)
        expect(detail).to_contain_text(f"Reported by {reported_by}")
        press(detail, "Take")
        expect(detail).to_contain_text("You have taken this case.")
        observe(f"after assignment of case {number}")
    queue(jo)
    keyboard(jo, case_link(jo, first))
    expect(open_case(jo, first)).to_contain_text("A colleague has taken this case.")

    def decide(tab, number, choice, button, result):
        queue(tab)
        reach(tab, case_link(tab, number), wait_for_paint=True)
        started = time.monotonic()
        tab.keyboard.press("Enter")
        detail = case_of(tab, number, owner_name)
        opened = time.monotonic()
        default = detail.get_by_role("radio", name="Only close the case")
        reach(tab, default, wait_for_paint=True)
        selection = detail.get_by_role("radio", name=choice, exact=True)
        for _ in range(detail.get_by_role("radio").count()):
            if selection.evaluate("node => node === document.activeElement"):
                break
            tab.keyboard.press("ArrowRight")
        expect(selection).to_be_focused()
        expect(selection).to_be_checked()
        reach(
            tab,
            detail.get_by_role("button", name=button, exact=True),
            wait_for_paint=True,
        )
        submitted = time.monotonic()
        tab.keyboard.press("Enter")
        expect(notice_of(tab)).to_contain_text(result)
        expect(notice_of(tab)).to_contain_text("Case closed.")
        finished = time.monotonic()
        say(
            f"Keyboard {choice} at {viewport['width']} px took {(finished - started) * 1000:.0f} ms "
            f"(opening {(opened - started) * 1000:.0f}, keys {(submitted - opened) * 1000:.0f}, "
            f"confirmation {(finished - submitted) * 1000:.0f} ms)"
        )

    inspect(jo)
    decide(alex, first, "Remove posts", "Remove post and close case", "Post removed.")
    observe("after post removal", removed=True)
    decide(jo, second, "Limit", "Limit and close case", "@sam limited.")
    observe("after profile limit", limited=True)

    queue(alex)
    keyboard(alex, case_link(alex, third))
    detail = open_case(alex, third)
    expect(detail).to_contain_text(f"Reported by {case_drill.PEER}")
    press(detail, "Close case")
    expect(notice_of(alex)).to_contain_text("Case closed.")
    observe("after closing the peer report")

    owner = tabs[owner_name]
    owner.clock.install()
    owner.goto(FEDIS + "/notifications")
    at(owner, "/notifications", "Inbox")
    expect(
        owner.get_by_role("link", name="Read the decision and appeal")
    ).to_have_count(2)
    owner.get_by_role("link", name="Read the decision and appeal").first.press("Enter")
    at(owner, "/appeal", "Decisions and appeals")
    owner.get_by_label("Email address").fill(world.people[owner_name].email)
    admin.stages.put("ok")
    press(owner, "Send me a code")
    proof = hide(admin.received.get(timeout=30)[1])
    field = owner.get_by_label("Code from the email")
    expect(field).to_be_focused()
    field.fill(proof)
    field.press("Enter")
    card = owner.get_by_role("article", name="@sam limited")
    expect(card).to_contain_text(case_drill.RULE)
    expect(owner.get_by_role("article", name="Post by @sam removed")).to_be_visible()
    press(card, "Appeal")
    reason = card.get_by_role("textbox", name="Why should this decision change?")
    expect(reason).to_be_focused()
    reason.fill(case_drill.APPEAL)
    inspect(owner)
    press(card, "Send appeal")
    expect(card.get_by_role("status")).to_contain_text("You have appealed.")
    expect(card.get_by_role("status")).to_be_focused()
    # Keep the mailed-code view open while the other browsers look at the results.
    tabs[owner_name], _ = elsewhere(world, browser, owner_name, viewport=viewport)
    observe("after submitting the appeal", appeal="pending")

    appeal = world.sql(
        "SELECT decision FROM fedis.appeals WHERE submitted_at IS NOT NULL"
    )
    queue(alex)
    keyboard(alex, alex.locator(f'#list a[href="{APPEALS}/{appeal}"]'))
    at(alex, f"{APPEALS}/{appeal}", "Appeal about @sam")
    detail = alex.locator("#detail")
    expect(detail).to_contain_text(case_drill.APPEAL)
    press(detail, "Approve")
    confirmation = alex.get_by_role("dialog", name="Approve this appeal?")
    expect(confirmation).to_be_visible()
    inspect(alex)
    press(confirmation, "Approve")
    expect(notice_of(alex)).to_have_text("Appeal approved.")
    expect(detail.get_by_text(re.compile(r"^Approved .* by you$"))).to_be_focused()
    observe("after approving the appeal", limited=False, appeal="approved")

    main = jo.get_by_role("main")
    queue(jo)
    press_link(main, "Servers")
    address = "/admin/domain_blocks"
    at(jo, address, "Moderation")
    press(main, "New server rule")
    main.get_by_label("Domain", exact=True).fill(case_drill.PEER)
    main.get_by_role("radio", name="Suspend").press("Space")
    main.get_by_label("Refuse incoming reports").press("Space")
    press(main, "Save rule")
    confirmation = jo.get_by_role("dialog", name=f"Suspend {case_drill.PEER}?")
    expect(confirmation).to_contain_text("1 active follow")
    inspect(jo)
    press(confirmation, "Suspend")
    expect(notice_of(jo)).to_have_text("Server rule saved.")
    drill.peer.report(drill.actor, status=401, extra=True)
    drill.saved_reports(3)
    observe("after suspending the peer", blocked=True)

    press_link(main, "Instance")
    at(jo, "/admin/instance", "Moderation")
    edit = main.get_by_role("button", name="Edit rule 1")
    reach(jo, edit, wait_for_paint=True)
    jo.keyboard.press("Enter")
    rule = main.get_by_role("textbox", name="Rule 1")
    expect(rule).to_be_focused()
    rule.fill(case_drill.NEW_RULE)
    inspect(jo)
    press(main, "Save rule")
    expect(notice_of(jo)).to_have_text("Rule saved.")
    observe("after editing the instance rule", edited=True)

    log = f"{AUDIT}?limit=200"
    jo.goto(FEDIS + log)
    at(jo, log, "Moderation")
    for who, action in (
        ("alex", "removed post"),
        ("jo", "limited the profile"),
        ("alex", "approved appeal"),
        ("jo", "added server rule"),
        ("jo", "changed instance rule"),
    ):
        expect(
            main.get_by_text(re.compile(rf"Login #{drill.users[who]} {action}")), action
        ).to_have_count(1)
    drill.anonymous(main.inner_html())
    inspect(jo)
    observe("after reading the audit log")
    owner.bring_to_front()
    owner.clock.fast_forward(30_000)
    expect(card).to_contain_text("The appeal was approved.")
    expect(card).to_contain_text(case_drill.RULE)
    expect(card).not_to_contain_text(case_drill.NEW_RULE)
    drill.anonymous(owner.get_by_role("main").inner_text())
    drill.checked_decisions(post=1, limit=1, approved=1)
    drill.checked_writes(
        [
            ("alex", "assign_to_self", first),
            ("jo", "assign_to_self", second),
            ("alex", "post_action", first),
            ("alex", "resolve", first),
            ("jo", "account_action", second),
            ("jo", "resolve", second),
            ("alex", "resolve", third),
            ("alex", "approve", second),
            ("jo", "manage_domain", None),
            ("jo", "manage_rule", None),
        ]
    )
    drill.checked_audit()
    assert drill.stream_alerts == dict.fromkeys(case_drill.STAFF, 1)


def rest_case(world, _browser):
    """Run the common steps through a separate v5.0.4-shaped admin REST client."""
    drill = case_drill.Drill(world, hide, admin.wait_for)
    drill.compare("before reports")
    for index, who in enumerate(case_drill.REPORTERS):
        drill.member(
            who,
            "POST",
            "/reports",
            {
                "account_id": drill.owner,
                "category": "violation",
                "rule_ids": [drill.rule_id],
                "comment": case_drill.REASONS[index],
                "status_ids": [drill.posts[0]["id"]] if index == 0 else [],
            },
        )
        drill.saved_reports(index + 1)
        drill.compare(case_drill.REASONS[index])
    drill.peer.report(drill.actor)
    first, second, third = drill.saved_reports(3)
    drill.compare("after the peer report")
    alex, jo = (
        case_drill.MastodonAdmin(
            drill, who, drill.token(who, "admin:read admin:write", hide)
        )
        for who in case_drill.STAFF
    )

    queue = alex.request(
        "GET", f"/reports?resolved=false&target_account_id={drill.owner}"
    )
    assert {one["id"] for one in queue} == {first, second, third}
    for staff, number in ((alex, first), (jo, second)):
        case = staff.request("GET", f"/reports/{number}")
        assert case["account"]["id"] == "-99"
        assert case["target_account"]["id"] == drill.owner
        assert staff.request("POST", f"/reports/{number}/assign_to_self")[
            "assigned_account"
        ]
        drill.compare(f"after assignment of case {number}")
    assert jo.request("GET", f"/reports/{first}")["assigned_account"]["id"] == "-99"
    assert alex.request("POST", f"/reports/{first}/resolve")["action_taken"]
    drill.compare("after closing the report about the post")
    assert jo.request("GET", f"/accounts/{drill.owner}")["id"] == drill.owner
    decision = jo.request(
        "POST",
        f"/accounts/{drill.owner}/action",
        {
            "type": "silence",
            "report_id": second,
            "send_email_notification": False,
        },
    )
    drill.compare("after profile limit", limited=True)
    assert jo.request("POST", f"/reports/{second}/resolve")["action_taken"]
    drill.compare("after closing the second local report")
    case = alex.request("GET", f"/reports/{third}")
    assert case_drill.PEER in case["account"]["account"]["acct"]
    assert alex.request("POST", f"/reports/{third}/resolve")["action_taken"]
    drill.compare("after closing the peer report")

    # The claimant can still use the public mailed-code flow in this fixture.
    # The compatible admin client has no route to answer that appeal.
    admin.stages.put("ok")
    drill.http.api(
        "POST",
        "/appeals",
        {"action": "link", "email": world.people[case_drill.OWNER].email},
        status=204,
    )
    proof = hide(admin.received.get(timeout=30)[1])
    notices = drill.http.api("POST", "/appeals", {"action": "inbox", "proof": proof})
    assert [notice["id"] for notice in notices] == [decision["id"]]
    drill.anonymous(notices)
    drill.http.api(
        "POST",
        "/appeals",
        {
            "action": "submit",
            "proof": proof,
            "id": decision["id"],
            "message": case_drill.APPEAL,
        },
        status=204,
    )
    drill.compare("after the owner's appeal", appeal="pending")
    assert jo.request("GET", "/domain_blocks") == []
    block = jo.request(
        "POST",
        "/domain_blocks",
        {
            "domain": case_drill.PEER,
            "severity": "suspend",
            "reject_reports": True,
        },
    )
    assert jo.request("GET", f"/domain_blocks/{block['id']}")["severity"] == "suspend"
    drill.peer.report(drill.actor, status=401, extra=True)
    drill.saved_reports(3)
    drill.compare("after suspending the peer", blocked=True)
    drill.checked_decisions(post=0, limit=1, approved=0)
    drill.checked_writes(
        [
            ("alex", "assign_to_self", first),
            ("jo", "assign_to_self", second),
            ("alex", "resolve", first),
            ("jo", "account_action", second),
            ("jo", "resolve", second),
            ("alex", "resolve", third),
            ("jo", "manage_domain", None),
        ]
    )
    drill.checked_audit()


def answer_appeals(world, browser):
    """Approve an appeal against every kind of decision and compare what the page has
    announced with what is back. Then race a colleague and lose an answer."""
    it = begin_with_appeals(world, browser)
    page, rows = it.page, it.rows
    lists, detail = page.locator("#list"), page.locator("#detail")
    state = detail.get_by_role("status").first
    other = begin_with_access(world, browser, "jo")
    second = other.page
    it.enter(second, "jo")
    elevate = {"action": "elevate", "membership": membership(act(second), "team")}
    jo = (
        second,
        hide(call(second, "POST", "/browser", elevate, form=True)["access_token"]),
    )
    it.follow(page)
    it.enter(page, "alex", "@alex")
    # Fedis records a page also if nobody waits for it.
    expect(lists.get_by_role("status")).to_have_text("No case is waiting.")
    alex = page, act_as_staff(page)
    page.goto(FEDIS + CASES)
    expect(lists.get_by_role("status")).to_have_text("No case is waiting.")

    owner, _ = elsewhere(world, browser, "sam")
    evil = (
        """</p><script>window.ran = 'appeal'</script><img src=x onerror="window.ran = 1">
https://elsewhere.test/ \u202egnihtemos\u2067 """
        + "a"
        + "\u0301\u0489" * 200
        + " "
        + "w" * 300
    )
    case = it.file("sam", "somebody else has said this", (), 5, "violation", rules=(2,))
    places = lists.get_by_role("navigation", name="Parts of the workspace")
    for kind, returns in RETURNS.items():
        text = f"about {kind}"
        bearer = act(owner, membership(act(owner), "sam"))["access_token"]
        file = upload(owner, bearer, png(40, 30, (90, 120, 160)), "image/png")
        body = {"status": text, "visibility": "public", "media_ids": [file]}
        post = call(owner, "POST", "/api/v1/statuses", body, bearer=bearer)["id"]
        about = post if kind in ("mark_as_sensitive", "delete") else None
        freeze = {
            "user_id": it.logins["sam"],
            "confirm_profiles": it.ids["sam"],
        }
        appeal = it.decide(
            *(jo, kind, "sam", about),
            **{"report_id": case} | (freeze if kind == "disable" else {}),
        )
        it.object_to(appeal, evil if kind == "none" else f"Please think again {text}")

        # It stands before the case, although that has been waiting for longer.
        page.goto(FEDIS + CASES)
        expect(rows(page)).to_have_count(2)
        entry = rows(page).first
        for part in ("Appeal about @sam", "No advertising", "<b>bold</b>"):
            expect(entry).to_contain_text(part)
        expect(rows(page).nth(1)).to_contain_text("somebody else has said this")
        expect(places.get_by_role("link", name="Queue 2", exact=True)).to_be_visible()
        page.keyboard.press("j")
        expect(entry.get_by_role("article")).to_be_focused()
        if kind == "none":
            inspect(page)
        page.keyboard.press("Enter")
        at(page, f"{APPEALS}/{appeal}", "Appeal about @sam")
        expect(state).to_have_text("Nobody has answered this appeal yet.")
        said = "<script>window.ran" if kind == "none" else f"Please think again {text}"
        expect(detail.locator("blockquote")).to_contain_text(said)
        for part in ("Private note", "by a colleague", "No advertising"):
            expect(detail).to_contain_text(part)
        for hidden_part in (
            "somebody else has said this",
            "made this decision yourself",
        ):
            expect(detail).not_to_contain_text(hidden_part)
        expect(detail.get_by_role("link", name="Open that case")).to_be_visible()
        if kind == "disable":
            expect(detail).to_contain_text("This login acts for one profile:")
        if kind in ("none", "disable"):
            inspect(page)

        def reach(post=post, bearer=bearer):
            """Whether everybody, Sam's app and Sam's login reach what they did before"""
            public = page.evaluate(CALL, ["GET", f"/api/v1/statuses/{post}", None, {}])
            app = {"Authorization": "Bearer " + bearer}
            own = page.evaluate(CALL, ["GET", f"/api/v1/statuses/{post}", None, app])
            login = world.sql(
                f"SELECT state FROM fedis.users WHERE id={it.logins['sam']}"
            )
            shut = isinstance(public[1], dict) and public[1].get("sensitive")
            return public[0], shut, own[0], login

        gone = kind in ("delete", "suspend")
        ended = kind in ("suspend", "disable")
        cover = None if gone else kind in ("mark_as_sensitive", "sensitive")
        app = 401 if ended else 404 if gone else 200
        login = "disabled" if kind == "disable" else "active"
        assert reach() == (404 if gone else 200, cover, app, login), (kind, reach())
        it.reply(page, "Approve", returns, "but not who has given it.")
        it.said("Appeal approved.")
        expect(state).to_contain_text("Approved now by you")
        expect(state).to_be_focused()
        expect(detail).to_contain_text("lifted")
        # What had ended stays so, everything else is as it was.
        assert reach() == (200, False, 401 if ended else 200, "active"), (kind, reach())
        expect(detail.get_by_role("button", name="Approve")).to_have_count(0)
        expect(rows(page)).to_have_count(1)
        assert not page.evaluate("window.ran"), "an appeal ran a script"
    actions = it.recorded("alex")
    assert actions.count("approve") == len(RETURNS), actions

    # A colleague answers the one with the focus. A minute later the next one has it.
    # Only here a clock is wrong, because the inspection needs real frames.
    waiting = [it.decide(alex, "sensitive") for _ in range(2)]
    for appeal in waiting:
        it.object_to(appeal, f"Number {appeal}")
    second.clock.install()
    second.goto(FEDIS + CASES)
    expect(rows(second)).to_have_count(3)
    second.keyboard.press("j")
    expect(rows(second).first.get_by_role("article")).to_be_focused()
    for appeal, left in zip(waiting, (2, 1), strict=True):
        body = {"action": "approve"}
        call(page, "POST", f"/api/v1{APPEALS}/{appeal}", body, bearer=alex[1])
        second.clock.fast_forward(61_000)
        expect(rows(second)).to_have_count(left)
        expect(rows(second).first.get_by_role("article")).to_be_focused()

    # Rejected, and the reviewer has taken the decision
    limit = it.decide(alex, "silence")
    it.object_to(limit, "Why?")
    page.goto(FEDIS + CASES)
    expect(rows(page).first).to_contain_text("Your own decision")
    it.show(page, limit)
    expect(detail).to_contain_text("You made this decision yourself.")
    expect(detail).to_contain_text("Decided without a case")
    press(detail, "Reject")
    inspect(page)
    page.keyboard.press("Escape")
    it.closed()
    expect(state).to_have_text("Nobody has answered this appeal yet.")
    stays = "The decision stays in force. Staff can still lift it later."
    it.reply(page, "Reject", stays, "You made this decision yourself.")
    it.said("Appeal rejected.")
    expect(state).to_contain_text("Rejected now by you")
    restricted = f"SELECT fedis.restricted({it.ids['sam']},'silence')"
    assert world.sql(restricted) == "t"

    # One of two limits: the question says so, and the profile stays limited.
    again = it.decide(jo, "silence")
    it.object_to(again, "Why again?")
    it.show(page, again)
    it.reply(page, "Approve", "Another decision of the same kind stays in force")
    it.said("Appeal approved. The restriction remains for another reason.")
    assert world.sql(restricted) == "t"

    # Two reviewers at once. The slower one reads what the faster one has said.
    raced = it.decide(jo, "silence")
    it.object_to(raced, "Who is faster?")
    it.show(page, raced)
    it.show(second, raced)
    press(detail, "Reject")
    window = page.get_by_role("dialog", name="Reject this appeal?")
    expect(window).to_be_visible()
    it.reply(second, "Approve", "You made this decision yourself.")
    other.said("Appeal approved. The restriction remains for another reason.")
    press(window, "Reject")
    it.said("This appeal had been answered already. This is its current state.")
    expect(state).to_contain_text("by a colleague")
    expect(state).to_contain_text("Approved")
    outcomes = f"""SELECT string_agg(action,',') FROM fedis.audit_events
        WHERE action IN ('approve','reject') AND new_state->>'decision'='{raced}'"""
    assert world.sql(outcomes) == "approve"

    # The answer arrives, but nobody hears of that. Twice is once.
    lost = it.decide(jo, "silence")
    it.object_to(lost, "Is anybody there?")
    it.show(page, lost)
    path = f"**/api/v1/admin/appeals/{lost}"

    def lose(route):
        route.fetch()
        route.abort()

    page.route(path, lose)
    it.reply(page, "Approve")
    expect(detail.get_by_role("alert")).to_have_text(
        "Fedis hasn't confirmed your answer. Try again."
    )
    page.unroute(path)
    it.reply(page, "Approve")
    it.said("Appeal approved. The restriction remains for another reason.")
    expect(state).to_contain_text("by you")
    assert world.sql(outcomes.replace(f"'{raced}'", f"'{lost}'")) == "approve"

    # A colleague lifts the decision while the page is open, and another one before.
    for before in (False, True):
        lifted = it.decide(jo, "sensitive")
        it.object_to(lifted, "Too late")
        if not before:
            it.show(page, lifted)
        it.decide(jo, "reverse", decision_id=lifted)
        if before:
            page.goto(FEDIS + CASES)
            expect(rows(page).first).to_contain_text("Already lifted")
            it.show(page, lifted)
        told = "This decision was lifted already." if before else "stays"
        it.reply(page, "Approve", *([told] if before else []))
        it.said("Appeal approved.")
        expect(detail).to_contain_text("lifted")

    # Answered ones stand before the closed cases, the last one first.
    page.goto(f"{FEDIS}{CASES}?resolved=1")
    expect(rows(page)).to_have_count(15)
    expect(rows(page).first).to_contain_text("Approved")
    expect(rows(page).filter(has_text="Why?")).to_contain_text("Rejected")
    expect(rows(page).filter(has_text="Who is faster?")).to_contain_text("a colleague")
    inspect(page)
    rows(page).filter(has_text="Why?").get_by_role("link").press("Enter")
    expect(state).to_contain_text("Rejected")
    expect(detail.get_by_role("button", name="Approve")).to_have_count(0)

    # Without a fresh login the page shows nothing of an appeal, not even its name.
    last = it.decide(jo, "sensitive")
    it.object_to(last, "The last one")
    it.show(page, last)
    it.end_bearers()
    press(detail, "Approve")
    window = page.get_by_role("dialog", name="Approve this appeal?")
    press(window, "Approve")
    it.confirm(world.people["alex"])
    it.said("Appeal approved.")
    it.end_bearers()
    page.goto(f"{FEDIS}{APPEALS}/{last}")
    at(page, f"{APPEALS}/{last}", "Appeal")
    expect(detail.get_by_role("button", name="Confirm that it's you")).to_be_visible()
    expect(detail).not_to_contain_text("sam")
    it.guest.close()


def answer_within_rights(world, browser):
    """Staff who only review appeals about one profile, a login that acts for two, and
    an answer in German on a phone"""
    it = begin_with_appeals(world, browser)

    def appoint(*targets):
        actions = ",".join(["review_appeal"] * len(targets))
        world.sql(f"""SELECT fedis.set_staff(m.user_id,m.id,'{{{actions}}}','{{{",".join(targets)}}}')
            FROM fedis.account_memberships m WHERE m.user_id={it.logins["sam"]};
            UPDATE fedis.browser_sessions SET authenticated_at=now() WHERE user_id IS NOT NULL""")

    it.enter(it.page, "alex", "@alex")
    alex = it.page, act_as_staff(it.page)
    case = it.file("team", "confidential comment", (), 3, "spam")
    limit = it.decide(alex, "silence", "team", report_id=case)
    foreign = it.decide(alex, "silence", "alex")
    it.object_to(limit, "We did nothing", "jo")
    it.object_to(foreign, "Not for Sam", "alex")
    appoint(it.ids["team"])
    scoped = begin_with_access(world, browser, "sam")
    tab, detail = scoped.page, scoped.page.locator("#detail")
    asked = []
    tab.on("request", lambda request: asked.append(urlsplit(request.url).path))
    it.follow(tab)
    tab.goto(FEDIS + "/admin")
    sign_in(tab, world.people["sam"])
    at(tab, "/admin", "Moderation")
    places = tab.get_by_role("navigation", name="Parts of the workspace")
    expect(places.get_by_role("link")).to_have_text(["Queue 1"])
    expect(it.rows(tab)).to_have_count(1)
    expect(it.rows(tab)).to_contain_text("We did nothing")
    # Nobody asks for cases that this person may not read.
    assert "/api/v1/admin/reports" not in asked
    inspect(tab)
    it.rows(tab).get_by_role("link").press("Enter")
    at(tab, f"{APPEALS}/{limit}", "Appeal about @team")
    expect(detail).to_contain_text("We did nothing")
    expect(detail).to_contain_text("Its case is gone, or your staff rights")
    expect(detail).not_to_contain_text("confidential")
    for name in ("Open that case", "Everything about this profile"):
        expect(detail.get_by_role("link", name=name)).to_have_count(0)
    tab.goto(f"{FEDIS}{APPEALS}/{foreign}")
    at(tab, f"{APPEALS}/{foreign}", "Appeal")
    expect(detail).to_contain_text("your staff rights don't cover every profile")
    expect(detail).not_to_contain_text("Not for Sam")

    # Alex also writes for the team. Sam reviews the freeze only with both grants.
    it.page.goto(FEDIS + "/settings")
    both = ",".join(sorted((it.ids["alex"], it.ids["team"]), key=int))
    freeze = world.sql(f"""WITH f AS (INSERT INTO fedis.login_freezes(actor_id,user_id,account_id,profiles,reason)
            VALUES ({it.logins["jo"]},{it.logins["alex"]},{it.ids["team"]},ARRAY[{both}]::bigint[],'')
            RETURNING id), a AS (INSERT INTO fedis.appeals(decision,account_id,action,frozen_user,appellant,
                message,submitted_at,deadline,retain_until)
            SELECT id,{it.ids["team"]},'disable',{it.logins["alex"]},{it.logins["alex"]},'Let me in',now(),
                now()+interval '20 days',now()+interval '30 days' FROM f)
        SELECT id FROM f""")
    world.sql(f"""SELECT fedis.disable_user({it.logins["alex"]});
        UPDATE fedis.login_freezes SET ended_at=NULL,ended_by=NULL WHERE id={freeze}""")
    for targets in ((it.ids["team"],), (it.ids["alex"],)):
        appoint(*targets)
        tab.goto(FEDIS + CASES)
        expect(it.rows(tab)).to_have_count(1)
        expect(tab.locator("#list")).not_to_contain_text("Let me in")
        tab.goto(f"{FEDIS}{APPEALS}/{freeze}")
        expect(detail).to_contain_text("your staff rights don't cover every profile")
    appoint(it.ids["team"], it.ids["alex"])
    it.show(tab, freeze, "Appeal about @team")
    expect(detail).to_contain_text("This login acts for 2 profiles:")
    expect(detail.get_by_role("listitem").filter(has_text="@alex")).to_be_visible()
    # One of both grants is gone before the answer.
    press(detail, "Approve")
    window = tab.get_by_role("dialog", name="Approve this appeal?")
    expect(window).to_contain_text("This person can sign in again for all their")
    inspect(tab)
    appoint(it.ids["team"])
    press(window, "Approve")
    expect(detail).to_contain_text("your staff rights don't cover every profile")
    expect(detail.get_by_role("heading", level=1)).to_be_focused()
    login = f"SELECT state FROM fedis.users WHERE id={it.logins['alex']}"
    assert world.sql(login) == "disabled"

    # With both again, in German on a phone
    appoint(it.ids["team"], it.ids["alex"])
    tab.set_viewport_size({"width": 390, "height": 844})
    tab.evaluate("localStorage.setItem('fedis-language', 'de')")
    tab.goto(FEDIS + CASES)
    at(tab, CASES, "Moderation")
    expect(it.rows(tab)).to_have_count(3)
    inspect(tab)
    it.rows(tab).filter(has_text="Let me in").get_by_role("link").click()
    at(tab, f"{APPEALS}/{freeze}", "Einspruch zu @team")
    expect(tab.locator("#list")).to_be_hidden()
    expect(detail).to_contain_text("Diese Anmeldung handelt für 2 Profile:")
    inspect(tab)
    press(detail, "Annehmen")
    window = tab.get_by_role("dialog", name="Diesen Einspruch annehmen?")
    expect(window).to_contain_text("Sitzungen und verbundene Apps kommen nicht zurück")
    inspect(tab)
    press(window, "Annehmen")
    scoped.said("Einspruch angenommen.")
    assert world.sql(login) == "active"
    detail.get_by_role("link", name="Warteschlange").click()
    at(tab, CASES, "Moderation")
    expect(it.rows(tab)).to_have_count(2)
    tab.locator("#list").get_by_role("link", name="Beantwortete Einsprüche").click()
    at(tab, CASES + "?resolved=1", "Moderation")
    expect(it.rows(tab)).to_have_count(1)
    expect(it.rows(tab)).to_contain_text("Angenommen")
    assert it.recorded("sam").count("approve") == 1

    # Without the appointment the address says no more than to any other member.
    appointment = f"SELECT fedis.set_staff({it.logins['sam']},NULL,'{{}}','{{}}')"
    world.sql(appointment)
    tab.goto(f"{FEDIS}{APPEALS}/{limit}")
    expect(tab.get_by_role("main")).to_contain_text("nicht als Team der Instanz")
    it.guest.close()


def appeal_a_decision(world, browser):
    """Use isolated mail and appeal as an owner, a former owner and a frozen login."""
    it = begin_with_cases(world, browser)
    it.enter(it.page, "alex", "@alex")
    staff = act_as_staff(it.page)
    sam, jo = (world.people[name] for name in ("sam", "jo"))
    sam_id = world.sql("SELECT id FROM fedis.users WHERE email='sam@one.test'")
    team = it.ids["team"]
    world.sql(f"""INSERT INTO fedis.account_memberships(account_id,user_id,role)
        VALUES ({team},{sam_id},'owner')""")

    def decide(profile, kind, **fields):
        path = f"/api/v1/admin/accounts/{it.ids[profile]}/action"
        body = {"type": kind, "text": "Private decision text"} | fields
        return call(it.page, "POST", path, body, bearer=staff)["id"]

    def open_as(email, page=None, code=None):
        if page is None:
            page = new_context(world, browser).new_page()
            page.goto(FEDIS + "/appeal")
        at(page, "/appeal", "Decisions and appeals")
        page.get_by_label("Email address").fill(email)
        if code is None:
            admin.stages.put("ok")
        press(page, "Send me a code")
        field = page.get_by_label("Code from the email")
        expect(field).to_be_focused()
        expect(page.get_by_role("main").get_by_role("status")).to_contain_text(
            "If there are decisions"
        )
        if code is None:
            code = hide(admin.received.get(timeout=30)[1])
        field.fill(f" {code.upper()} ")
        field.press("Enter")
        return page

    unknown = open_as("unknown@one.test", code="wrong")
    expect(unknown.get_by_role("alert")).to_contain_text("This code doesn't work.")
    assert world.sql("SELECT count(*) FROM fedis.appeal_keys") == "0"
    unknown.context.close()

    case = it.file("team", "Confidential case text", category="violation", rules=(1,))
    decision = decide("team", "silence", report_id=case)
    admin.wait_for(
        lambda: (
            world.sql(f"""SELECT EXISTS (SELECT FROM fedis.notifications
            WHERE kind='moderation_warning' AND source_event_id={decision})""")
            == "t"
        )
    )
    owner = new_context(world, browser).new_page()
    owner.goto(FEDIS)
    sign_in(owner, jo)
    owner.goto(FEDIS + "/notifications")
    at(owner, "/notifications", "Inbox")
    owner.get_by_role("link", name="Read the decision and appeal").press("Enter")
    open_as(jo.email, owner)
    card = owner.get_by_role("article", name="@team limited")
    expect(card).to_contain_text("Be kind")
    expect(card).to_contain_text("hides the profile from search and public feeds")
    expect(card).to_contain_text("The appeal deadline is")
    for private in (
        "Private decision text",
        "Confidential case text",
        "peer.test",
        "@alex",
    ):
        expect(card).not_to_contain_text(private)
    inspect(owner)

    other = new_context(world, browser).new_page()
    other.clock.install()
    other.goto(FEDIS + "/appeal")
    open_as(sam.email, other)
    same = other.get_by_role("article", name="@team limited")
    expect(same).to_be_visible()
    press(card, "Appeal")
    text = card.get_by_role("textbox", name="Why should this decision change?")
    expect(text).to_be_focused()
    text.fill("My appeal is private to me.")
    press(card, "Send appeal")
    expect(card.get_by_role("status")).to_contain_text("You have appealed.")
    expect(card.get_by_role("status")).to_be_focused()
    other.bring_to_front()
    other.clock.fast_forward(31_000)
    expect(same.get_by_role("status")).to_contain_text("Another owner has appealed.")
    expect(same).not_to_contain_text("My appeal is private to me.")
    expect(same.get_by_role("button", name="Appeal", exact=True)).to_have_count(0)
    call(
        it.page,
        "POST",
        f"/api/v1{APPEALS}/{decision}",
        {"action": "approve"},
        bearer=staff,
    )
    other.clock.fast_forward(31_000)
    expect(same.get_by_role("status")).to_contain_text("The appeal was approved.")

    world.sql(
        f"DELETE FROM fedis.account_memberships WHERE account_id={team} AND user_id={sam_id}"
    )
    other.clock.fast_forward(31_000)
    expect(
        other.get_by_text("There are no decisions for you here.", exact=False)
    ).to_be_visible()

    decide("sam", "disable", user_id=sam_id, confirm_profiles=it.ids["sam"])
    frozen = new_context(world, browser, color_scheme="dark").new_page()
    frozen.goto(FEDIS)
    link = frozen.get_by_role("link", name="Read decisions about my profile or login")
    expect(link).to_have_count(0)
    with frozen.expect_response("**/password") as unknown:
        enter_password(frozen, "unknown@one.test", "not a password")
    expect(link).to_be_visible()
    with frozen.expect_response("**/password") as denied:
        enter_password(frozen, sam.email, sam.password)
    assert denied.value.status == unknown.value.status
    expect(frozen.get_by_label("Password")).to_have_attribute("aria-invalid", "true")
    link.press("Enter")
    open_as(sam.email, frozen)
    freeze = frozen.get_by_role("article", name="Your login frozen")
    expect(freeze).to_be_visible()
    press(freeze, "Appeal")
    freeze.get_by_role("textbox").fill("Please restore my sign-in.")
    press(freeze, "Send appeal")
    expect(freeze.get_by_role("status")).to_contain_text("You have appealed.")
    frozen.evaluate("localStorage.setItem('fedis-language', 'de')")
    frozen.reload()
    at(frozen, "/appeal", "Entscheidungen und Einsprüche")
    expect(frozen.get_by_role("button", name="Code anfordern")).to_be_visible()
    inspect(frozen)


def begin_with_team(world, browser):
    """Jo owns the team, Alex writes for it, and Sam has only an own profile."""
    it = begin_with_access(world, browser, "jo")
    other = begin_with_access(world, browser, "sam")
    it.other, it.their = other, other.main

    def group(name, one=it):
        heading = one.page.get_by_role("heading", name=name, exact=True)
        return one.main.locator(".group").filter(has=heading)

    it.group, it.people = group, group("Who is in the team")
    it.open, it.offers = group("Open invitations"), group("Invitations for you", other)

    def visit(one):
        world.sql("DELETE FROM fedis.abuse_counts")
        one.page.goto(FEDIS + TEAM)

    def enter(one):
        visit(one)
        sign_in(one.page, one.person)
        at(one.page, TEAM, "Team")

    def row(name):
        return it.people.get_by_role("listitem").filter(has_text=name)

    def window(name):
        return it.page.get_by_role("dialog", name=name, exact=True)

    def rights(name):
        press(it.people, f"Change rights of {name}")
        return window(name)

    def ask(role="Manager", handle="@sam"):
        """Choose whom to invite and compare."""
        press(it.open, "Invite somebody")
        form = window("Invite somebody")
        form.get_by_label("Handle").fill(handle)
        form.get_by_label("Role").select_option(label=role)
        press(form, "Compare")
        return form

    def invite(role="Manager"):
        press(ask(role), f"Invite @sam: {role}")
        it.said(
            "Invited for 24 hours. Fedis sends no message, so tell @sam to look "
            "under Settings, Team."
        )
        it.closed()

    def join(role="Manager"):
        """Invite Sam, who accepts and then acts for the team."""
        invite(role)
        visit(other)
        press(it.offers, "Accept the invitation of @team")
        other.said("You are in the team of @team now. Switch to it in the menu.")
        switch("team")

    def switch(profile):
        page = other.page
        page.get_by_role("navigation").get_by_role("button", name="@").click()
        page.get_by_role("group", name="Act for").get_by_text(f"@{profile}").click()
        other.said(f"You now act for @{profile}.")

    def seat(name="sam", profile="team"):
        return world.sql(f"""SELECT m.role FROM fedis.account_memberships m
            JOIN fedis.users u ON u.id=m.user_id JOIN fedis.accounts a ON a.id=m.account_id
            WHERE u.email='{name}@one.test' AND a.username='{profile}'""")

    it.visit, it.enter, it.row, it.window, it.rights = visit, enter, row, window, rights
    it.ask, it.invite, it.join, it.switch, it.seat = ask, invite, join, switch, seat
    return it


def cooperate(world, browser):
    """Invite Sam, change what Sam can do, hand the team over and leave it."""
    it = begin_with_team(world, browser)
    jo, sam, other = it.page, it.other.page, it.other
    offers = "SELECT count(*) FROM fedis.team_invitations"
    it.enter(it)
    expect(it.people.get_by_role("listitem")).to_have_count(2)
    # Alex has been here before Fedis kept the names.
    alex = "Member 2 without a known profile"
    expect(it.row("You")).to_contain_text("Owner")
    expect(it.row(alex)).to_contain_text("Editor")
    expect(it.open).to_contain_text("No invitation is open.")
    inspect(jo)

    # Nobody learns why a handle does not work. Alex is a member already.
    for handle in ("@nobody", "alex@one.test", "@carol@peer.test"):
        form = it.ask(handle=handle)
        shown = "@" + handle.removeprefix("@")
        expect(form.get_by_role("alert")).to_have_text(
            f"{shown} can't be invited. The profile has to be on this server and "
            "belong to one person alone."
        )
        expect(form.get_by_label("Handle")).to_have_attribute("aria-invalid", "true")
        press(form, "Close")
        it.closed()
    # The comparison comes first and changes nothing.
    form = it.ask()
    expect(form).to_contain_text("Before: Not in the team")
    expect(form).to_contain_text("After: Manager")
    expect(form.locator("[data-ability=readPrivate]")).to_have_count(1)
    expect(form).to_contain_text("This includes all private mentions so far")
    inspect(jo)
    press(form, "Back")
    expect(form.get_by_label("Handle")).to_have_value("@sam")
    form.get_by_label("Role").select_option(label="Editor")
    press(form, "Compare")
    expect(form.locator("[data-ability]")).to_have_count(5)
    expect(form).not_to_contain_text("private mentions")
    press(form, "Close")
    it.closed()
    assert world.sql(offers) == "0", "a comparison has invited somebody"

    # Somebody types on while the comparison is on its way. It stays about @sam.
    press(it.open, "Invite somebody")
    form = it.window("Invite somebody")
    form.get_by_label("Handle").fill("@sam")
    held = []
    jo.route("**/team", held.append)
    press(form, "Compare")
    admin.wait_for(lambda: jo.wait_for_timeout(50) or held)
    form.get_by_label("Handle").fill("@bea")
    form.get_by_label("Role").select_option(label="Manager")
    held.pop().continue_()
    jo.unroute_all()
    expect(form).to_contain_text("After: Editor")
    expect(form.get_by_role("heading", level=3)).to_have_text("@sam")
    expect(form).not_to_contain_text("@bea")
    press(form, "Invite @sam: Editor")
    it.said(re.compile("^Invited for 24 hours.* tell @sam to look"))
    it.closed()
    expect(it.open.get_by_role("listitem")).to_contain_text("@sam")
    press(it.open, "Withdraw the invitation of @sam")
    it.said("Invitation withdrawn.")

    # An invitation ends while Sam looks at it, and the next one is withdrawn.
    it.invite()
    expect(it.open.get_by_role("listitem")).to_contain_text("@sam")
    # The answer moves the focus to the field, so wait for it before closing.
    form = it.ask()
    expect(form.get_by_role("alert")).to_have_text(
        "@sam is in this team already or has an open invitation."
    )
    press(form, "Close")
    it.closed()
    it.enter(other)
    offer = it.offers.get_by_role("listitem")
    expect(offer).to_contain_text("@team")
    expect(offer).to_contain_text("As: Manager. Open until")
    offer.get_by_text("What you could do").click()
    expect(offer.locator("[data-ability=readPrivate]")).to_be_visible()
    expect(offer.locator("[data-ability=invite]")).to_have_count(0)
    inspect(sam)
    world.sql("UPDATE fedis.team_invitations SET expires_at=clock_timestamp()")
    press(it.offers, "Accept the invitation of @team")
    other.said("This invitation has ended. Ask for a new one.")
    expect(it.offers).to_contain_text("Nobody has invited you.")
    assert it.seat() == ""
    it.visit(it)
    expect(it.open).to_contain_text("No invitation is open.")
    it.invite()
    press(it.open, "Withdraw the invitation of @sam")
    it.said("Invitation withdrawn.")
    expect(it.open.get_by_role("heading")).to_be_focused()
    it.visit(other)
    expect(it.offers).to_contain_text("Nobody has invited you.")

    # An old login shows no names and accepts nothing.
    it.invite()
    it.visit(other)
    it.outdate()
    press(it.offers, "Accept the invitation of @team")
    window = other.dialog("Confirm that it's you")
    expect(window).to_be_visible()
    sam.keyboard.press("Escape")
    other.closed()
    assert it.seat() == ""
    press(it.offers, "Accept the invitation of @team")
    other.confirm(other.person)
    other.said("You are in the team of @team now. Switch to it in the menu.")
    assert it.seat() == "manager"
    expect(it.offers).to_contain_text("Nobody has invited you.")
    it.visit(it)
    expect(it.people).to_contain_text("Confirm that it's you to see who else acts")
    expect(it.people.get_by_role("listitem")).to_have_count(0)
    inspect(jo)
    press(it.people, "Show the team")
    it.confirm(it.person)
    expect(it.row("@sam")).to_contain_text("Manager")
    expect(it.people.get_by_role("heading")).to_be_focused()

    # Sam reads what only managers see, until Jo makes an editor of Sam.
    it.switch("team")
    call_team = act(sam, membership(act(sam), "team"))["access_token"]
    body = {"status": "team writes private", "visibility": "private"}
    hidden_post = call(sam, "POST", "/api/v1/statuses", body, bearer=call_team)["id"]
    path = f"/@team/{hidden_post}"
    sam.goto(FEDIS + path)
    at(sam, path, "Conversation")
    article = sam.get_by_role("article").first
    expect(article).to_contain_text("team writes private")
    window = it.rights("@sam")
    expect(window).to_contain_text("Role: Manager")
    expect(window.locator("[data-permission]")).to_have_count(14)
    inspect(jo)
    press(window, "Make editor")
    expect(window).to_contain_text("Before: Manager")
    expect(window).to_contain_text("After: Editor")
    gone = window.locator("[data-ability]")
    expect(gone).to_have_count(12)
    inspect(jo)
    assert it.seat() == "manager"
    expect(article).to_be_visible()
    press(window, "Change now")
    expect(window.get_by_role("status")).to_have_text("Changed.")
    expect(window).to_contain_text("Role: Editor")
    assert it.seat() == "editor"
    # Nobody touches Sam's page.
    other.said(
        "Your role for @team is now: Editor. You can no longer: read posts to "
        "followers; write, edit and delete posts to followers; read private "
        "mentions; 9 more things. Team in the settings shows everything."
    )
    expect(sam.get_by_role("main")).to_contain_text(
        "This post is gone or not visible to you."
    )
    expect(sam.get_by_text("team writes private")).to_have_count(0)

    # An exception that does nothing alone, and one that opens earlier messages.
    press(window, "Allow: write, edit and delete private mentions")
    expect(window).to_contain_text("On its own this changes nothing.")
    press(window, "Back")
    press(window, "Allow: read private mentions")
    expect(window).to_contain_text("This includes all private mentions so far")
    press(window, "Change now")
    expect(window.get_by_role("status")).to_have_text("Changed.")
    entry = window.locator("[data-permission=read_direct]")
    expect(entry).to_contain_text("by exception")
    other.said(
        "An owner has changed what you can do for @team. You can now also: "
        "read private mentions."
    )
    press(window, "Close")
    it.closed()
    expect(it.row("@sam")).to_contain_text(
        "Exceptions from the role: can read private mentions"
    )
    window = it.rights("@sam")
    press(window, "End exception: read private mentions")
    press(window, "Change now")
    expect(entry).to_contain_text("can't")
    press(window, "Close")
    it.closed()

    # Whoever hands the team over is a manager from then on.
    it.visit(other)
    at(sam, TEAM, "Team")
    # Somebody closes the dialog before the comparison has arrived.
    held = []
    sam.route("**/team", held.append)
    press(it.their, "Leave the team")
    admin.wait_for(lambda: sam.wait_for_timeout(50) or held)
    sam.keyboard.press("Escape")
    other.closed()
    held.pop().continue_()
    sam.unroute_all()
    expect(it.their.get_by_role("button", name="Leave the team")).to_be_focused()
    press(it.their, "Leave the team")
    expect(sam.get_by_role("dialog", name="Leave @team?")).to_contain_text(
        "After: Not in the team"
    )
    press(sam.get_by_role("dialog", name="Leave @team?"), "Cancel")
    other.closed()
    window = it.rights("@sam")
    press(window, "Hand over ownership")
    expect(window.get_by_role("heading", level=3)).to_have_text(["You", "@sam"])
    expect(window).to_contain_text("After: Owner")
    expect(window).to_contain_text("After: Manager")
    inspect(jo)
    press(window, "Change now")
    it.closed()
    it.said(
        "Your role for @team is now: Manager. You can no longer: invite people and "
        "withdraw invitations; change roles and exceptions and remove members; make "
        "others owners and change what owners can do; delete the profile once Fedis "
        "offers that."
    )
    assert [it.seat("jo"), it.seat()] == ["manager", "owner"]
    expect(it.people).to_have_count(0)
    expect(it.main).to_contain_text("Your role: Manager")
    expect(it.their).to_contain_text("Your role: Owner")

    # The last owner stays. After another one is there, Sam can go.
    press(it.their, "Leave the team")
    window = sam.get_by_role("dialog", name="Leave @team?")
    expect(window.get_by_role("alert")).to_have_text(
        "Nobody else could manage this profile then. Make somebody an owner first."
    )
    press(window, "Close")
    other.closed()
    it.visit(other)
    members = it.group("Who is in the team", other)
    expect(members.get_by_role("listitem")).to_have_count(3)
    name = "Member 1 without a known profile"
    expect(members.get_by_role("listitem").filter(has_text=name)).to_contain_text(
        "Manager"
    )
    press(members, f"Change rights of {name}")
    window = sam.get_by_role("dialog", name=name)
    press(window, "Make owner")
    press(window, "Change now")
    expect(window.get_by_role("status")).to_have_text("Changed.")
    press(window, "Close")
    other.closed()
    assert it.seat("jo") == "owner"
    it.said(re.compile("^Your role for @team is now: Owner. You can now also"))
    expect(it.people).to_have_count(1)
    press(it.their, "Leave the team")
    window = sam.get_by_role("dialog", name="Leave @team?")
    expect(window).to_contain_text("Only an owner can invite you again.")
    press(window, "Leave the team")
    other.said("You have left the team of @team.")
    assert it.seat() == ""
    expect(it.their).to_contain_text("Who can act for @sam.")
    expect(it.their).to_contain_text("Nobody but you acts for this profile.")
    it.keep()
    other.keep()

    # Everything also exists in German and fits a phone.
    jo.evaluate("localStorage.setItem('fedis-language', 'de')")
    it.visit(it)
    at(jo, TEAM, "Team")
    expect(it.main).to_contain_text("Deine Rolle: Besitz")
    press(
        it.group("Wer im Team ist"), "Rechte ändern: Mitglied 2 ohne bekanntes Profil"
    )
    window = jo.get_by_role("dialog")
    press(window, "Verwaltung geben")
    expect(window).to_contain_text("Dann auch möglich")
    inspect(jo)


def dismiss(world, browser):
    """Remove Sam, who is writing. The text stays, but never goes out for the team."""
    it = begin_with_team(world, browser)
    sam, other, their = it.other.page, it.other, it.their
    if browser.browser_type.name == "chromium":
        sam.context.grant_permissions(["clipboard-read", "clipboard-write"])
    it.enter(it)
    it.enter(other)
    it.join()
    team = membership(act(sam), "team")
    bearer = act(sam, team)["access_token"]
    text = "The harbour closes at noon.\nBring boots."
    posts = "SELECT count(*) FROM fedis.posts WHERE source_text LIKE '%harbour%'"

    def write():
        sam.goto(FEDIS + "/publish")
        at(sam, "/publish", "Write")
        letter = their.get_by_label("Text of the post").or_(
            their.get_by_role("textbox").first
        )
        letter.first.fill(text)

    def remove():
        it.visit(it)
        window = it.rights("@sam")
        press(window, "Remove from the team")
        expect(window).to_contain_text("After: Not in the team")
        press(window, "Change now")
        it.closed()
        it.said("Changed.")
        expect(it.row("@sam")).to_have_count(0)

    def left():
        """The text with its reason, wherever somebody chooses or writes."""
        box = their.get_by_role("group", name="Unsent text")
        expect(box).to_contain_text("You can no longer act for @team")
        expect(box.locator("blockquote")).to_have_text(text)
        return box

    # Sam does nothing, and the page finds out by itself.
    write()
    remove()
    at(sam, "/publish", "Choose a profile")
    expect(their).to_contain_text("You can no longer use this profile.")
    box = left()
    inspect(sam)
    press(box, "Copy")
    expect(box.get_by_role("status")).to_have_text("Copied.")
    # Neither the page nor the bearer from before can publish for the team.
    call(sam, "POST", "/browser", {"action": "open", "membership": team}, status=404)
    body = {"status": text, "visibility": "public"}
    call(sam, "POST", "/api/v1/statuses", body, status=401, bearer=bearer)
    sam.reload()
    at(sam, "/publish", "Write")
    left()
    expect(their.locator(".letter")).to_contain_text("From @sam")
    expect(their.locator(".letter textarea")).to_have_value("")
    # A new membership is another one. The old text does not slip into it.
    it.join("Editor")
    sam.goto(FEDIS + "/publish")
    expect(their.locator(".letter")).to_contain_text("From @team")
    expect(their.locator(".letter textarea")).to_have_value("")
    press(left(), "Discard draft")
    other.said("Draft discarded.")
    expect(their.get_by_role("group", name="Unsent text")).to_have_count(0)
    press(sam.locator("main ~ div"), "Undo")
    press(left(), "Discard draft")
    sam.reload()
    at(sam, "/publish", "Write")
    expect(their.get_by_role("group", name="Unsent text")).to_have_count(0)

    # Without a live connection only the button finds out. The first press learns that
    # the access has ended and the second that there is no other.
    sam.add_init_script("""window.WebSocket = class extends EventTarget {
        close() {} send() {} }""")
    write()
    remove()
    at(sam, "/publish", "Write")
    press(their, "Post publicly")
    expect(their).to_contain_text("That didn't go through. Try again.")
    press(their, "Post publicly")
    expect(their).to_contain_text("You can no longer use this profile.")
    left()
    assert world.sql(posts) == "0", "a text went out for a lost profile"

    # Somebody who may not publish any more still finds the text.
    press(their, re.compile("^@sam"))
    it.visit(other)
    it.join("Editor")
    write()
    seat = """(SELECT m.id FROM fedis.account_memberships m JOIN fedis.users u
        ON u.id=m.user_id JOIN fedis.accounts a ON a.id=m.account_id
        WHERE u.email='sam@one.test' AND a.username='team')"""
    world.sql(f"""INSERT INTO fedis.membership_permissions
        SELECT {seat},p,false FROM unnest('{{publish_public,publish_unlisted}}'::text[]) p""")
    press(their, "Post publicly")
    expect(their).to_contain_text("That didn't go through. Try again.")
    press(their, "Post publicly")
    other.said(
        "An owner has changed what you can do for @team. You can no longer: "
        "write public posts; write quiet public posts."
    )
    box = their.get_by_role("group", name="Unsent text").filter(
        has_text="Your role on @team doesn't allow this."
    )
    expect(box.locator("blockquote")).to_have_text(text)
    inspect(sam)
    assert world.sql(posts) == "0", "a text went out without the right"

    # The page about the team disappears with the access as well.
    fresh = sam.context.new_page()
    fresh.goto(FEDIS + TEAM)
    at(fresh, TEAM, "Team")
    expect(fresh.get_by_role("main")).to_contain_text("Who can act for @team.")
    remove()
    at(fresh, TEAM, "Choose a profile")
    expect(fresh.get_by_role("main")).to_contain_text(
        "You can no longer use this profile."
    )

    # Somebody without any profile still finds an invitation from before.
    it.invite()
    world.sql("""DELETE FROM fedis.account_memberships m USING fedis.users u,
        fedis.accounts a WHERE u.id=m.user_id AND a.id=m.account_id
        AND u.email='sam@one.test' AND a.username='sam'""")
    fresh.reload()
    at(fresh, TEAM, "Choose a profile")
    main = fresh.get_by_role("main")
    expect(main).to_contain_text("You have no profile on this server right now.")
    fresh.route("**/session", lambda route: route.abort())
    press(main, "Show invitations")
    expect(notice_of(fresh)).to_have_text("Fedis isn't answering.")
    fresh.unroute_all()
    press(main, "Show invitations")
    expect(main.get_by_role("listitem").first).to_contain_text("As: Manager")
    inspect(fresh)
    press(main, "Accept the invitation of @team")
    at(fresh, TEAM, "Team")
    expect(main).to_contain_text("Who can act for @team.")
    expect(main).to_contain_text("Your role: Manager")


# Runs in the page of the member. Each entry returns whether Fedis permitted it.
PROBE = """async ([bearer, ids, png]) => {
    const team = async body => {
        const page = await (await fetch("/session")).text();
        const token = /name="csrf" value="([^"]+)"/.exec(page)[1];
        return fetch("/team", {method: "POST", body: JSON.stringify(body),
            headers: {"Content-Type": "application/json", "X-CSRF-Token": token}});
    };
    const send = (method, path, body) => fetch("/api" + path, {method,
        headers: {Authorization: `Bearer ${bearer}`,
            ...(body && !(body instanceof FormData) && {"Content-Type": "application/json"})},
        body: body instanceof FormData ? body : body && JSON.stringify(body)});
    const write = (visibility, more) =>
        send("POST", "/v1/statuses", {status: "A probe", visibility, ...more});
    const change = id => send("PUT", `/v1/statuses/${id}`, {status: "Changed " + Math.random()});
    const read = id => send("GET", `/v1/statuses/${id}`);
    const file = new FormData();
    file.append("file", new Blob([Uint8Array.fromBase64(png)], {type: "image/png"}));
    const {profile, member} = ids;
    const named = new FormData();
    named.append("display_name", "Team");
    const probes = {
        public: () => write("public"),
        editPublic: () => change(ids.public),
        quiet: () => write("unlisted"),
        editQuiet: () => change(ids.unlisted),
        files: () => send("POST", "/v2/media", file),
        readFollowers: () => read(ids.private),
        writeFollowers: () => write("private"),
        readPrivate: () => read(ids.direct),
        writePrivate: () => write("direct", {recipient_ids: [ids.alex]}),
        react: () => send("POST", `/v1/statuses/${ids.open}/favourite`),
        boostPublic: () => send("POST", `/v1/statuses/${ids.open}/reblog`),
        boostQuiet: () => send("POST", `/v1/statuses/${ids.quiet}/reblog`),
        profile: () => send("PATCH", "/v1/accounts/update_credentials", named),
        follow: () => send("POST", `/v1/accounts/${ids.alex}/follow`),
        block: () => send("POST", `/v1/accounts/${ids.sam}/mute`),
        inbox: () => send("PATCH", "/v2/notifications/policy", {for_new_accounts: "accept"}),
        report: () => send("POST", "/v1/reports", {account_id: ids.sam, comment: "A probe"}),
        invite: () => team({action: "invite", profile, handle: "bea", role: "editor", preview: true}),
        members: () => team({action: "change", profile, membership: member,
            operation: "manager", preview: true}),
        owners: () => team({action: "change", profile, membership: member,
            operation: "owner", preview: true}),
    };
    const found = {};
    for (const [name, probe] of Object.entries(probes)) {
        const {status} = await probe();
        found[name] = status;
    }
    return found;
}"""
SAID = """() => Object.fromEntries(["can", "cannot"].map(id =>
    [id, [...document.querySelectorAll(`#${id} [data-ability]`)].map(li => li.dataset.ability)]))"""


def prove_rights(world, browser, roles=("editor", "manager", "owner")):
    """Compare what the page says about each permission with what Fedis permits."""
    world.invite("bea", "bea")
    world.sql("""UPDATE fedis.users SET state='active',handoff_digest=NULL,
        handoff_expires_at=NULL WHERE email='bea@one.test'""")
    it = begin_with_team(world, browser)
    jo, sam, other = it.page, it.other.page, it.other
    it.enter(it)
    it.enter(other)
    it.join()

    ids = {
        name: world.sql(f"SELECT id FROM fedis.accounts WHERE username='{name}'")
        for name in ("alex", "sam", "team")
    }
    ids["profile"] = ids["team"]
    ids["open"], ids["quiet"] = (
        world.posts["alex", "public"],
        world.posts["alex", "unlisted"],
    )
    bearer = act(jo)["access_token"]
    for audience in AUDIENCES:
        body = {"status": f"team probes {audience}", "visibility": audience}
        if audience == "direct":
            body["recipient_ids"] = [ids["alex"]]
        answer = call(jo, "POST", "/api/v1/statuses", body, bearer=bearer)
        ids[audience] = answer["id"]
    roster = post(jo, "/team", {"action": "list", "profile": ids["team"]})
    for one in roster["members"]:
        name = (one["invited_as"] or {}).get("username")
        if name == "sam":
            seat = one["membership"]
        elif not one["current"]:
            ids["member"] = one["membership"]
    square = base64.b64encode(png(8, 8, (90, 120, 160))).decode()
    team = membership(act(sam), "team")
    tried = {}

    def change(**wanted):
        body = {"profile": ids["team"], "membership": seat} | wanted
        return post(jo, "/team", body)

    def check(situation):
        """The page of Sam and the API have to agree about everything."""
        world.sql("DELETE FROM fedis.abuse_counts")
        sam.goto(FEDIS + TEAM)
        at(sam, TEAM, "Team")
        said = sam.evaluate(SAID)
        assert not set(said["can"]) & set(said["cannot"])
        assert len(said["can"]) + len(said["cannot"]) == 21, situation
        found = sam.evaluate(PROBE, [act(sam, team)["access_token"], ids, square])
        for ability, status in found.items():
            assert status in (200, 202, 403, 404), (
                f"{situation}: {ability} got {status}"
            )
            permitted = status in (200, 202)
            promised = ability in said["can"]
            assert permitted == promised, (
                f"{situation}: {ability} is {status}, but the page says {promised}"
            )
            tried.setdefault(ability, set()).add(permitted)
        return said["can"]

    permissions = [
        *("upload_media", "publish_public", "publish_unlisted", "edit_public"),
        *("edit_unlisted", "edit_profile", "manage_interactions", "submit_reports"),
        *("manage_notifications", "manage_follows", "manage_blocks"),
        *("read_followers_only", "read_direct", "send_direct", "invite"),
        *("manage_memberships", "transfer_ownership", "delete_account"),
    ]
    for role in roles:
        # Only an owner can lose the last four.
        count = 18 if role == "owner" else 14
        if it.seat() != role:
            change(action="change", operation=role)
        usual = check(role)
        for permission in permissions[:count]:
            allowed = change(
                action="exception", permission=permission, setting="allow", preview=True
            )["changes"]
            rights = allowed[0]["before"]["permissions"]
            setting = "deny" if permission in rights else "allow"
            change(action="exception", permission=permission, setting=setting)
            differs = check(f"{role}, {setting} {permission}") != usual
            # An editor cannot write in private without reading there.
            alone = role == "editor" and permission == "send_direct"
            assert differs != alone, f"{role}: {permission} changes nothing"
            change(action="exception", permission=permission, setting="inherit")
    if role != "owner":
        return
    assert len(tried) == 20
    assert all(seen == {True, False} for seen in tried.values()), tried
    # Fedis cannot delete a profile yet, and the words say so.
    expect(other.main.locator("#can [data-ability=end]")).to_have_text(
        "delete the profile once Fedis offers that"
    )


class Device:
    """What a person holds next to the computer. Only Chromium simulates it."""

    def __init__(self, world, page, passkey):
        self.world, self.page = world, page
        self.cdp, self.key = admin.virtual_passkeys(page)
        self.hold(passkey)

    def hold(self, credential):
        self.cdp.send("WebAuthn.addCredential", self.key | {"credential": credential})

    def touches(self, on):
        """Decide whether somebody answers."""
        send = "WebAuthn.setAutomaticPresenceSimulation"
        self.cdp.send(send, self.key | {"enabled": on})

    def swap(self, credential=None, roaming=False):
        """Take another one."""
        self.cdp.send("WebAuthn.removeVirtualAuthenticator", self.key)
        if roaming:
            self.key = connect_key(self.cdp)
        else:
            self.key = admin.virtual_passkeys(self.page)[1]
        if credential:
            # Fedis takes a counter that stands still for a copy.
            count = credential["signCount"] + 1000
            self.hold(credential | {"signCount": count})

    def newest(self):
        found = self.cdp.send("WebAuthn.getCredentials", self.key)["credentials"][-1]
        hide(found["privateKey"])
        return found

    def late(self, statement):
        """Let the time be over when the next request arrives here."""

        def pause(route):
            response = route.fetch()
            self.world.sql(statement)
            route.fulfill(response=response)

        self.page.route("**/passkeys", pause, times=1)


def signs_in(world, browser, person, key=None):
    """Use the password and one second step in a browser that knows nobody."""
    page = new_context(world, browser).new_page()
    page.goto(FEDIS)
    if key:
        cdp = page.context.new_cdp_session(page)
        cdp.send("WebAuthn.enable")
        connect_key(cdp, key)
    enter_password(page, person.email, person.password)
    if key:
        expect(page.get_by_label("Code from your")).to_be_focused()
        press(page, "Use a security key instead")
    else:
        enter_code(page, one_time_code(person))
    signed_in(page)
    page.context.close()


def add_ways(world, browser):
    """Add a passkey and a password, give up at every step and use them elsewhere."""
    it = begin_with_access(world, browser)
    page, main, sam = it.page, it.main, it.person
    world.sql(f"""UPDATE fedis.users SET totp=NULL,totp_step=NULL,active_password=NULL
        WHERE email='{sam.email}'""")
    device = Device(world, page, sam.passkey)
    page.goto(FEDIS + ACCESS)
    press(page, "Sign in with a passkey")
    at(page, ACCESS, METHODS)
    expect(main).to_contain_text("You have only one way to sign in.")
    expect(main).to_contain_text("You have no recovery codes.")
    rows = main.get_by_role("listitem")

    # A device that has one already, a person who leaves and an answer that is late
    press(main, "Add a passkey")
    window = it.dialog("Add a passkey")
    inspect(page)
    window.get_by_label("Name").fill("Phone")
    alert = window.get_by_role("alert")
    press(window, "Create passkey")
    expect(alert).to_contain_text("No passkey was created.")
    device.swap()
    device.touches(False)
    press(window, "Create passkey")
    expect(window.get_by_role("status")).to_be_visible()
    page.keyboard.press("Escape")
    it.closed()
    expect(main.get_by_role("button", name="Add a passkey")).to_be_focused()
    press(main, "Add a passkey")
    window.get_by_label("Name").fill("Phone")
    device.touches(True)
    device.late("UPDATE fedis.passkey_challenges SET expires_at=now()")
    press(window, "Create passkey")
    expect(alert).to_contain_text("This passkey wasn't added in time.")
    count = f"""SELECT count(*) FROM fedis.passkeys k JOIN fedis.users u
        ON u.id=k.user_id WHERE email='{sam.email}'"""
    assert world.sql(count) == "1"
    press(window, "Create passkey")
    it.said("Passkey added. You can sign in with it now.")
    phone = rows.filter(has_text="Phone")
    expect(phone).to_contain_text("Added ")
    expect(main).not_to_contain_text("You have only one way")
    passkey = device.newest()
    friend = new_context(world, browser).new_page()
    friend.goto(FEDIS)
    Device(world, friend, passkey)
    press(friend, "Sign in with a passkey")
    signed_in(friend)
    friend.context.close()
    device.swap(passkey)

    # A password needs a passkey login of the last minutes and then a second step.
    it.outdate()
    sam.password = hide("a synthetic password " + secrets.token_hex(8))
    press(main, "Set a password")
    window = it.dialog("Set a password")
    inspect(page)
    field = window.get_by_label("Password", exact=True)
    expect(field).to_be_focused()
    field.fill("correct horse battery staple")
    window.get_by_label("Show the password").check()
    expect(field).to_have_attribute("type", "text")
    window.get_by_label("Show the password").uncheck()
    field.press("Enter")
    login = it.dialog("Confirm that it's you")
    expect(login).to_contain_text("Only a passkey permits a new password.")
    expect(login.get_by_role("button", name="Use a passkey")).to_be_focused()
    expect(login.get_by_role("button", name="password")).to_have_count(0)
    page.keyboard.press("Escape")
    it.closed(1)
    press(window, "Continue with an authenticator app")
    device.touches(False)
    press(login, "Use a passkey")
    expect(login.get_by_role("status")).to_be_visible()
    page.keyboard.press("Escape")
    it.closed(1)
    device.touches(True)
    field.press("Enter")
    press(login, "Use a passkey")
    alert = window.get_by_role("alert")
    expect(alert).to_contain_text("too short, too long or too common")
    field.fill(sam.password)
    field.press("Enter")

    def secret():
        shown = window.locator("code")
        expect(shown).to_be_visible()
        return hide(shown.text_content().replace(" ", "").strip())

    # Staged, the password opens nothing in another browser.
    earlier = secret()
    inspect(page)
    it.keep()
    stranger = new_context(world, browser).new_page()
    stranger.goto(FEDIS)
    enter_password(stranger, sam.email, sam.password)
    expect(stranger.get_by_role("alert")).to_contain_text("don't match")
    stranger.context.close()
    code = window.get_by_label("Code from the app")
    code.fill("no code")
    code.press("Enter")
    expect(alert).to_contain_text("This code doesn't work.")
    expect(code).to_be_focused()
    it.outdate()
    sam.seed, sam.step = earlier, 0
    code.fill(one_time_code(sam))
    code.press("Enter")
    expect(alert).to_contain_text("This wasn't confirmed in time.")
    expect(field).to_have_value(sam.password)
    page.keyboard.press("Escape")
    it.closed()
    assert earlier not in page.content()
    expect(main).to_contain_text("You have no password.")
    press(main, "Set a password")
    expect(field).to_have_value("")
    field.fill(sam.password)
    field.press("Enter")
    press(login, "Use a passkey")
    sam.seed, sam.step = secret(), 0
    assert sam.seed != earlier
    # The answer gets lost, and the same code cannot count twice.
    page.evaluate(LOSE.replace("/api/v1/statuses", "/totp"))
    code.fill(one_time_code(sam))
    code.press("Enter")
    expect(alert).to_have_text("Fedis isn't answering.")
    code.press("Enter")
    expect(alert).to_contain_text("An answer got lost, so this may already work.")
    page.keyboard.press("Escape")
    it.closed()
    app = rows.filter(has_text="Authenticator app")
    expect(app).to_have_count(1)
    signs_in(world, browser, sam)

    # One after the other goes, but never the last one.
    press(phone, "Remove Phone")
    it.answer("Remove Phone?", "Remove", "Removed.")
    press(main, "Remove Passkey without a name")
    it.answer("Remove Passkey without", "Remove", "Removed.")
    expect(main).to_contain_text("You have no passkey yet.")
    expect(main).to_contain_text("Add a passkey first.")
    press(app, "Remove Authenticator app")
    window = it.dialog("Remove Authenticator app?")
    expect(window).to_contain_text("your password goes with it")
    press(window, "Remove")
    it.said("This is your last way to sign in. Add another one first.")
    expect(app).to_have_count(1)
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.reload()
    at(page, ACCESS, "Anmeldung und Zugriff")
    inspect(page)
    it.keep()


def add_key(world, browser):
    """Jo has a passkey and a password with an app. A security key comes along."""
    it = begin_with_access(world, browser, "jo")
    page, main, jo = it.page, it.main, it.person
    device = Device(world, page, jo.passkey)
    page.goto(FEDIS + ACCESS)
    press(page, "Sign in with a passkey")
    at(page, ACCESS, METHODS)
    change = "Change password or add a second step"
    press(main, change)
    window = it.dialog(change)
    window.get_by_label("Password", exact=True).fill(jo.password)
    press(window, "Continue with a security key")
    name = window.get_by_label("Name")
    expect(name).to_be_focused()
    inspect(page)
    alert = window.get_by_role("alert")
    press(window, "Add security key")
    # The device beside it is already a passkey.
    expect(alert).to_contain_text("The security key wasn't added.")
    device.swap(roaming=True)
    device.late("""UPDATE fedis.browser_sessions
        SET authenticated_at=authenticated_at-interval '5 minutes'
        WHERE user_id IS NOT NULL""")
    press(window, "Add security key")
    expect(alert).to_contain_text("This wasn't confirmed in time.")
    device.swap(jo.passkey)
    press(window, "Continue with a security key")
    press(it.dialog("Confirm that it's you"), "Use a passkey")
    expect(name).to_be_visible()
    name.fill("Key ring")
    device.swap(roaming=True)
    press(window, "Add security key")
    it.said("Your password works now, together with your security key.")
    rows = main.get_by_role("listitem")
    expect(rows.filter(has_text="Authenticator app")).to_have_count(1)
    signs_in(world, browser, jo, device.newest())
    signs_in(world, browser, jo)

    press(rows.filter(has_text="Key ring"), "Rename Key ring")
    window = it.dialog("Name this key")
    expect(window.get_by_label("Name")).to_be_focused()
    expect(window.get_by_label("Name")).to_have_value("Key ring")
    window.get_by_label("Name").fill("Drawer")
    window.get_by_label("Name").press("Enter")
    it.said("Saved.")
    key = rows.filter(has_text="Drawer")
    press(key, "Remove Drawer")
    it.answer("Remove Drawer?", "Remove", "Removed.")
    expect(key).to_have_count(0)
    expect(main).to_contain_text("Your password works together")
    press(main, "Remove password")
    it.answer("Remove your password?", "Remove", "Removed.")
    expect(main).to_contain_text("You have no password.")
    it.keep()


RECOVER = "/recover"
LOST = "Recover access"


def begin_with_recovery(world, browser):
    """Give Sam recovery codes and an empty computer. Return the steps."""
    sam = world.people["sam"]
    codes = [hide(secrets.token_hex(32)) for _ in range(3)]
    digests = ",".join(f"sha256('{code}')" for code in codes)
    world.sql(f"""UPDATE fedis.users SET recovery_codes=ARRAY[{digests}]
        WHERE email='{sam.email}'""")
    return recovering(world, new_context(world, browser), sam, codes)


def recovering(world, context, person, codes):
    """The steps of somebody who has lost every device but kept the codes"""

    def visit():
        page = context.new_page()
        page.goto(FEDIS + RECOVER)
        at(page, RECOVER, LOST)
        return page

    def ask(page, email=person.email):
        """Ask for the email. The answer never tells who has a login."""
        page.get_by_label("Email address").fill(email)
        press(page, "Send me an email")
        expect(page.get_by_label("Code from the email")).to_be_focused()
        said = page.get_by_role("main").get_by_role("status")
        expect(said).to_contain_text("If this address belongs")

    def mailed():
        """Let one email leave and return its code."""
        admin.stages.put("ok")
        return hide(admin.received.get(timeout=30)[1])

    def enter(page, link, code):
        # People copy from the email and type from paper.
        page.get_by_label("Code from the email").fill(f" {link}")
        page.get_by_label("Recovery code").fill(f"{code[:32]} {code[32:].upper()}")
        press(page, "Continue")

    def refused(page, link, code):
        enter(page, link, code)
        alert = page.get_by_role("main").get_by_role("alert")
        expect(alert).to_contain_text("These codes don't work together.")
        # Only then is the attempt over.
        expect(page.get_by_role("button", name="Send me another email")).to_be_enabled()

    def count(what, where=""):
        """Count something of this person."""
        return world.sql(f"""SELECT count(*) FROM fedis.{what} x JOIN fedis.users u
            ON u.email='{person.email}' {where}""")

    def left():
        return world.sql(f"""SELECT cardinality(recovery_codes) FROM fedis.users
            WHERE email='{person.email}'""")

    return SimpleNamespace(
        sam=person,
        codes=codes,
        context=context,
        visit=visit,
        ask=ask,
        mailed=mailed,
        enter=enter,
        refused=refused,
        count=count,
        left=left,
    )


def ask_for_access(world, browser):
    """Ask as somebody and as nobody, enter codes that are no longer good and give up."""
    it = begin_with_recovery(world, browser)
    page = it.context.new_page()
    main = page.get_by_role("main")
    page.goto(FEDIS)
    page.get_by_role("link", name="I can't sign in any more").press("Enter")
    at(page, RECOVER, LOST)
    if not page.evaluate("'parseCreationOptionsFromJSON' in PublicKeyCredential"):
        expect(main).to_contain_text("This browser can't create passkeys.")
        return
    inspect(page)

    # Nobody, somebody without codes and Sam get the same answer.
    answers = []
    for email in ("nobody@one.test", "alex@one.test", "sam@one.test"):
        it.ask(page, email)
        answers.append(main.inner_text())
        if email != it.sam.email:
            assert world.sql("SELECT count(*) FROM fedis.mail_outbox") == "0"
            press(page, "Send me another email")
            expect(page.get_by_label("Email address")).to_have_value(email)
    assert len(set(answers)) == 1, "an answer tells who has a login"
    inspect(page)
    first = it.mailed()

    # Another tab, because the first one was closed. The second email ends the first.
    page.close()
    page = it.visit()
    main = page.get_by_role("main")
    press(page, "I have the email already")
    expect(page.get_by_label("Email address")).to_be_focused()
    expect(main.get_by_role("status")).to_have_count(0)
    page.get_by_label("Email address").fill(it.sam.email)
    it.refused(page, first, secrets.token_hex(32))
    inspect(page)
    press(page, "Send me another email")
    it.ask(page)
    second = it.mailed()
    it.refused(page, first, it.codes[0])
    it.refused(page, secrets.token_hex(32), it.codes[0])
    world.sql("UPDATE fedis.users SET recovery_deadline=now()")
    it.refused(page, second, it.codes[0])
    assert it.left() == "3", "a refused attempt has used up a code"

    # Right codes only permit the next step. Giving up ends that as well.
    press(page, "Send me another email")
    it.ask(page)
    it.enter(page, it.mailed(), it.codes[0])
    expect(main.get_by_text("Both codes are right.")).to_be_focused()
    assert it.left() == "2"
    inspect(page)
    hidden.update(cookie["value"] for cookie in it.context.cookies())
    kept = page.evaluate(KEPT)
    assert not any(secret in kept for secret in hidden), "a secret is kept"
    pending = "SELECT count(*) FROM fedis.recovery_interactions"
    assert world.sql(pending) == "1"
    press(page, "Cancel")
    expect(page.get_by_label("Email address")).to_be_focused()
    assert world.sql(pending) == "0"
    page.reload()
    expect(page.get_by_role("button", name="Send me an email")).to_be_visible()

    # Somebody whose browser still knows them decides before it forgets them.
    member = elsewhere(world, browser, "sam")[0]
    member.goto(FEDIS + RECOVER)
    at(member, RECOVER, LOST)
    main = member.get_by_role("main")
    expect(main.get_by_role("link")).to_have_attribute("href", ACCESS)
    inspect(member)
    press(member, "Sign out and recover access")
    expect(notice_of(member)).to_have_text("You signed out of this browser.")
    expect(member).to_have_url(FEDIS + RECOVER)
    expect(member.get_by_label("Email address")).to_be_visible()


def give_access(world, browser):
    """Use the pages of the server, and answer an app without any script."""
    world.sql("UPDATE fedis.instance SET public_signup=true")
    page = new_context(world, browser).new_page()
    lost = page.get_by_role("link", name="I can't sign in any more")
    for path, title in (
        ("/signup", "Create an account on one.test"),
        ("/enroll", "Create your passkey"),
    ):
        page.goto(FEDIS + path)
        expect(page.get_by_role("heading", level=1)).to_have_text(title)
        # The hidden step has to pass as well.
        page.evaluate("document.getElementById('verify').hidden = false")
        inspect(page)
    expect(lost).to_have_attribute("href", RECOVER)
    # Somebody who has signed in there needs no link.
    page.evaluate("document.getElementById('login').hidden = true")
    expect(lost).to_have_count(0)
    page.goto(FEDIS)
    sign_in(page, world.people["sam"])
    callback = "urn:ietf:wg:oauth:2.0:oob"
    app = {
        "client_name": "<b>App</b> & more",
        "redirect_uris": callback,
        "scopes": "read write:statuses push",
    }
    client = call(page, "POST", "/api/v1/apps", app)
    hide(client["client_secret"])
    asked = {
        "response_type": "code",
        "client_id": client["client_id"],
        "redirect_uri": callback,
        "scope": app["scopes"],
        "code_challenge": "a" * 42 + "A",
        "code_challenge_method": "S256",
    }

    def ask(more=None):
        page.goto(f"{FEDIS}/oauth/authorize?{urlencode(asked | (more or {}))}")
        hide(page.url.split("/")[-1])

    ask({"prompt": "login"})
    expect(page.get_by_role("heading", level=1)).to_have_text("Sign in")
    inspect(page)
    # An app opens this page, perhaps for somebody who has lost the passkey.
    lost.press("Enter")
    at(page, RECOVER, LOST)

    for button, title in (
        ("Deny", "The app gets no access"),
        ("Approve", "Copy this code into the app"),
    ):
        ask()
        expect(page.get_by_role("heading", level=1)).to_have_text(
            "Give <b>App</b> & more access?"
        )
        expect(page.get_by_text("It can then")).to_have_text(
            "It can then read, write and change, and receive alerts"
            " for the profile you choose."
        )
        typeface = "document.fonts.ready.then(() => document.fonts.check('16px \"Atkinson Hyperlegible Next\"'))"
        assert page.evaluate(typeface), "the typeface is missing"
        inspect(page)
        plain = new_context(world, browser, java_script_enabled=False)
        plain.add_cookies(page.context.cookies())
        still = plain.new_page()
        still.goto(page.url)
        if button == "Approve":
            still.get_by_label("@sam").check()
        still.get_by_role("button", name=button, exact=True).click()
        expect(still.get_by_role("heading", level=1)).to_have_text(title)
        hide(still.locator("code").inner_text())
        plain.close()
    codes = "SELECT count(*) FROM fedis.authorization_codes"
    assert world.sql(codes) == "1"


def recover(world, browser):
    """Lose everything, close the tab at every step and come back with one passkey."""
    it = begin_with_recovery(world, browser)
    sam = it.sam
    world.sql(f"""INSERT INTO fedis.oauth_applications(client_id,secret_digest,name,
            callbacks,scopes)
        VALUES('app',sha256('app'),'App','{{https://a.test/}}','{{read}}');
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,
            application_id,grant_generation,callback,scopes)
        SELECT sha256('token'),sha256('used'),m.id,a.id,0,'https://a.test/','{{read}}'
        FROM fedis.oauth_applications a, fedis.account_memberships m
        JOIN fedis.users u ON u.id=m.user_id
        WHERE a.name='App' AND u.email='{sam.email}'""")
    old = elsewhere(world, browser, "sam")[0]
    old.goto(FEDIS + "/home")
    at(old, "/home", "Home")
    mine = "WHERE x.user_id=u.id"
    roles = f"""SELECT string_agg(concat_ws(':',m.account_id,m.role),','
        ORDER BY m.id) FROM fedis.account_memberships m JOIN fedis.users u
        ON u.id=m.user_id WHERE u.email='{sam.email}'"""
    before = world.sql(roles)
    browsers = it.count("browser_grants", mine)
    old_keys = world.sql(
        "SELECT string_agg(credential_id::text,',') FROM fedis.passkeys"
    )

    # The tab with the right codes closes. They are used up, but the next one goes on.
    page = it.visit()
    it.ask(page)
    link = it.mailed()
    it.enter(page, link, it.codes[0])
    expect(page.get_by_text("Both codes are right.")).to_be_focused()
    page.close()
    stranger = new_context(world, browser).new_page()
    stranger.goto(FEDIS + RECOVER)
    press(stranger, "I have the email already")
    stranger.get_by_label("Email address").fill(sam.email)
    it.refused(stranger, link, it.codes[0])
    it.refused(stranger, link, it.codes[1])
    stranger.context.close()

    # Whoever comes back too late begins again with another code.
    page = it.visit()
    admin.virtual_passkeys(page)
    expect(page.get_by_text("Both codes are right.")).to_be_visible()
    world.sql("UPDATE fedis.recovery_interactions SET expires_at=now()")
    press(page, "Create passkey")
    main = page.get_by_role("main")
    expect(main.get_by_role("alert")).to_contain_text("This recovery has ended.")
    it.ask(page)
    it.enter(page, it.mailed(), it.codes[1])

    # Nothing ends before the new passkey is used, even if the tab closes again.
    ready = page.get_by_text("Your new passkey is ready.")
    press(page, "Create passkey")
    expect(ready).to_be_visible()
    inspect(page)
    page.close()
    page = it.visit()
    main = page.get_by_role("main")
    # A device that has one of the old passkeys takes no second one.
    device = Device(world, page, sam.passkey)
    press(page, "Create passkey")
    alert = main.get_by_role("alert")
    expect(alert).to_contain_text("No passkey was created.")
    device.swap()
    press(page, "Create passkey")
    ready = page.get_by_text("Your new passkey is ready.")
    expect(ready).to_be_visible()
    current = "SELECT string_agg(credential_id::text,',') FROM fedis.passkeys"
    assert world.sql(current) == old_keys, "a passkey has changed too early"
    assert (it.count("browser_grants", mine), it.left()) == (browsers, "1")
    old.reload()
    at(old, "/home", "Home")
    press(page, "Use it and end everything else")
    done = page.get_by_text("Everything else has ended.")
    expect(done).to_be_focused()
    assert it.mailed() == "notice"
    inspect(page)

    # Browsers, apps and old ways to sign in are gone. The profiles are still Sam's.
    assert world.sql(roles) == before
    for what in ("browser_grants", "browser_sessions"):
        assert it.count(what, mine) == "0", what
    apps = "WHERE x.membership_id IN (SELECT id FROM fedis.account_memberships WHERE user_id=u.id)"
    assert it.count("user_tokens", apps) == "0"
    assert it.count("passkeys", mine) == "1"
    assert it.left() == "0"
    assert (
        world.sql(f"""SELECT active_password IS NULL AND totp IS NULL FROM fedis.users
            WHERE email='{sam.email}'""")
        == "t"
    )
    old.reload()
    expect(old.get_by_role("form", name="Sign in")).to_be_visible()
    enter_password(old, sam.email, sam.password)
    expect(old.get_by_text("This email address and password don't")).to_be_visible()
    press(old, "Use a passkey instead")
    Device(world, old, sam.passkey)
    press(old, "Sign in with a passkey")
    expect(old.get_by_text("This passkey doesn't work here.")).to_be_visible()

    # The new passkey leads to new recovery codes.
    expect(main.get_by_role("link", name="I can't sign in any more")).to_have_count(0)
    press(main, "Sign in with a passkey")
    at(page, ACCESS, METHODS)
    expect(main).to_contain_text("You have only one way to sign in.")
    expect(main).to_contain_text("You have no recovery codes.")
    press(main, "Create recovery codes")
    window = page.get_by_role("dialog", name="Your recovery codes")
    expect(window.locator("code")).to_have_count(10)
    hidden.update(window.locator("code").all_inner_texts())
    press(window, "I have saved them")
    expect(main).to_contain_text("10 codes are left.")
    hide(device.newest()["credentialId"])
    hidden.update(cookie["value"] for cookie in it.context.cookies())
    kept = page.evaluate(KEPT)
    assert not any(secret in kept for secret in hidden), "a secret is kept"


def photo(page):
    """Take a landscape photo with 48 megapixels that a phone has turned upright."""
    data = bytearray(base64.b64decode(page.evaluate(PHOTO)))

    def entry(tag, kind, count, value):
        return struct.pack("<HHI", tag, kind, count) + value.ljust(4, b"\0")

    # The camera, the rotation and where it was. The offsets count from the header.
    camera = b"SecretCam\0"
    first = 8 + 2 + 3 * 12 + 4
    place = first + len(camera)
    tiff = b"II*\0" + struct.pack("<IH", 8, 3)
    tiff += entry(0x010F, 2, len(camera), struct.pack("<I", first))
    tiff += entry(0x0112, 3, 1, struct.pack("<H", 6))
    tiff += entry(0x8825, 4, 1, struct.pack("<I", place)) + bytes(4) + camera
    tiff += struct.pack("<H", 2) + entry(1, 2, 2, b"N\0")
    tiff += entry(2, 5, 3, struct.pack("<I", place + 2 + 2 * 12 + 4)) + bytes(4)
    tiff += struct.pack("<6I", 48, 1, 12, 1, 30, 1)
    exif = b"Exif\0\0" + tiff
    data[2:2] = b"\xff\xe1" + (len(exif) + 2).to_bytes(2) + exif
    return bytes(data)


def transparent():
    """Draw a red square in the middle of nothing."""
    rows = b"".join(
        b"\0"
        + b"".join(
            bytes((200, 40, 40, 255 if 20 <= x < 60 and 20 <= y < 60 else 0))
            for x in range(80)
        )
        for y in range(80)
    )
    data = png(80, 80, (0, 0, 0))
    head = data[:25] + b"\x06" + data[26:29]
    check = zlib.crc32(head[12:29]).to_bytes(4)
    image = zlib.compress(rows)
    body = len(image).to_bytes(4) + b"IDAT" + image
    body += zlib.crc32(b"IDAT" + image).to_bytes(4)
    return head + check + body + data[-12:]


@contextmanager
def weigh(world):
    """Watch how much memory all processes of the browsers need meanwhile."""
    command = """while :; do awk '/^(anon|shmem) /{s+=$2} END{print s}' \
        /sys/fs/cgroup/memory.stat; sleep 0.02; done"""
    watcher = subprocess.Popen(
        ["docker", "exec", world.browsers, "sh", "-c", command],
        stdout=subprocess.PIPE,
        text=True,
    )
    first = int(watcher.stdout.readline())
    result = SimpleNamespace(peak=0)
    seen = [first]
    reader = threading.Thread(target=lambda: seen.extend(map(int, watcher.stdout)))
    reader.start()
    try:
        yield result
    finally:
        watcher.kill()
        watcher.wait()
        reader.join()
        result.peak = (max(seen) - first) / 2**20


def begin_with_files(world, browser):
    """Open the composer as Alex. Return the steps that both parts share."""
    page, caller = elsewhere(world, browser, "alex")
    page.context.add_init_script(RECORD)
    main = page.get_by_role("main")
    text = page.get_by_role("textbox", name="Text")
    box = main.get_by_role("group", name="Files", exact=True)
    rows = box.get_by_role("group")
    # What the reading parts have left
    others = world.sql("SELECT max(id) FROM fedis.media")
    drafts = f"""SELECT count(*) FROM fedis.media WHERE state<>'retired'
        AND post_id IS NULL AND id>{others}"""

    def choose(*files):
        with page.expect_file_chooser() as chooser:
            press(main, "Add images or sound")
        chooser.value.set_files(
            [
                {"name": name, "mimeType": kind, "buffer": data}
                for name, kind, data in files
            ]
        )

    def paste():
        if browser.browser_type.name == "chromium":
            page.context.grant_permissions(["clipboard-write"], origin=FEDIS)
        page.evaluate(f"() => {{ window.copied = ({COPY})(); }}")
        text.click()
        page.evaluate("copied")
        page.keyboard.press("ControlOrMeta+v")

    def begin(value):
        world.sql("DELETE FROM fedis.abuse_counts")
        page.goto(FEDIS + "/publish")
        at(page, "/publish", "Write")
        text.fill(value)

    def arrives(count=1):
        words = "The file is ready." if count == 1 else f"All {count} files are ready."
        expect(box.get_by_role("status")).to_contain_text(words, timeout=30_000)

    def left(count):
        admin.wait_for(lambda: world.sql(drafts) == str(count))

    def publish(label="Post publicly"):
        press(main, label)
        expect(page).to_have_url(re.compile(r"/@alex/\d+$"))
        assert world.sql(drafts) == "0", "a file is left over"
        return caller("alex")("GET", f"/statuses/{page.url.rpartition('/')[2]}")

    def discard():
        press(main, "Discard draft")
        press(page.get_by_role("dialog", name="Discard draft?"), "Discard draft")
        expect(rows).to_have_count(0)
        left(0)

    page.goto(FEDIS + "/publish")
    at(page, "/publish", "Choose a profile")
    main.get_by_role("button", name="@alex").press("Enter")
    at(page, "/publish", "Write")
    return SimpleNamespace(
        page=page,
        main=main,
        alert=main.get_by_role("alert"),
        text=text,
        box=box,
        rows=rows,
        choose=choose,
        paste=paste,
        begin=begin,
        arrives=arrives,
        left=left,
        publish=publish,
        discard=discard,
    )


def attach(world, browser):
    """Add files as Alex and look at them as a follower, a stranger and a visitor."""
    world.invite("kim", "kim")
    world.sql("""UPDATE fedis.users SET state='active',handoff_digest=NULL,
        handoff_expires_at=NULL WHERE email='kim@one.test'""")
    readers = [elsewhere(world, browser, name) for name in ("sam", "kim")]
    follower, stranger = (tab for tab, _ in readers)
    visitor = new_context(world, browser).new_page()
    visitor.goto(FEDIS)
    it = begin_with_files(world, browser)
    page, main, text, box, rows = it.page, it.main, it.text, it.box, it.rows
    alert, choose, begin, arrives = it.alert, it.choose, it.begin, it.arrives
    large = photo(page)
    still = {
        "IMG 1.jpg": ("image/jpeg", large),
        "logo.png": ("image/png", transparent()),
        "tea.webp": ("image/webp", base64.b64decode(WEBP)),
        "sky.avif": ("image/avif", base64.b64decode(AVIF)),
    }

    def names():
        labels = [row.get_attribute("aria-label") for row in rows.all()]
        return [label.partition(": ")[2] for label in labels]

    # Four files arrive as JPEG or PNG. None tells where or how it was taken.
    begin("Four pictures")
    choose(*((name, *rest) for name, rest in still.items()))
    expect(rows).to_have_count(4)
    arrives(4)
    assert names() == list(still)
    inspect(page)
    sent = page.evaluate(UPLOADED)
    kinds = [kind for _, kind, *_ in sent]
    assert kinds == ["image/jpeg", "image/png", "image/jpeg", "image/jpeg"], kinds
    for name, _, data, *_ in sent:
        data = base64.b64decode(data)
        assert name == "file" and len(data) < 8 * 2**20
        for secret in (b"Exif", b"SecretCam", b"http://ns.adobe.com"):
            assert secret not in data, "a photo tells too much"
    width, height = sent[0][3:]
    assert (width, height) == (1773, 2364), "the photo is not upright or too large"
    assert sent[1][3:] == [80, 80]

    # The rules apply before anything is sent.
    choose(("fifth.png", "image/png", png(8, 8, (1, 2, 3))))
    expect(alert).to_have_text("fifth.png: A post can have up to 4 files.")
    expect(rows).to_have_count(4)

    # Everybody can describe and order files with the keyboard.
    for row, words in zip(rows.all(), ("Two colors", "Red", "", "Blue sky")):
        row.get_by_role("textbox", name="Description").fill(words)
    last = rows.nth(3).get_by_role("button", name="Move up")
    last.focus()
    for place in (3, 2, 1):
        page.keyboard.press("Enter")
        expect(box.get_by_role("status")).to_contain_text(f"Now file {place} of 4")
        expect(
            rows.nth(place - 1).get_by_role("button", name="Move up")
        ).to_be_focused()
    # At the top nothing happens any more.
    page.keyboard.press("Enter")
    rows.nth(2).get_by_role("button", name="Move down").press("Enter")
    order = ["sky.avif", "IMG 1.jpg", "tea.webp", "logo.png"]
    assert names() == order

    # A reload keeps the files, their order and their descriptions.
    page.reload()
    arrives(4)
    assert names() == order
    expect(rows.first.get_by_role("textbox")).to_have_value("Blue sky")
    for row in rows.all():
        expect(row.locator("img")).to_be_visible()
        assert loaded(row.locator("img"))
    press(main, "To everyone")
    menu = main.get_by_role("group", name="Who can read this")
    menu.get_by_role("button", name=re.compile("^Followers")).press("Enter")
    status = it.publish("Post to followers")
    files = status["media_attachments"]
    assert [one["description"] or "" for one in files] == [
        *("Blue sky", "Two colors", "", "Red")
    ]
    size = files[1]["meta"]["original"]
    assert (size["width"], size["height"]) == (1773, 2364)
    article = show(follower, status["id"])
    image = article.get_by_role("img", name="Two colors")
    expect(image).to_be_visible()

    # Nobody else gets the files, not even with their address.
    world.sql("DELETE FROM fedis.abuse_counts")
    for one in files:
        for address in (one["url"], one["preview_url"]):
            path = urlsplit(address).path
            for (tab, other), name in zip(readers, ("sam", "kim")):
                bearer = act(tab, membership(act(tab), name))["access_token"]
                expected = 200 if name == "sam" else 404
                call(tab, "GET", path, bearer=bearer, status=expected)
            call(visitor, "GET", path, status=404)
    bearer = act(follower)["access_token"]
    colors = [
        follower.evaluate(PIXELS, [urlsplit(one["url"]).path, bearer]) for one in files
    ]
    top, bottom, _ = colors[1]
    assert top[0] > 150 > bottom[0] and bottom[2] > 150 > top[2], "turned wrongly"
    assert colors[3][2][3] == 0, "the transparent corner is gone"

    # Animations and sound stay as they are. Sound goes alone.
    begin("Moving")
    loop = ("loop.gif", "image/gif", gif())
    choose(loop, ("still.png", "image/png", png(40, 30, (9, 99, 9))))
    arrives(2)
    bell = ("bell.wav", "audio/wav", wav())
    choose(bell)
    expect(alert).to_have_text("bell.wav: Sound needs a post of its own.")
    data = page.evaluate(UPLOADED)[0][2]
    assert base64.b64decode(data) == loop[2], "the animation has changed"
    kinds = [one["type"] for one in it.publish()["media_attachments"]]
    assert kinds == ["gifv", "image"], kinds
    begin("Ringing")
    choose(bell)
    arrives()
    inspect(page)
    choose(loop)
    expect(alert).to_have_text("loop.gif: Sound needs a post of its own.")
    assert base64.b64decode(page.evaluate(UPLOADED)[0][2]) == bell[2]
    assert it.publish()["media_attachments"][0]["type"] == "audio"

    # Whatever Fedis cannot take stays here and one sentence says why.
    begin("Refused")
    clip = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom"
    partial_frame, slow, broken = bytearray(gif()), bytearray(gif()), bytearray(gif())
    last = partial_frame.rindex(b"\x2c" + bytes(4))
    partial_frame[last + 5] = 8
    slow[slow.rindex(b"\x21\xf9") + 4 : slow.rindex(b"\x21\xf9") + 6] = b"\xb7\x03"
    # The colors of the last frame make no sense.
    broken[last + 12 : last + 12 + 193] = bytes(193)
    long = bytearray(wav())
    long[28:32] = (100).to_bytes(4, "little")
    choose(
        ("walk.mp4", "video/mp4", clip),
        ("song.mp3", "audio/mpeg", b"ID3\x04" + bytes(40)),
        ("long.wav", "audio/wav", bytes(long)),
        ("wide.gif", "image/gif", gif()[:6] + b"\x01\x02\x01\x02" + gif()[10:]),
        ("partial.gif", "image/gif", bytes(partial_frame)),
        ("slow.gif", "image/gif", bytes(slow)),
    )
    expect(alert).to_have_text(
        [
            "walk.mp4: Fedis can't play videos yet.",
            (
                "song.mp3, long.wav: Sound has to be a WAV file with 16 bits, "
                "up to 60 seconds and 8 MB."
            ),
            (
                "wide.gif, partial.gif, slow.gif: An animated GIF can have 60 full "
                "frames, 25 per second, 10 seconds and an area of 512 × 512 pixels "
                "at most."
            ),
        ]
    )
    expect(rows).to_have_count(0)
    inspect(page)
    choose(("notes.txt", "text/plain", b"Not an image"))
    expect(alert).to_have_text("This browser can't open it as an image.")
    expect(rows.get_by_role("button", name="Try again")).to_have_count(0)
    press(main, "Post publicly")
    expect(alert.last).to_have_text(
        "Remove the file that didn't work, or try it again."
    )
    expect(box).to_be_focused()
    inspect(page)
    assert not page.evaluate(UPLOADED), "a refused file was sent"
    press(rows.first, "Remove file")
    expect(text).to_be_focused()

    # Fedis takes an animation and finds out later that it cannot use it.
    choose(("broken.gif", "image/gif", bytes(broken)))
    expect(alert).to_have_text("Fedis can't process this file.", timeout=20_000)
    press(rows.first, "Remove file")
    it.left(0)

    # A paste with text beside the picture is about the text.
    page.evaluate(HAND, "paste")
    expect(rows).to_have_count(0)
    it.paste()
    expect(rows).to_have_count(1)
    page.evaluate(HAND, "drop")
    expect(rows).to_have_count(2)
    arrives(2)
    it.discard()

    # Four photos of 48 megapixels on a phone, one after the other, in German. The
    # page has the photo already, so nobody measures how it got there.
    page.set_viewport_size({"width": 390, "height": 844})
    page.evaluate("localStorage.setItem('fedis-language', 'de')")
    page.reload()
    at(page, "/publish", "Schreiben")
    main.locator("input[type=file]").set_input_files(
        [{"name": "IMG.jpg", "mimeType": "image/jpeg", "buffer": large}]
    )
    ready = main.get_by_role("status").filter(has_text=re.compile("bereit"))
    expect(ready).to_contain_text("Die Datei ist bereit.", timeout=30_000)
    press(main, "Datei entfernen")
    page.wait_for_timeout(2000)
    with weigh(world) as memory:
        page.evaluate(AGAIN)
        expect(ready).to_contain_text("Alle 4 Dateien sind bereit.", timeout=60_000)
    inspect(page)
    say(f"four photos needed {memory.peak:.0f} MiB at once")
    assert memory.peak < MEMORY, "four photos need too much memory"
    for context in {one.context for one in (page, follower, stranger, visitor)}:
        context.close()


def stray(world, browser):
    """Lose files on their way, take them back and find them again."""
    it = begin_with_files(world, browser)
    page, main, text, box, rows = it.page, it.main, it.text, it.box, it.rows
    alert, choose, begin, arrives = it.alert, it.choose, it.begin, it.arrives
    small = ("dot.png", "image/png", png(8, 8, (1, 2, 3)))

    # A busy server, a full one and a lost connection leave another chance.
    begin("Again")
    silent = "Fedis isn't answering."
    for answer in (
        lambda route: route.fulfill(status=503),
        lambda route: route.abort(),
    ):
        page.route(UPLOADS, answer)
        choose(small)
        expect(alert).to_have_text(silent)
        page.unroute(UPLOADS)
        press(rows.first, "Try again")
        arrives()
        it.discard()
    full = """INSERT INTO fedis.media_reservations(account_id,uploader)
        SELECT account_id,id FROM fedis.account_memberships m, generate_series(1,8)
        WHERE account_id=(SELECT id FROM fedis.accounts WHERE username='alex')"""
    world.sql(full)
    choose(small)
    expect(alert).to_have_text("Fedis has no room left for this file.")
    inspect(page)
    world.sql("DELETE FROM fedis.media_reservations")
    press(rows.first, "Try again")
    arrives()
    it.discard()

    # Before Fedis has told its limits, nobody posts without a file by mistake. A file
    # of a discarded draft does not come back either.
    limits = []
    for discarded in (False, True):
        page.route("**/api/v2/instance", limits.append)
        begin("Too early")
        choose(small)
        press(main, "Post publicly")
        expect(alert).to_contain_text("Your files haven't arrived yet.")
        expect(rows).to_have_count(0)
        if discarded:
            it.discard()
        while limits:
            limits.pop().continue_()
        page.unroute("**/api/v2/instance")
        if discarded:
            page.wait_for_timeout(1000)
            expect(rows).to_have_count(0)
            assert not page.evaluate(UPLOADED), "a discarded file was sent"
        else:
            arrives()
            expect(alert).to_have_count(0)
            it.discard()

    # Whoever removes a file also takes it off the server.
    text.fill("Changed my mind")
    waiting = []
    page.route(UPLOADS, waiting.append)
    choose(small)
    expect(rows.first).to_contain_text(re.compile(r"Uploading, \d+"))
    press(main, "Post publicly")
    expect(alert).to_have_text(
        "Your files haven't arrived yet. Wait until they are ready."
    )
    expect(box).to_be_focused()
    waiting.pop().continue_()
    page.unroute(UPLOADS)
    arrives()
    expect(alert).to_have_count(0)
    later = "ALTER TABLE fedis.jobs ALTER run_at SET DEFAULT clock_timestamp()"
    world.sql(later + " + interval '1 hour'")
    choose(small)
    expect(rows.nth(1)).to_contain_text("Fedis is processing it…")
    it.left(2)
    inspect(page)
    # A reload goes on waiting for a file that has arrived.
    page.reload()
    expect(rows.nth(1)).to_contain_text("Fedis is processing it…")
    press(rows.nth(1), "Remove file")
    expect(rows.first.get_by_role("button", name="Remove file")).to_be_focused()
    it.left(1)
    world.sql(later)

    # A file that was still on its way is lost with the page, but not its words.
    page.route(UPLOADS, lambda route: None)
    choose(small)
    expect(rows.nth(1)).to_contain_text("Uploading")
    rows.nth(1).get_by_role("textbox").fill("A dot")
    page.reload()
    expect(alert).to_contain_text("The page was left before this file had arrived.")
    expect(rows.nth(1).get_by_role("textbox")).to_have_value("A dot")
    page.unroute(UPLOADS)
    press(rows.nth(1), "Remove file")
    # Fedis deletes files that nobody has published after a day.
    world.sql("UPDATE fedis.media SET state='retired' WHERE post_id IS NULL")
    press(main, "Post publicly")
    expect(alert.last).to_contain_text("Fedis didn't accept this.")
    expect(alert.first).to_contain_text("no longer on the server")
    press(rows.first, "Remove file")

    # The answer is lost. The next attempt finds the same post with its file.
    for forgotten in (False, True):
        begin(f"Only once, {forgotten}")
        choose(small)
        arrives()
        rows.first.get_by_role("textbox").fill("A dot")
        page.evaluate(LOSE)
        press(main, "Post publicly")
        expect(alert).to_contain_text(silent)
        count = world.sql("SELECT count(*) FROM fedis.posts WHERE local")
        if forgotten:
            world.sql("DELETE FROM fedis.publish_keys")
            page.evaluate(AGE)
        page.reload()
        arrives()
        status = it.publish()
        assert status["media_attachments"][0]["description"] == "A dot"
        assert world.sql("SELECT count(*) FROM fedis.posts WHERE local") == count

    # An earlier version keeps its file. This one needs a copy.
    begin("Dinner at six")
    choose(small)
    arrives()
    page.evaluate(LOSE)
    press(main, "Post publicly")
    expect(alert).to_contain_text(silent)
    text.fill("Dinner at seven")
    press(main, "Post publicly")
    expect(alert).to_contain_text("already published a version")
    arrives()
    first = world.sql("SELECT max(id) FROM fedis.media")
    assert it.publish()["media_attachments"][0]["id"] == first
    assert len(page.evaluate(UPLOADED)) == 2

    # Another profile cannot take over a file. It is lost like after a reload.
    begin("Mine")
    page.route(UPLOADS, lambda route: None)
    choose(small)
    expect(rows.first).to_contain_text("Uploading")
    you = page.get_by_role("navigation").get_by_role("button")
    for profile in ("team", "alex"):
        you.press("Enter")
        group = page.get_by_role("group", name="Act for")
        group.get_by_role("button", name="@" + profile).press("Enter")
        expect(you).to_have_text("@" + profile)
        expect(rows).to_have_count(0 if profile == "team" else 1)
        page.unroute(UPLOADS)
    expect(alert).to_contain_text("The page was left before")
    it.left(0)
    it.discard()

    # Some servers store no files, and some members may not add any.
    def without(route):
        answer = route.fetch()
        instance = answer.json()
        instance["configuration"]["statuses"]["max_media_attachments"] = 0
        del instance["configuration"]["media_attachments"]
        route.fulfill(response=answer, json=instance)

    page.route("**/api/v2/instance", without)
    begin("Words only")
    expect(main.get_by_role("button", name="Add images")).to_have_count(0)
    page.evaluate(HAND, "drop")
    expect(alert).to_have_text("a.png: This server doesn't store files.")
    page.unroute("**/api/v2/instance")
    world.sql("""INSERT INTO fedis.membership_permissions SELECT m.id,'upload_media',false
        FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
        WHERE a.username='alex'""")
    begin("Not allowed")
    expect(main.get_by_role("button", name="Add images")).to_have_count(0)
    it.paste()
    expect(alert).to_have_text("Your role on @alex doesn't allow this. Ask an owner.")
    world.sql("DELETE FROM fedis.membership_permissions")

    # Browsers that hide images from pages would send noise.
    begin("Noise")
    page.evaluate("""() => {
        const real = CanvasRenderingContext2D.prototype.getImageData;
        CanvasRenderingContext2D.prototype.getImageData = function (...area) {
            const image = real.apply(this, area);
            return new ImageData(image.data.fill(255), image.width, image.height);
        };
    }""")
    choose(small)
    expect(alert).to_contain_text("Your browser keeps pages from reading images.")
    press(rows.first, "Remove file")

    page.context.close()


def set_scene(world, browser):
    """Let Sam ask everybody something and answer only the followers, like the team."""
    seed_stories(world)
    # Kim knows nobody and never signs in by hand, which would take too many sessions.
    world.invite("kim", "kim")
    world.sql("""UPDATE fedis.users SET state='active',handoff_digest=NULL,
        handoff_expires_at=NULL WHERE email='kim@one.test'""")
    # An editor may not read what an author wrote for followers.
    world.sql("""UPDATE fedis.account_memberships SET role='manager' WHERE role='editor';
        INSERT INTO fedis.local_follows(follower,followed,active)
            SELECT f.id,t.id,true FROM fedis.accounts f, fedis.accounts t
            WHERE f.username='team' AND t.username IN ('sam','carol')""")
    sam = elsewhere(world, browser, "sam")[1]("sam")
    stranger, caller = elsewhere(world, browser, "kim")

    def publish(text, parent=None, audience="public", write=sam):
        body = {"status": text, "visibility": audience, "in_reply_to_id": parent}
        return write("POST", "/statuses", {k: v for k, v in body.items() if v})

    asked = publish("Who has the key to the hall?")
    publish("Not me", asked["id"], write=caller("kim"))
    answer = publish("It lies under the mat.", asked["id"], "private")["id"]
    afar = world.sql("""INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,
            received_at,audience,content_html)
        SELECT (SELECT max(id)+1 FROM fedis.posts),account_id,'https://peer.test/notes/2',
            'https://peer.test/@carol/2',now(),now(),'public','<p>Greetings from afar</p>'
        FROM fedis.remote_actors WHERE handle='carol@peer.test' RETURNING id""")
    return SimpleNamespace(
        publish=publish, stranger=stranger, asked=asked, answer=answer, afar=afar
    )


def reach(page, control, key="Tab", *, wait_for_paint=False):
    """Press this key until a control has the focus. Every stop on the way is marked."""
    expect(control).to_be_visible()
    for _ in range(100):
        if control.evaluate("node => node === document.activeElement"):
            return
        page.keyboard.press(key)
        lost = page.evaluate(MARKED)
        if lost and wait_for_paint:
            # WebKit can deliver the key before painting the scroll to the field.
            lost = page.evaluate(f"""async () => {{
                const marked = ({MARKED});
                const end = performance.now() + 250;
                let lost;
                do {{
                    await new Promise(requestAnimationFrame);
                    lost = marked();
                }} while (lost && performance.now() < end);
                return lost;
            }}""")
        assert not lost, f"nobody sees the focus on {lost}"
    raise AssertionError(f"{key} does not lead to {control}")


def step(page, key, number):
    """Press a key until this post has the focus."""
    for _ in range(10):
        page.keyboard.press(key)
        if focused(page)["id"] == number:
            return
    raise AssertionError(f"{key} does not lead to {number}")


def prove_answers(page):
    """Provoke a late answer. A blind measurement would pass any client."""
    page.evaluate(DAWDLE)
    page.keyboard.press("x")
    for _ in range(50):
        # A browser rounds this to steps of 8 ms, so 300 can arrive as 296.
        if page.evaluate("slowest") > ANSWER:
            return page.evaluate("() => { window.slowest = 0; }")
        page.wait_for_timeout(100)
    raise AssertionError("nobody measures how long an answer takes")


def tell(world, browser, language):
    """Follow a shared link, sign in and read until somebody disables the login. In
    English everything happens by keyboard, in German by pointer on a phone."""
    words = SimpleNamespace(**WORDS[language])
    keyboard = language == "en"
    scene = set_scene(world, browser)
    alex = world.people["alex"]
    size = (1280, 720) if keyboard else (390, 844)
    page = slow = None
    slowest = 0

    def visit():
        """Take a browser that has never been here."""
        nonlocal page, slow
        context = new_context(
            world,
            browser,
            locale=language,
            viewport=dict(zip(("width", "height"), size)),
        )
        context.add_init_script(ANSWERS)
        page = context.new_page()
        if browser.browser_type.name == "chromium":
            slow = context.new_cdp_session(page)
        # Only the keyboard run of Chromium has a passkey.
        if keyboard and alex.passkey:
            cdp, authenticator = admin.virtual_passkeys(page)
            credential = {"credential": alex.passkey}
            cdp.send("WebAuthn.addCredential", authenticator | credential)
            # Fedis refuses a counter that does not rise, so the next browser goes on.
            alex.passkey["signCount"] += 1
        throttle(4)
        page.goto(FEDIS)
        at(page, "/", "one.test")

    def throttle(rate):
        if slow:
            slow.send("Emulation.setCPUThrottlingRate", {"rate": rate})

    def look_over():
        throttle(1)
        inspect(page)
        throttle(4)

    def load(step):
        """Load another page. The measurement would begin again with it."""
        nonlocal slowest
        slowest = max(slowest, page.evaluate("slowest"))
        step()

    def use(control, key="Tab"):
        if keyboard:
            reach(page, control, key)
            page.keyboard.press("Enter")
        else:
            control.click()

    def fill(label, text):
        field = page.get_by_role("dialog").get_by_label(label)
        if keyboard:
            reach(page, field)
        else:
            field.click()
        page.keyboard.type(text)

    def button(name, area="main"):
        return page.get_by_role(area).get_by_role("button", name=name, exact=True)

    def ask(start):
        """Open the sign-in. It covers the page and begins with its first step."""
        use(start)
        dialog = page.get_by_role("dialog", name=words.sign_in)
        expect(dialog.locator("form").locator("input, button").first).to_be_focused()
        return dialog

    def enter(start, interrupted=False):
        """Sign in above the page and choose the team. The address stays."""
        address = page.url
        entries = page.evaluate("history.length")
        dialog = ask(start)
        for last in (False, True) if interrupted else (True,):
            if keyboard and alex.passkey:
                if last:
                    use(button(words.passkey, "dialog"))
            else:
                if button(words.instead, "dialog").is_visible():
                    use(button(words.instead, "dialog"))
                fill(words.email, alex.email)
                fill(words.password, alex.password)
                page.keyboard.press("Enter")
                expect(dialog.get_by_label(words.code)).to_be_focused()
                if last:
                    # A code works once. The next one would take half a minute.
                    world.sql(f"""UPDATE fedis.users SET totp_step=0
                        WHERE email='{alex.email}'""")
                    alex.step = 0
                    fill(words.code, one_time_code(alex))
                    page.keyboard.press("Enter")
            if not last:
                load(page.reload)
                expect(dialog).to_have_count(0)
                ask(start)
        choice = page.get_by_role("heading", level=1, name=words.choose)
        expect(choice).to_be_focused()
        hidden.update(cookie["value"] for cookie in page.context.cookies())
        if interrupted:
            load(page.reload)
            expect(choice).to_be_visible()
        else:
            look_over()
        assert page.url == address
        use(page.get_by_role("main").get_by_role("button", name="@team"))
        expect(notice_of(page)).to_have_text(words.acting)
        assert page.url == address and page.evaluate("history.length") == entries

    asked, answer = scene.asked["id"], scene.answer
    sessions = "SELECT count(*) FROM fedis.browser_sessions"
    before = world.sql(sessions)

    # A visitor looks around, thinks about signing in and then does.
    visit()
    prove_answers(page)
    use(in_list(page, asked).get_by_role("heading").get_by_role("link"))
    profile = (page, "/@sam", "@sam", "sam")
    at(*profile)
    expect(page.locator(f"#detail [data-id='{asked}']")).to_be_visible()
    theirs = page.locator(f"#detail [data-id='{answer}']")
    expect(theirs).to_have_count(0)
    dialog = ask(button(words.sign_in, "navigation"))
    look_over()
    # Playwright cannot press the browser's own keys for this.
    page.go_back()
    at(page, "/", "one.test")
    expect(dialog).to_have_count(0)
    page.go_forward()
    at(*profile)
    ask(button(words.sign_in, "navigation"))
    if keyboard:
        page.keyboard.press("Escape")
        expect(button(words.sign_in, "navigation")).to_be_focused()
    else:
        dialog.get_by_role("button").first.click()
    expect(dialog).to_have_count(0)
    assert world.sql(sessions) == before and not page.context.cookies()
    enter(button(words.sign_in, "navigation"))
    at(*profile)
    expect(theirs).to_be_visible()
    page.go_back()
    at(page, "/", words.home)
    load(page.context.close)
    if browser.browser_type.name == "webkit":
        # Without a graphics card Mesa compiles a program for each new kind of drawing,
        # which takes half a second for the first dialog. It keeps them, but every
        # container starts without any. The next visits open the same dialog.
        say(f"{language}: {slowest} ms while WebKit draws all of it for the first time")
        slowest = 0

    # Somebody shared a post for followers. No address leads the sign-in elsewhere.
    visit()
    secluded = f"/@sam/{answer}?next=https://peer.test/"
    load(lambda: page.goto(FEDIS + secluded))
    at(page, secluded, words.conversation)
    expect(page.get_by_role("main")).to_contain_text(words.hidden)
    look_over()
    enter(button(words.sign_in), interrupted=True)
    at(page, secluded, words.conversation)
    expect(page.locator("#detail").get_by_role("article")).to_have_count(2)
    load(page.go_back)
    at(page, "/", words.home)
    load(page.context.close)

    # Everybody may read this post, but not every answer.
    visit()
    shared = f"/@sam/{asked}"
    assert scene.asked["url"] == FEDIS + shared
    load(lambda: page.goto(scene.asked["url"]))
    at(page, shared, words.conversation)
    detail = page.locator("#detail")
    expect(detail.get_by_role("article")).to_have_count(2)
    look_over()
    enter(button(words.sign_in, "navigation"))
    at(page, shared, words.conversation)
    expect(detail.get_by_role("article")).to_have_count(3)
    limited = detail.locator(f"[data-id='{answer}'] > article")
    expect(limited).to_contain_text("It lies under the mat.")
    expect(limited).to_contain_text(words.limited)
    look_over()
    sockets = []
    page.on("websocket", sockets.append)
    load(page.go_back)
    at(page, "/", words.home)

    # The same conversation opens from home.
    question = in_list(page, asked)
    expect(question).to_be_visible()
    look_over()
    if keyboard:
        step(page, "j", asked)
        page.keyboard.press("o")
    else:
        question.get_by_role("link", name=words.open_conversation).click()
    at(page, shared, words.conversation)
    expect(detail.get_by_role("article")).to_have_count(3)
    page.go_back()
    at(page, "/", words.home)
    if keyboard:
        expect(question).to_be_focused()
        step(page, "k", scene.afar)
    use(in_list(page, scene.afar).get_by_role("heading").get_by_role("link"))
    at(page, "/@carol@peer.test", "@carol@peer.test", "Carol")
    expect(detail).to_contain_text("Reads from peer.test")
    expect(detail).to_contain_text("Greetings from afar")
    look_over()
    page.go_back()
    at(page, "/", words.home)

    # A post arrives. For a stranger it does not exist.
    since = time.monotonic()
    secret = scene.publish("The lock is new", audience="private")["id"]
    fresh = button(words.fresh)
    expect(fresh).to_be_visible()
    arrived = time.monotonic() - since
    look_over()
    # It is right above the post that opened the profile.
    use(fresh, "Shift+Tab")
    expect(in_list(page, secret)).to_contain_text("The lock is new")
    refusals = set()
    for number in (secret, "1"):
        withheld(scene.stranger, number, "sam")
        refusals.add(scene.stranger.get_by_role("main").aria_snapshot())
    assert len(refusals) == 1, "a hidden post differs from a missing one"

    slowest = max(slowest, page.evaluate("slowest"))
    choice = act(page)
    bearer = act(page, membership(choice, "team"))["access_token"]
    address = FEDIS.replace("https", "wss") + "/api/v1/streaming?stream=user"
    page.evaluate(WIRE, [address, bearer])
    assert sockets and not any(socket.is_closed() for socket in sockets)
    since = time.monotonic()
    world.sql(
        f"SELECT fedis.disable_user(id) FROM fedis.users WHERE email='{alex.email}'"
    )
    code = page.evaluate("cut")
    cut = time.monotonic() - since
    at(page, "/", "one.test")
    ended = time.monotonic() - since
    expect(page.get_by_role("main")).to_contain_text(words.signed_out)
    expect(page.locator("body")).not_to_contain_text("The lock is new")
    assert all(socket.is_closed() for socket in sockets), "a socket is still open"
    call(page, "GET", "/api/v1/timelines/home", status=401, bearer=bearer)
    look_over()
    say(
        f"{language}: slowest answer {slowest} ms, live post after {arrived:.2f} s, "
        f"socket cut after {cut:.2f} s with {code}, signed out after {ended:.2f} s"
    )
    assert slowest <= ANSWER, "the page answered late"
    page.context.close()


# A push service for Firefox on the loopback of the browsers' container. It
# speaks the protocol of Mozilla's and encrypts each message for one device.
PROVIDER = r"""
const crypto = require("node:crypto");
const devices = {};
const frame = message => {
    const data = Buffer.from(JSON.stringify(message));
    const size = data.length < 126 ? [data.length] : [126, data.length >> 8, data.length & 255];
    return Buffer.concat([Buffer.from([0x81, ...size]), data]);
};
const encrypt = ({p256dh, auth}, text) => {
    const [theirs, secret] = [p256dh, auth].map(key => Buffer.from(key, "base64url"));
    const pair = crypto.createECDH("prime256v1");
    const ours = pair.generateKeys();
    const salt = crypto.randomBytes(16);
    const derive = (key, salt, info, size) =>
        Buffer.from(crypto.hkdfSync("sha256", key, salt, info, size));
    const shared = derive(pair.computeSecret(theirs), secret,
        Buffer.concat([Buffer.from("WebPush: info\0"), theirs, ours]), 32);
    const cipher = crypto.createCipheriv("aes-128-gcm",
        derive(shared, salt, "Content-Encoding: aes128gcm\0", 16),
        derive(shared, salt, "Content-Encoding: nonce\0", 12));
    return Buffer.concat([salt, Buffer.from([0, 0, 16, 0, ours.length]), ours,
        cipher.update(text), cipher.update(Buffer.from([2])), cipher.final(), cipher.getAuthTag()]);
};
const server = require("node:http").createServer(async (request, response) => {
    let body = "";
    for await (const part of request) body += part;
    const {endpoint, keys, text} = JSON.parse(body);
    const device = devices[endpoint];
    device?.socket.write(frame({
        messageType: "notification", channelID: device.channelID, version: crypto.randomUUID(),
        data: encrypt(keys, text).toString("base64url"), headers: {encoding: "aes128gcm"},
    }));
    response.writeHead(device ? 201 : 410).end();
});
server.on("upgrade", (request, socket) => {
    const accept = crypto.createHash("sha1").update(request.headers["sec-websocket-key"] +
        "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest("base64");
    socket.write(["HTTP/1.1 101 Switching Protocols", "Upgrade: websocket", "Connection: Upgrade",
        `Sec-WebSocket-Accept: ${accept}`, "Sec-WebSocket-Protocol: push-notification", "", ""]
        .join("\r\n"));
    let rest = Buffer.alloc(0);
    socket.on("error", () => {});
    socket.on("data", data => {
        rest = Buffer.concat([rest, data]);
        while (rest.length > 5) {
            const long = (rest[1] & 127) === 126;
            const size = long ? rest.readUInt16BE(2) : rest[1] & 127;
            const start = long ? 8 : 6;
            if (rest.length < start + size) return;
            const mask = rest.subarray(start - 4, start);
            const text = rest.subarray(start, start + size).map((byte, n) => byte ^ mask[n % 4]);
            const opcode = rest[0] & 15;
            rest = rest.subarray(start + size);
            if (opcode !== 1) continue;
            const {messageType, channelID} = JSON.parse(Buffer.from(text).toString());
            if (messageType === "hello") socket.write(frame({
                messageType, status: 200, uaid: "0".repeat(32), use_webpush: true, broadcasts: {}}));
            else if (messageType === "register") {
                const pushEndpoint = `https://push.test/${crypto.randomUUID()}`;
                devices[pushEndpoint] = {channelID, socket};
                socket.write(frame({messageType, channelID, status: 200, pushEndpoint}));
            } else if (messageType === "unregister") {
                for (const name in devices)
                    if (devices[name].channelID === channelID) delete devices[name];
                socket.write(frame({messageType, channelID, status: 200}));
            }
        }
    });
});
server.listen(8090, "127.0.0.1");
"""
# Chromium registers with Google, which the drill never reaches. This device
# takes its place. CDP then delivers what the provider would have decrypted.
DEVICE = """(() => {
    const name = "drill-device";
    const device = () => {
        const saved = JSON.parse(localStorage.getItem(name));
        return saved && {
            endpoint: saved.endpoint,
            options: {applicationServerKey: Uint8Array.from(
                atob(saved.key.replaceAll("-", "+").replaceAll("_", "/")), one => one.charCodeAt(0)).buffer},
            toJSON: () => ({endpoint: saved.endpoint, expirationTime: null,
                keys: {p256dh: saved.key, auth: "AAAAAAAAAAAAAAAAAAAAAA"}}),
            unsubscribe: async () => { localStorage.removeItem(name); return true; },
        };
    };
    PushManager.prototype.getSubscription = async () => device();
    PushManager.prototype.subscribe = async ({userVisibleOnly, applicationServerKey: key}) => {
        if (!userVisibleOnly) throw new DOMException("silent", "NotAllowedError");
        const endpoint = `https://push.test/${crypto.randomUUID()}`;
        localStorage.setItem(name, JSON.stringify({endpoint, key}));
        return device();
    };
})()"""
SHOWN = """async () => {
    const registration = await navigator.serviceWorker.getRegistration();
    const device = await registration.pushManager.getSubscription();
    const alerts = await registration.getNotifications();
    return {device: device && device.toJSON(), alerts: alerts.map(
        ({title, body, lang, data}) => ({title, body, lang, data}))};
}"""
# Nobody can click on an alert without a desktop. Hand it to the worker, which is
# not allowed to open or show a window without a click.
TAP = """async () => {
    const opened = [];
    Object.defineProperty(self.clients, "openWindow",
        {configurable: true, value: async address => void opened.push(address)});
    WindowClient.prototype.focus = async function () { return this; };
    const [notification] = await self.registration.getNotifications();
    self.dispatchEvent(new NotificationEvent("notificationclick", {notification}));
    await new Promise(done => setTimeout(done, 600));
    return {opened, left: (await self.registration.getNotifications()).length};
}"""


def with_alerts(world, browser):
    """Start the same engine once more so that it can show alerts."""
    kind = browser.browser_type
    if kind.name == "webkit":
        # Playwright's WebKit always refuses.
        return browser
    if kind.name == "chromium":
        # The smaller browser for tests never shows an alert. A context forgives the
        # certificate of a page, but not of a worker.
        arguments = ["--ignore-certificate-errors"]
        return kind.launch(channel="chromium", args=arguments)
    admin.docker("exec", "-d", world.browsers, f"{DRIVER}/node", "-e", PROVIDER)
    return kind.launch(
        firefox_user_prefs={
            "alerts.useSystemBackend": False,
            "dom.push.connection.enabled": True,
            "dom.push.serverURL": "ws://127.0.0.1:8090/",
            "dom.push.testing.allowInsecureServerURL": True,
        }
    )


def push_service(world, context):
    """Return an empty page and a way to bring a message to a device."""
    blank = context.new_page()
    chromium = context.browser.browser_type.name == "chromium"
    if chromium:
        control = context.new_cdp_session(blank)
        found = []
        control.on(
            "ServiceWorker.workerRegistrationUpdated",
            lambda event: found.extend(event["registrations"]),
        )
        control.send("ServiceWorker.enable")
        admin.wait_for(lambda: blank.wait_for_timeout(50) or found)

    def deliver(device, message):
        text = json.dumps(message)
        if chromium:
            number = found[-1]["registrationId"]
            push = {"origin": FEDIS, "registrationId": number, "data": text}
            control.send("ServiceWorker.deliverPushMessage", push)
        else:
            body = json.dumps(device | {"text": text})
            send = "fetch('http://127.0.0.1:8090', {method: 'POST', body: process.argv[1]})"
            send += ".then(({status}) => process.exit(status === 201 ? 0 : 1))"
            admin.docker("exec", world.browsers, f"{DRIVER}/node", "-e", send, body)

    return blank, deliver


def ring(world, browser):
    """Alex lets this device show alerts, receives some and switches them off."""
    engine = browser.browser_type.name
    browser = with_alerts(world, browser)
    it = begin_with_inbox(world, browser)
    page, _ = elsewhere(world, browser, "alex", service_workers="allow")
    context = page.context
    if engine == "chromium":
        context.add_init_script(DEVICE)
    choice = act(page)
    alex, team = (membership(choice, name) for name in ("alex", "team"))
    world.sql("DELETE FROM fedis.abuse_counts")
    main = page.get_by_role("main")
    switch = main.get_by_role("checkbox", name="Show alerts", exact=True)

    def visit(path, title, name=None, act_for=alex, tab=page):
        tab.evaluate(
            "id => ['local', 'session'].forEach(one =>"
            " globalThis[`${one}Storage`].setItem('fedis-profile', id))",
            act_for,
        )
        tab.goto(FEDIS + path)
        at(tab, path, title, name)

    def devices():
        """The memberships with alerts in this browser and none bound to a bearer"""
        return world.sql("""SELECT coalesce(string_agg(membership_id::text,' '
            ORDER BY membership_id),'') FROM fedis.push_subscriptions
            WHERE grant_id IS NOT NULL AND token_digest IS NULL""").split()

    def queued(event):
        """Let something happen and return what Fedis wants to tell devices about it."""
        before = world.sql("SELECT coalesce(max(id),0) FROM fedis.notifications")
        event()
        newer = f"FROM fedis.notifications WHERE id>{before}"
        admin.wait_for(lambda: world.sql(f"SELECT count(*) {newer}") == "1")
        return world.sql(f"""SELECT coalesce(jsonb_agg(jsonb_build_object(
            'notification_id',n.id,'notification_type',n.kind,'preferred_locale','en',
            'title','Not from here','body','Not from here',
            'membership',s.membership_id::text)),'[]') FROM fedis.push_attempts w
            JOIN fedis.notifications n ON n.id=w.notification_id
            JOIN fedis.push_subscriptions s USING(revision) WHERE n.id>{before}""")

    # Without a click nobody is asked, and a worker is there for the next page.
    visit("/settings", "Settings")
    main.get_by_role("link", name="Alerts on this device").click()
    at(page, "/settings/alerts", "Alerts on this device")
    expect(switch).not_to_be_checked()
    expect(main).to_contain_text("inbox of @alex")
    expect(main).not_to_contain_text("Your browser")
    admin.wait_for(lambda: page.wait_for_timeout(50) or page.evaluate(CONTROLLED))
    inspect(page)

    def lose_and_return():
        """Without a connection a page says so and shows nothing of anybody."""
        with disconnected(world):
            page.goto(FEDIS + "/notifications")
            expect(page).to_have_title("No connection · Fedis")
            expect(main).to_have_text(
                re.compile("^\\s*No connection.*Try again\\s*$", re.DOTALL)
            )
            page.evaluate("document.fonts.ready")
            inspect(page)
        page.keyboard.press("Tab")
        expect(page.get_by_role("link", name="Try again")).to_be_focused()
        page.keyboard.press("Enter")
        at(page, "/notifications", "Inbox")
        kept = "async () => [await caches.keys(), await indexedDB.databases()]"
        assert page.evaluate(kept) == [[], []], "the worker keeps something"

    blocked = "Your browser blocks alerts from one.test."
    if engine == "webkit":
        # Playwright's WebKit refuses for good, like a person who has said no.
        switch.click()
        expect(main.get_by_role("alert")).to_contain_text(blocked)
        expect(switch).not_to_be_checked()
        expect(switch).to_be_enabled()
        inspect(page)
        assert devices() == []
        lose_and_return()
        return

    if engine == "chromium":
        cdp = browser.new_browser_cdp_session()
        where = {"origin": FEDIS, "browserContextId": context_id(cdp, context)}

        def permit(setting):
            rule = {"permission": {"name": "notifications"}, "setting": setting}
            cdp.send("Browser.setPermission", where | rule)

        permit("denied")
        expect(main.get_by_text(blocked)).to_be_visible()
        switch.click()
        expect(main.get_by_role("alert")).to_contain_text(blocked)
        expect(switch).not_to_be_checked()
        inspect(page)
        # Changing the settings of the browser is enough to go on.
        permit("granted")
        expect(main.get_by_text(blocked)).to_have_count(0)
    else:
        context.grant_permissions(["notifications"], origin=FEDIS)
    assert devices() == []
    switch.focus()
    page.keyboard.press("Space")
    expect(notice_of(page)).to_have_text("Alerts are on.")
    expect(switch).to_be_checked()
    assert devices() == [alex]
    inspect(page)
    # The persistent confirmation covers the last choices on a short screen.
    notice_of(page).locator("..").get_by_role("button", name="Close", exact=True).press(
        "Enter"
    )
    for label in ("New reports", "New sign-ups"):
        staff_alert = main.get_by_role("checkbox", name=label, exact=True)
        expect(staff_alert).not_to_be_checked()
        staff_alert.press("Space")
        expect(staff_alert).to_be_checked()
    likes = main.get_by_role("checkbox", name="Likes", exact=True)
    expect(likes).not_to_be_checked()
    likes.click()
    main.get_by_role("checkbox", name="New followers").click()
    chosen = "SELECT preferences->'alerts' FROM fedis.push_subscriptions"
    wanted = {
        "favourite": True,
        "follow": False,
        "mention": True,
        "admin.report": True,
        "admin.sign_up": True,
    }
    admin.wait_for(lambda: wanted.items() <= json.loads(world.sql(chosen)).items())
    page.reload()
    expect(switch).to_be_checked()
    expect(likes).to_be_checked()

    # The team is another profile with a choice of its own on the same device.
    visit("/settings/alerts", "Alerts on this device", act_for=team)
    expect(main).to_contain_text("inbox of @team")
    expect(switch).not_to_be_checked()
    switch.click()
    expect(notice_of(page)).to_have_text("Alerts are on.")
    assert devices() == sorted([alex, team], key=int)
    expect(main.get_by_role("checkbox", name="New reports", exact=True)).to_have_count(
        0
    )
    expect(main.get_by_role("checkbox", name="New sign-ups", exact=True)).to_have_count(
        0
    )
    switch.click()
    expect(notice_of(page)).to_have_text("Alerts are off.")
    assert devices() == [alex]

    # Received with an open page, and then without any
    device = page.evaluate(SHOWN)["device"]
    blank, send = push_service(world, context)

    def deliver(message):
        send(device, message)

    def shows(tab, number):
        """One generic alert about the latest event"""
        title, body = "New notification", "Open Fedis to view it."
        data = {"alert": str(number), "profile": alex}
        alert = {"title": title, "body": body, "lang": "en", "data": data}
        admin.wait_for(
            lambda: tab.wait_for_timeout(50) or tab.evaluate(SHOWN)["alerts"] == [alert]
        )

    def write(words):
        return it.publish(words, it.sam)

    visit("/settings/alerts", "Alerts on this device")
    (first,) = json.loads(queued(lambda: write("Lunch, @alex?")))
    assert first["membership"] == alex
    deliver(first)
    shows(page, first["notification_id"])
    page.goto("about:blank")
    (second,) = json.loads(queued(lambda: write("Or dinner, @alex?")))
    deliver(second)
    blank.wait_for_timeout(500)
    page.goto(FEDIS + "/settings")
    at(page, "/settings", "Settings")
    shows(page, second["notification_id"])
    # A push that comes twice or late changes nothing.
    deliver(first)
    page.wait_for_timeout(500)
    shows(page, second["notification_id"])

    # The entry has the focus, wherever the tap leads.
    address = f"/notifications?alert={second['notification_id']}&profile={alex}"
    asked = main.locator("article:focus")

    def lands(tab=page):
        at(tab, address, "Inbox")
        focused = tab.locator("#list article:focus")
        expect(focused).to_contain_text("Or dinner, @alex?")

    if engine == "chromium":
        (worker,) = context.service_workers
        # A page listens as soon as it has shown what it is about.
        page.wait_for_timeout(2500)
        result = worker.evaluate(TAP)
        assert result == {"opened": [], "left": 0}, "the open page was not used"
        lands()
        deliver(second)
        shows(page, second["notification_id"])
        page.goto("about:blank")
        assert worker.evaluate(TAP) == {"opened": [address], "left": 0}
    page.goto(FEDIS + address)
    lands()
    # Fedis never changes the profile by itself.
    visit(address, "Inbox", act_for=team)
    expect(asked).to_have_count(0)
    expect(main).to_contain_text("This alert is for @alex.")
    inspect(page)
    main.get_by_role("button", name="Act for @alex").click()
    lands()
    # Others can like the post between the alert and the tap. They share the entry.
    liked = it.publish("Soup at eight")
    like = f"/statuses/{liked}/favourite"
    (third,) = json.loads(queued(lambda: it.sam("POST", like)))
    others = elsewhere(world, browser, "jo")[1]("team")
    queued(lambda: others("POST", like))
    page.goto(FEDIS + f"/notifications?alert={third['notification_id']}&profile={alex}")
    expect(asked).to_contain_text("team @team and sam @sam liked your post")
    world.sql(f"DELETE FROM fedis.notifications WHERE id={second['notification_id']}")
    page.goto(FEDIS + address)
    expect(notice_of(page)).to_contain_text("no longer here")

    # Switched off, there is nothing to send any more.
    visit("/settings/alerts", "Alerts on this device")
    switch.click()
    expect(notice_of(page)).to_have_text("Alerts are off.")
    assert devices() == []
    assert json.loads(queued(lambda: write("Nobody rings, @alex"))) == []
    lose_and_return()

    # A sign-out ends the alerts and takes away what is still on the screen.
    visit("/settings/alerts", "Alerts on this device")
    switch.click()
    expect(notice_of(page)).to_have_text("Alerts are on.")
    device = page.evaluate(SHOWN)["device"]
    (last,) = json.loads(queued(lambda: write("Still there, @alex?")))
    deliver(last)
    shows(page, last["notification_id"])
    sign_out(page)
    assert devices() == []
    left = {"device": None, "alerts": []}
    admin.wait_for(lambda: page.wait_for_timeout(100) or page.evaluate(SHOWN) == left)
    assert json.loads(queued(lambda: write("Good night, @alex"))) == []

    if engine == "chromium":
        prove_installable(context, page)
    browser.close()


# What each role promises, see "Role defaults" in docs/accounts.md. The client keeps
# a list of its own. This one only follows the document.
EDITS = {"public", "editPublic", "quiet", "editQuiet", "files"}
MANAGES = EDITS | {
    *("readFollowers", "writeFollowers", "readPrivate", "writePrivate", "react"),
    *("boostPublic", "boostQuiet", "profile", "follow", "block", "inbox", "report"),
}
OWNS = MANAGES | {"invite", "members", "owners", "end"}


class Computer:
    """A browser of one person that may show alerts for several profiles"""

    def __init__(self, world, browser, name):
        self.world, self.person = world, world.people[name]
        self.engine = browser.browser_type.name
        self.context = new_context(world, browser, service_workers="allow")
        if self.engine == "chromium":
            self.context.add_init_script(DEVICE)
        self.take(self.context.new_page())
        # The subscription of each membership
        self.rows = {}

    def take(self, page):
        self.page, self.main = page, page.get_by_role("main")

    def act_for(self, seat):
        """Choose the profile that the next page belongs to."""
        self.page.evaluate(
            "id => ['local', 'session'].forEach(one =>"
            " globalThis[`${one}Storage`].setItem('fedis-profile', id))",
            seat,
        )

    def visit(self, path, title, seat):
        self.act_for(seat)
        self.page.goto(FEDIS + path)
        at(self.page, path, title)

    def switch_on(self, seat):
        """Ask for alerts of one profile."""
        known = "SELECT coalesce(max(revision),0) FROM fedis.push_subscriptions"
        before = self.world.sql(known)
        self.visit("/settings/alerts", "Alerts on this device", seat)
        switch = self.main.get_by_role("checkbox", name="Show alerts", exact=True)
        expect(switch).not_to_be_checked()
        if self.engine == "webkit":
            # It refuses the permission, so only the request of the client remains.
            endpoint = f"https://push.test/{secrets.token_hex(16)}"
            keys = {"p256dh": public_key(), "auth": "A" * 22}
            self.device = {"endpoint": endpoint, "keys": keys}
            body = {"subscription": self.device | {"standard": True}}
            body |= {"data": {"alerts": {"mention": True}}}
            bearer = act(self.page, seat)["access_token"]
            path = "/api/v1/push/subscription"
            call(self.page, "POST", path, body, bearer=bearer)
        else:
            if self.engine == "firefox":
                self.context.grant_permissions(["notifications"], origin=FEDIS)
            else:
                cdp = self.context.browser.new_browser_cdp_session()
                where = {"browserContextId": context_id(cdp, self.context)}
                where |= {"origin": FEDIS, "setting": "granted"}
                rule = {"permission": {"name": "notifications"}}
                cdp.send("Browser.setPermission", where | rule)
            switch.click()
            expect(notice_of(self.page)).to_have_text("Alerts are on.")
            expect(switch).to_be_checked()
            if not self.rows:
                self.send = push_service(self.world, self.context)[1]
            self.device = self.page.evaluate(SHOWN)["device"]
        self.rows[seat] = self.world.sql(known)
        assert self.rows[seat] != before, "Fedis knows no new device"

    def receive(self, alert, seat):
        """Bring an alert to this device and find it on the screen."""
        if self.engine == "webkit":
            return
        message = {"notification_id": int(alert), "notification_type": "mention"}
        message |= {"title": "Not from here", "body": "", "membership": seat}
        self.send(self.device, message)
        wanted = {"alert": alert, "profile": seat}

        def shown():
            self.page.wait_for_timeout(50)
            alerts = self.page.evaluate(SHOWN)["alerts"]
            return wanted in [one["data"] for one in alerts]

        # The browsers of the drill take it away after 20 seconds.
        admin.wait_for(shown)


def begin_with_change(world, browser):
    """Alex owns the team, for which Kim writes. Jo has only an own profile. Sam and
    the team follow each other. Bea is there to be invited, mentioned and muted."""
    for name, profile in (("kim", "jo"), ("bea", "bea")):
        world.invite(name, profile)
    world.sql("""UPDATE fedis.users SET state='active',handoff_digest=NULL,
            handoff_expires_at=NULL WHERE email IN ('kim@one.test','bea@one.test');
        INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT a.id,u.id,'owner' FROM fedis.accounts a, fedis.users u
            WHERE a.username='jo' AND u.email='jo@one.test';
        DELETE FROM fedis.account_memberships m USING fedis.users u, fedis.accounts a
            WHERE u.id=m.user_id AND a.id=m.account_id AND (a.username,u.email) IN
                (('jo','kim@one.test'),('team','jo@one.test'),('team','alex@one.test'));
        INSERT INTO fedis.account_memberships(account_id,user_id,role)
            SELECT a.id,u.id,w.role FROM fedis.accounts a, fedis.users u,
                (VALUES ('kim@one.test','editor'),('alex@one.test','owner')) w(email,role)
            WHERE a.username='team' AND u.email=w.email;
        INSERT INTO fedis.local_follows(follower,followed,active)
            SELECT f.id,t.id,true FROM fedis.accounts f, fedis.accounts t
            WHERE (f.username,t.username)=('team','sam');""")
    ids = {
        name: world.sql(f"SELECT id FROM fedis.accounts WHERE username='{name}'")
        for name in ("alex", "bea", "jo", "sam", "team")
    }
    kim = world.sql(f"""SELECT m.id FROM fedis.account_memberships m
        JOIN fedis.users u ON u.id=m.user_id
        WHERE m.account_id={ids["team"]} AND u.email='kim@one.test'""")
    reader, sam = elsewhere(world, browser, "sam")
    visitor = new_context(world, browser).new_page()
    visitor.goto(FEDIS)
    alex, jo = (Computer(world, browser, name) for name in ("alex", "jo"))
    computers = [alex, jo]
    square = base64.b64encode(png(8, 8, (90, 120, 160))).decode()
    # Sam's messages to the team in their order, with their audience
    letters = []

    def profiles(computer):
        """The memberships of a person by the name of the profile"""
        found = act(computer.page)["profiles"]
        return {one["account"]["username"]: one["membership"] for one in found}

    def due(alert):
        """The browsers to which the worker would send this alert right now"""
        # It asks the same function right before each request. Here it has no key
        # and never sends, so nobody else needs the lease.
        found = world.sql(f"""UPDATE fedis.jobs SET lease_until=now()+interval '1 hour'
                WHERE kind='push';
            SELECT w.revision,p.member FROM fedis.push_attempts w
            JOIN fedis.jobs j ON j.id=w.job_id
            CROSS JOIN LATERAL fedis.push_attempt(j.id,j.generation) p
            WHERE p.alert={alert}""")
        rows = {tuple(line.split("|")) for line in found.splitlines()}
        known = {
            (row, seat): computer
            for computer in computers
            for seat, row in computer.rows.items()
        }
        assert rows <= known.keys(), "an alert for an unknown browser"
        return [one for one in computers if one in {known[row] for row in rows}]

    def ask(audience, *expected, to="team"):
        """Let Sam write to a profile. The alert reaches exactly these browsers."""
        world.sql("DELETE FROM fedis.abuse_counts")
        words = f"Question {len(letters) + 1}, @{to}?"
        body = {"status": words, "visibility": audience}
        if audience == "direct":
            body["recipient_ids"] = [ids[to]]
        number = sam("sam")("POST", "/statuses", body)["id"]
        found = f"""SELECT id FROM fedis.notifications
            WHERE post_id={number} AND recipient_id={ids[to]}"""
        admin.wait_for(lambda: world.sql(found))
        alert = world.sql(found)
        told = due(alert)
        assert told == [one for one in computers if one in expected], (
            f"a {audience} question reached {[one.person.email for one in told]}"
        )
        for computer in told:
            computer.receive(alert, it.seats[to, computer.person.email])
        if to == "team":
            letters.append((number, audience, words))
        return alert

    def shows(page, number, visible):
        """Open a post of the team and find it or the words for a missing one."""
        if visible:
            show(page, number, "team")
        else:
            withheld(page, number, "team")

    def compare(**rights):
        """Compare the page and the API with what the documents promise. Without
        rights somebody is not in the team."""
        # This is about rights and not about the age of a login.
        world.sql("""DELETE FROM fedis.abuse_counts;
            UPDATE fedis.browser_sessions SET authenticated_at=now()
                WHERE user_id IS NOT NULL""")
        for computer, name in ((alex, "alex"), (it.jo, "jo")):
            can, page = rights[name], computer.page
            seats = profiles(computer)
            assert set(seats) == {name} | ({"team"} if can else set()), name
            for profile, seat in seats.items():
                it.seats[profile, computer.person.email] = seat
            # For the own profile the team is like any other.
            own = act(page, seats[name])["access_token"]
            assert readable(world, page, own) == {"public", "unlisted"}, name
            if not can:
                check_outside(computer)
                continue
            check_member(computer, seats["team"], can)
        # Nobody else notices anything.
        others = {"public", "unlisted"}
        for page, open_to in (
            (reader, others | {"private", "direct"}),
            (visitor, others),
        ):
            bearer = None
            if page is reader:
                bearer = act(page, membership(act(page), "sam"))["access_token"]
            assert readable(world, page, bearer) == open_to
            for audience, number in world.posts.items():
                shows(page, number, audience in open_to)

    def check_outside(computer):
        page = computer.page
        for audience, number in world.posts.items():
            shows(page, number, audience in ("public", "unlisted"))
        team = {"action": "list", "profile": ids["team"]}
        post(page, "/team", team, 403)
        # An old membership opens nothing. Before the invitation there is none.
        if seat := it.seats.get(("team", computer.person.email)):
            body = {"action": "open", "membership": seat}
            call(page, "POST", "/browser", body, status=404)

    def check_member(computer, seat, can):
        page, main = computer.page, computer.main
        computer.visit(TEAM, "Team", seat)
        expect(main).to_contain_text("Your role: ")
        assert set(page.evaluate(SAID)["can"]) == can, "the page promises more or less"

        # Reading, and what Sam has written to the team
        open_to = {"public", "unlisted"}
        open_to |= {"private"} if "readFollowers" in can else set()
        open_to |= {"direct"} if "readPrivate" in can else set()
        bearer = act(page, seat)["access_token"]
        assert readable(world, page, bearer) == open_to
        for audience, number in world.posts.items():
            shows(page, number, audience in open_to)
        wanted = [one for one in letters if one[1] in open_to]
        computer.visit("/notifications", "Inbox", seat)
        for _, audience, words in letters:
            expected = 1 if audience in open_to else 0
            expect(main.get_by_text(words)).to_have_count(expected)
        bearer = act(page, seat)["access_token"]
        path = "/api/v1/notifications?limit=40&types[]=mention"
        inbox = call(page, "GET", path, bearer=bearer)
        assert [one["status"]["id"] for one in inbox] == [
            number for number, _, _ in reversed(wanted)
        ]

        # Writing and everything else
        computer.visit("/publish", "Write", seat)
        press(main, "To everyone")
        menu = main.get_by_role("group", name="Who can read this")
        offers = {"public": "Public", "quiet": "Quiet public"}
        offers |= {"writeFollowers": "Followers", "writePrivate": "Private mention"}
        choices = menu.get_by_role("button").all_inner_texts()
        assert {one.splitlines()[0] for one in choices} == {
            offers[ability] for ability in can & offers.keys()
        }
        bearer = act(page, seat)["access_token"]
        tried = page.evaluate(PROBE, [bearer, it.probe | world.posts, square])
        for ability, status in tried.items():
            assert status in (200, 202, 403, 404), f"{ability} got {status}"
            permitted = status in (200, 202)
            assert permitted == (ability in can), f"{ability} got {status}"

    it = SimpleNamespace(
        alex=alex,
        jo=jo,
        sam=sam,
        reader=reader,
        computers=computers,
        ids=ids,
        letters=letters,
        # The memberships by profile and person
        seats={},
        probe={
            "open": world.posts["alex", "public"],
            "quiet": world.posts["alex", "unlisted"],
            "profile": ids["team"],
            "member": kim,
            "alex": ids["bea"],
            "sam": ids["bea"],
        },
        profiles=profiles,
        due=due,
        ask=ask,
        compare=compare,
    )
    return it


def change_hands(world, browser):
    """Alex shares the team with Jo, who loses the only device. Alex limits what Jo
    can do, hands the team over and leaves."""
    browser = with_alerts(world, browser)
    it = begin_with_change(world, browser)
    alex, jo = it.alex, it.jo
    page, main = alex.page, alex.main
    for computer in (alex, jo):
        computer.page.goto(FEDIS)
        sign_in(computer.page, computer.person)

    # Alex sets the profile up and writes for everybody, for followers and for Sam.
    mine = it.profiles(alex)
    team = mine["team"]
    alex.visit(PROFILE, EDITOR, team)
    main.get_by_label("Name", exact=True).fill("Harbour club")
    main.get_by_label("Bio", exact=True).fill("We mend boats.")
    press(main.get_by_role("form", name="Profile", exact=True), "Save profile")
    expect(notice_of(page)).to_have_text("Profile saved.")
    bearer = act(page, team)["access_token"]
    world.posts = {}
    for audience in AUDIENCES:
        body = {"status": f"Harbour {audience}", "visibility": audience}
        if audience == "direct":
            body["recipient_ids"] = [it.ids["sam"]]
        status = call(page, "POST", "/api/v1/statuses", body, bearer=bearer)
        assert status["account"]["display_name"] == "Harbour club"
        world.posts[audience] = status["id"]
    it.compare(alex=OWNS, jo=None)
    for seat in (team, mine["alex"]):
        alex.switch_on(seat)
    inspect(page)
    it.ask("public", alex)

    def group(name):
        heading = page.get_by_role("heading", name=name, exact=True)
        return main.locator(".group").filter(has=heading)

    # The invitation alone gives Jo nothing.
    alex.visit(TEAM, "Team", team)
    press(group("Open invitations"), "Invite somebody")
    window = page.get_by_role("dialog", name="Invite somebody")
    window.get_by_label("Handle").fill("@jo")
    window.get_by_label("Role").select_option(label="Manager")
    press(window, "Compare")
    expect(window).to_contain_text("This includes all private mentions so far")
    inspect(page)
    press(window, "Invite @jo: Manager")
    expect(notice_of(page)).to_have_text(re.compile("^Invited for 24 hours"))
    it.compare(alex=OWNS, jo=None)
    jo.page.goto(FEDIS + TEAM)
    at(jo.page, TEAM, "Team")
    inspect(jo.page)
    press(jo.main, "Accept the invitation of @team")
    joined = "You are in the team of @team now. Switch to it in the menu."
    expect(notice_of(jo.page)).to_have_text(joined)
    seat = it.profiles(jo)["team"]
    it.compare(alex=OWNS, jo=MANAGES)
    jo.switch_on(seat)

    # Both write. Readers see the team and never who it was.
    def write(computer, words, audience, button, said):
        world.sql("DELETE FROM fedis.abuse_counts")
        computer.visit("/publish", "Write", it.profiles(computer)["team"])
        computer.main.get_by_role("textbox", name="Text").fill(words)
        press(computer.main, "To everyone")
        menu = computer.main.get_by_role("group", name="Who can read this")
        menu.get_by_role("button", name=re.compile(f"^{audience}")).press("Enter")
        press(computer.main, button)
        expect(notice_of(computer.page)).to_have_text(said)
        expect(computer.page).to_have_url(re.compile(r"/@team/\d+$"))
        return computer.page.url.rpartition("/")[2]

    said = ("Public", "Post publicly", "Posted publicly.")
    first = write(alex, "We meet at six.", *said)
    said = ("Followers", "Post to followers", "Posted to followers.")
    second = write(jo, "The key is below the mat.", *said)
    sam = it.sam("sam")
    for number in (first, second):
        status = sam("GET", f"/statuses/{number}")
        assert status["account"]["acct"] == "team"
        assert not re.search(r"\b(alex|jo)\b", json.dumps(status)), "a name leaks"
        expect(show(it.reader, number, "team")).to_contain_text("@team")
    admin.wait_for(
        lambda: world.sql("SELECT count(*) FROM fedis.jobs WHERE kind='home'") == "0"
    )
    seat_of_sam = membership(act(it.reader), "sam")
    bearer = act(it.reader, seat_of_sam)["access_token"]
    assert {first, second} <= home(it.reader, bearer)
    it.reader.goto(FEDIS + "/home")
    for number in (first, second):
        expect(it.reader.locator(f"#list [data-id='{number}']")).to_have_count(1)
    it.ask("public", alex, jo)

    # Jo writes codes on paper and loses the only device. It goes on until Jo ends it.
    jo.page.goto(FEDIS + ACCESS)
    at(jo.page, ACCESS, METHODS)
    press(jo.main, "Create recovery codes")
    window = jo.page.get_by_role("dialog", name="Your recovery codes")
    expect(window.locator("code")).to_have_count(10)
    codes = [hide(code) for code in window.locator("code").all_text_contents()]
    press(window, "I have saved them")
    waiting = it.ask("direct", alex, jo)
    jo.visit("/notifications", "Inbox", seat)
    expect(jo.main).to_contain_text(it.letters[-1][2])
    old = act(jo.page, seat)["access_token"]
    lost, jo = jo, Computer(world, browser, "jo")
    it.jo = jo
    it.computers.append(jo)
    if jo.person.passkey:
        steps = recovering(world, jo.context, jo.person, codes)
        jo.take(steps.visit())
        steps.ask(jo.page)
        steps.enter(jo.page, steps.mailed(), codes[0])
        expect(jo.page.get_by_text("Both codes are right.")).to_be_focused()
        inspect(jo.page)
        cdp, key = admin.virtual_passkeys(jo.page)
        press(jo.page, "Create passkey")
        expect(jo.page.get_by_text("Your new passkey is ready.")).to_be_visible()
        press(jo.page, "Use it and end everything else")
        expect(jo.page.get_by_text("Everything else has ended.")).to_be_focused()
        assert steps.mailed() == "notice"
        (passkey,) = cdp.send("WebAuthn.getCredentials", key)["credentials"]
        hide(passkey["privateKey"])
        press(jo.main, "Sign in with a passkey")
        signed_in(jo.page)
    else:
        jo.page.goto(FEDIS + ACCESS)
        sign_in(jo.page, jo.person)
    # With two profiles Jo chooses one before the page about the sign-in opens.
    jo.main.get_by_role("button", name="@jo").press("Enter")
    at(jo.page, ACCESS, METHODS)
    if jo.person.passkey:
        expect(jo.main).to_contain_text("You have no recovery codes.")
    else:
        # Without a recovery Jo has to end the lost browser.
        press(jo.main, "Sign out all others")
        window = jo.page.get_by_role("dialog", name="Sign out all other browsers?")
        press(window, "Sign out all others")
        expect(notice_of(jo.page)).to_have_text("Signed out.")
    inspect(jo.page)
    at(lost.page, "/notifications", "Sign in")
    expect(lost.main).to_contain_text("You're signed out.")
    call(lost.page, "GET", "/api/v1/notifications", bearer=old, status=401)
    assert it.due(waiting) == [alex], "the lost device still receives"
    if lost.engine != "webkit":
        left = {"device": None, "alerts": []}
        admin.wait_for(
            lambda: lost.page.wait_for_timeout(100) or lost.page.evaluate(SHOWN) == left
        )
    it.compare(alex=OWNS, jo=MANAGES)
    it.ask("direct", alex)
    jo.switch_on(seat)

    def change(*steps):
        """Let Alex choose something about Jo and confirm it."""
        alex.visit(TEAM, "Team", team)
        press(group("Who is in the team"), "Change rights of @jo")
        window = page.get_by_role("dialog", name="@jo")
        for step in steps:
            press(window, step)
        press(window, "Change now")
        return window

    # Alex takes away what Jo is just reading. The alert about it is still waiting.
    waiting = it.ask("direct", alex, jo)
    jo.act_for(seat)
    private = show(jo.page, world.posts["direct"], "team")
    both = "read private mentions; write, edit and delete private mentions"
    window = change(f"Take away: {both}")
    expect(window.get_by_role("status")).to_have_text("Changed.")
    expect(notice_of(jo.page)).to_have_text(
        f"An owner has changed what you can do for @team. You can no longer: {both}."
    )
    expect(private).to_have_count(0)
    assert it.due(waiting) == [alex], "an alert outlived the right to read"
    it.compare(alex=OWNS, jo=MANAGES - {"readPrivate", "writePrivate"})
    it.ask("direct", alex)
    it.ask("public", alex, jo)
    window = change("Make editor")
    expect(window.get_by_role("status")).to_have_text("Changed.")
    it.compare(alex=OWNS, jo=EDITS)
    it.ask("direct", alex)
    it.ask("public", alex, jo)

    # The new owner reads everything again. Alex is a manager and leaves.
    change("Hand over ownership")
    expect(notice_of(page)).to_contain_text("Your role for @team is now: Manager.")
    expect(notice_of(jo.page)).to_contain_text("Your role for @team is now: Owner.")
    it.compare(alex=MANAGES, jo=OWNS)
    waiting = it.ask("direct", alex, jo)
    old = act(page, team)["access_token"]
    alex.visit(TEAM, "Team", team)
    press(main, "Leave the team")
    window = page.get_by_role("dialog", name="Leave @team?")
    press(window, "Leave the team")
    expect(notice_of(page)).to_have_text("You have left the team of @team.")
    expect(main).to_contain_text("Who can act for @alex.")
    inspect(page)
    call(page, "GET", "/api/v1/notifications", bearer=old, status=401)
    assert it.due(waiting) == [jo], "an alert outlived the membership"
    # An alert that is still on the screen leads to nothing.
    alex.visit(f"/notifications?alert={waiting}&profile={team}", "Inbox", mine["alex"])
    expect(notice_of(page)).to_contain_text("no longer here")
    expect(main).not_to_contain_text("Question")
    it.compare(alex=None, jo=OWNS)
    it.ask("direct", jo)
    it.ask("public", alex, to="alex")
    jo.visit(TEAM, "Team", seat)
    inspect(jo.page)

    # Kim has kept the role all the time, and the history names everybody.
    roles = f"""SELECT string_agg(u.email||':'||m.role,' ' ORDER BY m.role)
        FROM fedis.account_memberships m JOIN fedis.users u ON u.id=m.user_id
        WHERE m.account_id={it.ids["team"]}"""
    assert world.sql(roles) == "kim@one.test:editor jo@one.test:owner"
    history = world.sql(f"""SELECT split_part(a.email,'@',1),split_part(u.email,'@',1),
            h.old_role,h.new_role,h.old_overrides<>h.new_overrides
        FROM fedis.membership_history h JOIN fedis.users a ON a.id=h.actor_user_id
        JOIN fedis.users u ON u.id=h.user_id
        WHERE h.account_id={it.ids["team"]} ORDER BY h.id""").splitlines()
    assert history == [
        "alex|jo||manager|f",
        "alex|jo|manager|manager|t",
        "alex|jo|manager|editor|t",
        "alex|jo|editor|owner|f",
        "alex|alex|owner|manager|f",
        "alex|alex|manager||f",
    ]

    # Nothing secret or private stays in any browser, and no log names a device.
    private = {words for _, _, words in it.letters}
    private |= {"Harbour direct", "Harbour private", "The key is below the mat."}
    for one in [*(computer.page for computer in it.computers), it.reader]:
        kept = one.evaluate(KEPT)
        assert json.loads(kept)[-2:] == [[], []], "a database or cache is left"
        assert not any(secret in kept for secret in hidden), "a secret is kept"
        assert not any(text in kept for text in private), "a private text is kept"
    hidden.update(one.device["endpoint"] for one in it.computers)
    browser.close()


def prove_installable(context, page):
    """Chromium offers to install the client, but never in a private window."""
    cdp = context.new_cdp_session(page)
    manifest = cdp.send("Page.getAppManifest")
    assert manifest["url"] == FEDIS + "/manifest.webmanifest" and not manifest["errors"]
    errors = cdp.send("Page.getInstallabilityErrors")["installabilityErrors"]
    # The certificate of the drill has no known issuer.
    ours = {"in-incognito", "not-from-secure-origin"}
    assert {error["errorId"] for error in errors} <= ours, errors


def context_id(cdp, context):
    """The name of a context in CDP"""
    page = context.new_page()
    page.goto("about:blank#drill")
    targets = cdp.send("Target.getTargets")["targetInfos"]
    (found,) = (one for one in targets if one["url"] == "about:blank#drill")
    page.close()
    return found["browserContextId"]


def search_logs(world):
    logs = "".join(admin.docker("logs", container) for container in world.services)
    assert not any(secret in logs for secret in hidden), "a log contains a secret"


def run_engine(stack, engine, part, visit):
    findings = []

    def report(*finding):
        findings.append(": ".join(finding))

    say(f"{engine}: starting an empty instance for the {part}")
    case = part in CASE_PARTS
    world = start(stack, report, develop=False, case_story=case)
    driver = stack.enter_context(sync_playwright())
    chromium = driver.chromium.launch()
    try:
        if not case:
            seed(world, chromium)
        browser = chromium
        if engine != "chromium":
            browser = getattr(driver, engine).launch()
            for person in world.people.values():
                person.passkey = person.key = None
        say(f"{engine} {browser.version}: {part}")
        prove_watch(world, browser)
        visit(world, browser)
    finally:
        for finding in dict.fromkeys(findings):
            say(f"{engine}: {finding}")
    assert not findings, "the client caused findings"
    search_logs(world)
    say(f"{engine}: {part} passed")


CASE_PARTS = {
    "case by keyboard": partial(browser_case, viewport={"width": 1280, "height": 720}),
    "case at phone width": partial(
        browser_case, viewport={"width": 390, "height": 844}
    ),
    "case via REST": rest_case,
}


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
    parser.add_argument("--story", action="store_true", help="skip the rehearsal")
    parser.add_argument("--dev", action="store_true", help="keep running with Vite")
    parser.add_argument("--part", action="append", help="run only the named part")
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
    # Each part starts with fresh data.
    parts = {"rehearsal": rehearse, "composer": compose, "replies": reply}
    parts["close details"] = close_details
    parts |= {"open conversation from Home": open_from_home, "post links": post_links}
    parts |= {"quotes": quote, "polls": poll, "files": attach}
    parts |= {"stray files": stray, "edits": amend}
    parts |= {"deletions": withdraw, "reactions": respond, "saved posts": collect}
    parts |= {"inbox": receive, "long inbox": sift, "requests": admit}
    parts |= {"follows": befriend, "blocks": part_ways, "search": discover}
    parts |= {"lists": arrange, "profile": introduce, "reports": report}
    parts |= {"shared profile": share_profile}
    parts |= {
        "access": oversee,
        "request for recovery": ask_for_access,
        "app access": give_access,
    }
    parts |= {"team": cooperate, "lost profile": dismiss, "alerts": ring}
    parts |= {"team changes hands": change_hands, "instance": govern}
    parts |= {"staff at once": govern_together}
    parts |= {
        "cases": work_through,
        "cases at once": work_together,
        "staff alerts": staff_alert_inbox,
    }
    parts |= {"decisions": judge, "decisions at once": judge_together}
    parts |= {"decisions within rights": judge_within_rights}
    parts |= {"people": look_up, "people within rights": look_up_within_rights}
    parts |= {"appeals": answer_appeals, "appeals within rights": answer_within_rights}
    parts |= {"appealing a decision": appeal_a_decision}
    parts |= {"servers": manage_servers}
    parts |= {"audit": read_audit_log}
    # Only Chromium simulates what these need. One engine is enough for the rights.
    keys = {"rights": prove_rights}
    keys |= {"ways to sign in": add_ways, "security key": add_key, "recovery": recover}
    parts |= keys
    if options.story:
        parts = {}
    parts |= {
        "story by keyboard": partial(tell, language="en"),
        "story in German": partial(tell, language="de"),
    }
    parts |= CASE_PARTS
    if options.part:
        unknown = set(options.part) - parts.keys()
        if unknown or options.dev:
            parser.error(
                f"unavailable parts: {', '.join(sorted(unknown or options.part))}"
            )
        parts = {name: parts[name] for name in options.part}
    steps = (
        [develop]
        if options.dev
        else [
            partial(run_engine, engine=engine, part=part, visit=visit)
            for engine in ([options.engine] if options.engine else ENGINES)
            for part, visit in parts.items()
            if (engine == "chromium" or part not in keys)
            and (visit is not rest_case or engine == (options.engine or ENGINES[0]))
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

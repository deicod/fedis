"""M10-05 through M10-12. Run with uv run --with playwright tests/elk.py IMAGE ELK_CHECKOUT."""

import hashlib
import http.client
import json
import os
import re
import secrets
import socket
import subprocess
import sys
import traceback
from contextlib import ExitStack
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

import admin
from playwright.sync_api import expect

REVISION = "ace6a4c43a8d13c753a4bbd72a03adecbab250dc"
ELK = "https://elk.test"
FEDIS = "https://one.test"
CALLBACK = ELK + "/api/one.test/oauth/https%3A%2F%2Felk.test"
HOME = FEDIS + "/api/v1/timelines/home"
VERIFY = FEDIS + "/api/v1/accounts/verify_credentials"


class Proxy(admin.Proxy):
    intercept_consent = False
    do_OPTIONS = admin.Proxy.do_GET

    def write_response(self, res):
        if self.path == "/api/v1/apps" and self.command == "POST":
            self.server.registrations.append(res.status)
        if self.path == "/api/one.test/login":
            body = res.read()
            self.server.logins.append((res.status, body))
            self.wfile.write(body)
        else:
            super().write_response(res)

    def upstream(self):
        if self.headers["Host"] == "one.test":
            return super().upstream()
        assert self.headers["Host"] == "elk.test"
        self.headers.replace_header("Accept-Encoding", "identity")
        conn = http.client.HTTPConnection("elk.test")
        conn.sock = socket.socket(socket.AF_UNIX)
        conn.sock.settimeout(10)
        conn.sock.connect(str(self.server.elk))
        return conn


def start_elk(stack, work, proxy, checkout):
    # No external network. Nitro listens on a Unix socket. A separate TCP
    # relay carries Node's TLS connections to the same proxy as Chromium.
    shared = work / "shared"
    shared.mkdir(mode=0o700)
    proxy.elk = shared / "elk.sock"
    relay = subprocess.Popen(
        [
            "socat",
            f"UNIX-LISTEN:{shared}/fed.sock,fork",
            f"TCP:127.0.0.1:{proxy.server_port}",
        ],
        stderr=subprocess.DEVNULL,
    )
    stack.callback(relay.wait)
    stack.callback(relay.terminate)
    node = admin.docker(
        "run",
        "-d",
        "--network=none",
        "--log-driver=none",
        "--user",
        f"{os.getuid()}:{os.getgid()}",
        "--add-host=one.test:127.0.0.1",
        "-v",
        f"{checkout}/.output:/elk/.output:ro",
        "-v",
        f"{shared}:/data",
        "-v",
        f"{work}/ca.pem:/ca.pem:ro",
        "-e",
        "NODE_EXTRA_CA_CERTS=/ca.pem",
        "-e",
        "NUXT_PUBLIC_DEFAULT_SERVER=one.test",
        "-e",
        "NUXT_STORAGE_FS_BASE=/data/cache",
        "-e",
        "NITRO_UNIX_SOCKET=/data/elk.sock",
        "-w",
        "/elk",
        "node:24-bookworm",
        "sh",
        "-ec",
        """umask 077
        node -e 'const net = require("node:net");
          net.createServer(s => {
            const peer = net.connect("/data/fed.sock");
            s.on("error", () => peer.destroy());
            peer.on("error", () => s.destroy());
            s.pipe(peer).pipe(s);
          }).listen(443, "127.0.0.1")' &
        exec node .output/server/index.mjs""",
    )
    stack.callback(admin.docker, "rm", "-fv", node)
    admin.wait_for(proxy.elk.exists)
    return shared / "cache"


def drill(stack):
    checkout = Path(sys.argv[2]).resolve()
    assert (
        subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=checkout, text=True
        ).strip()
        == REVISION
    )
    subprocess.run(["git", "diff", "--quiet", "HEAD"], cwd=checkout, check=True)
    assert REVISION in (checkout / ".output/server/chunks/nitro/nitro.mjs").read_text()
    work, proxy, _, sql, _, _, run, service = admin.fixture(stack, Proxy, ELK)
    # Never print a proxy traceback for a cancelled navigation.
    proxy.handle_error = lambda *args: None
    proxy.logins = []
    proxy.registrations = []
    cache = start_elk(stack, work, proxy, checkout)
    handoff = run(
        "admin", "create", "--username", "alex", "--email", "alex@one.test"
    ).splitlines()[-1]
    service("serve")
    service("worker")
    nss = work / ".pki/nssdb"
    nss.mkdir(parents=True)
    subprocess.run(
        ["certutil", "-N", "-d", f"sql:{nss}", "--empty-password"], check=True
    )
    subprocess.run(
        [
            "certutil",
            "-A",
            "-d",
            f"sql:{nss}",
            "-n",
            "test",
            "-t",
            "C,,",
            "-i",
            work / "ca.pem",
        ],
        check=True,
    )
    rules = f"MAP one.test:443 127.0.0.1:{proxy.server_port}, MAP elk.test:443 127.0.0.1:{proxy.server_port}, MAP * ~NOTFOUND"
    page, _, _ = admin.browser_page(stack, rules, home=work)
    page.set_default_timeout(10000)
    page.context.route(
        "**/*",
        lambda route: (
            route.continue_()
            if route.request.url.startswith((ELK + "/", FEDIS + "/"))
            else route.abort()
        ),
    )
    print("Enrolling", flush=True)
    page.goto(FEDIS + "/enroll")
    page.fill("#email", "alex@one.test")
    page.fill("#handoff", handoff)
    admin.stages.put("ok")
    with page.expect_response("**/passkeys") as req:
        page.click("#send")
    assert req.value.status == 204
    page.fill("#confirmation", admin.received.get(timeout=15)[1])
    page.click("#register")
    expect(page.locator("#status")).to_contain_text("Passkey created")
    sql("""INSERT INTO fedis.posts(id,author_id,object_uri,url,published_at,received_at,content_html,audience,source_text)
        SELECT 65536+n,id,'https://one.test/post/'||n,'https://one.test/post/'||n,
        now(),now(),'<p>FixturePost'||n||'</p>','public','FixturePost'||n
        FROM fedis.accounts CROSS JOIN generate_series(1,45) n WHERE username='alex';
        INSERT INTO fedis.home_entries SELECT author_id,id FROM fedis.posts;""")
    authorize(page, cache, sql, proxy)
    print("Elk callback, profile and both home pages passed")


def authorize(page, cache, sql, proxy):
    print("Checking public registration", flush=True)
    logins = proxy.logins
    requests = []
    pages = []

    def observe(response):
        if response.url == ELK + "/api/one.test/login":
            requests.append(response.request.post_data)
        if response.url.startswith(HOME + "?") and response.request.method == "GET":
            pages.append(response)

    page.on("response", observe)

    def login():
        page.goto(ELK)
        with page.expect_response(FEDIS + "/oauth/authorize?*") as auth:
            page.get_by_role("button", name="Sign in", exact=True).first.click()
            server = page.locator("input[inputmode=url]")
            server.fill("one.test")
            server.press("Enter")
        query = parse_qs(urlsplit(auth.value.url).query)
        assert "code_challenge" not in query and query["redirect_uri"] == [CALLBACK]
        if auth.value.status == 400:
            assert auth.value.json()["error"] == "invalid_request"
        return auth.value.status, query["client_id"][0]

    status, client = login()
    assert status == 400
    (entry,) = cache.rglob("elk-test.json")
    app = json.loads(entry.read_text())
    assert app["client_id"] == client and re.fullmatch("[a-f0-9]{64}", client)
    assert app["redirect_uris"] == [CALLBACK]
    assert entry.stat().st_mode & 0o077 == 0
    secret = app["client_secret"]
    assert proxy.registrations == [200]
    assert logins[0][0] == 200 and secret.encode() not in logins[0][1]
    assert secret not in requests[0]
    digest = hashlib.sha256(secret.encode()).hexdigest()
    assert (
        sql(f"""SELECT count(*) FROM fedis.oauth_applications WHERE client_id='{client}'
        AND callbacks=ARRAY['{CALLBACK}'] AND NOT confidential AND encode(secret_digest,'hex')='{digest}'""")
        == "1"
    )
    sql(f"SET ROLE fedis_operator; SELECT fedis.enroll_client('{client}')")
    assert login() == (303, client)
    print("Checking denial", flush=True)
    page.click("#login")
    page.get_by_role("button", name="Deny").click()
    page.wait_for_url(CALLBACK + "?*")
    assert parse_qs(urlsplit(page.url).query)["error"] == ["access_denied"]
    assert (
        sql(
            "SELECT (SELECT count(*) FROM fedis.authorization_codes)+count(*) FROM fedis.user_tokens"
        )
        == "0"
    )
    assert login() == (303, client)
    print("Checking approval", flush=True)
    page.get_by_label("@alex").check()
    with (
        page.expect_response(VERIFY + "*") as verified,
        page.expect_response(CALLBACK + "?*") as callback,
    ):
        page.get_by_role("button", name="Approve").click()
    assert callback.value.status == 302 and "code" in parse_qs(
        urlsplit(callback.value.url).query
    )
    assert urlsplit(callback.value.headers["location"]).path == "/signin/callback"
    account = verified.value.json()
    assert account["username"] == "alex" and account["id"] == sql(
        "SELECT id FROM fedis.accounts WHERE username='alex'"
    )
    page.wait_for_url(ELK + "/home")
    check_home(page, pages, account["id"])
    auth = verified.value.request.header_value("authorization")
    for path in ("/api/v1/announcements", "/api/v2/filters"):
        assert request_json(page, FEDIS + path, auth, 200) == []
    check_tags(page, auth)
    page.goto(ELK + "/home")
    publish(page, sql)
    check_picker(page)
    check_lists(page, sql, auth)
    check_follow_requests(page, sql, auth, account["id"])
    assert proxy.registrations == [200]
    check_discovery(page, sql)
    assert len(logins) == len(requests) == 3
    assert all(secret.encode() not in body for _, body in logins)
    assert all(secret not in data for data in requests)
    sql(f"SET ROLE fedis_operator; SELECT fedis.withdraw_client('{client}')")


def request_json(page, url, auth, status, body=None, key=None):
    headers = {"Authorization": auth} if auth is not None else {}
    if key:
        headers["Idempotency-Key"] = key
    if body is not None:
        headers["Content-Type"] = "application/json"
    code, result = page.evaluate(
        """async ([url, headers, body]) => {
            const response = await fetch(url, {headers, redirect:"error",
                method: body ? "POST" : "GET",
                body: body ? JSON.stringify(body) : undefined});
            return [response.status, await response.json()];
        }""",
        [url, headers, body],
    )
    assert code == status
    return result


def check_discovery(page, sql):
    v1 = FEDIS + "/api/v1/instance"
    v2 = FEDIS + "/api/v2/instance"
    cache = """() => JSON.parse(localStorage.getItem('elk-servers'))?.['one.test']"""
    normal = page.evaluate(cache)
    assert (
        normal["domain"] == "one.test" and normal["registrations"]["enabled"] is False
    )
    for enabled in (False, True):
        sql(f"UPDATE fedis.instance SET public_signup={enabled}")
        legacy = request_json(page, v1, None, 200)
        current = request_json(page, v2, None, 200)
        assert legacy["registrations"] is current["registrations"]["enabled"] is enabled
        assert legacy["uri"] == current["domain"] == "one.test"
        assert legacy["version"] == current["version"] == normal["version"]
        limits = current["configuration"]
        assert limits.pop("urls")["streaming"] == legacy["urls"]["streaming_api"]
        assert legacy["configuration"] == limits

    def missing(route):
        if route.request.method == "GET":
            route.fulfill(
                status=404,
                json={"error": "Not found"},
                headers={"Access-Control-Allow-Origin": ELK},
            )
        else:
            route.fallback()

    page.route(v2, missing)
    with page.expect_response(
        lambda r: r.url == v1 and r.request.method == "GET"
    ) as fallback:
        page.goto(ELK + "/home")
    assert fallback.value.status == 200
    page.wait_for_function(f"() => ({cache})()?.registrations === true")
    converted = page.evaluate(cache)
    assert converted["domain"] == "one.test"
    assert converted["configuration"] == normal["configuration"]
    assert converted["configuration"]["urls"]["streaming"] == "wss://one.test"
    page.unroute(v2, missing)
    sql("UPDATE fedis.instance SET public_signup=false")
    print("Verified public discovery and Elk's v2 404 fallback")


def check_tags(page, auth):
    def api(path, body=None):
        return request_json(page, FEDIS + "/api/v1/" + path, auth, 200, body)

    assert api("followed_tags") == []
    api("tags/CAFE%CC%81/follow", {})
    api("tags/caf%C3%A9/follow", {})
    tags = api("followed_tags")
    assert [tag["name"] for tag in tags] == ["café"]
    with page.expect_response(
        lambda r: (
            r.url.split("?")[0] == FEDIS + "/api/v1/followed_tags"
            and r.request.method == "GET"
        )
    ) as response:
        page.locator('a[href="/hashtags"]:visible').first.click()
    assert response.value.json() == tags
    expect(page.locator("h4").get_by_text("café", exact=True).first).to_be_visible()
    api("tags/caf%C3%A9/unfollow", {})
    assert api("followed_tags") == []
    print("Verified Elk hashtag card and direct follow and unfollow")


def check_lists(page, sql, auth):
    bob = sql("SELECT id FROM fedis.accounts WHERE username='bob'")

    def api(path, body=None):
        return request_json(page, FEDIS + "/api/v1/" + path, auth, 200, body)

    assert api("lists") == []
    api(f"accounts/{bob}/follow", {})
    entry = api("lists", {"title": "FixtureList", "exclusive": True})
    members = f"lists/{entry['id']}/accounts"
    api(members, {"account_ids": [bob]})
    assert api(f"accounts/{bob}/lists") == [entry]
    assert [a["id"] for a in api(members + "?limit=1000")] == [bob]
    with page.expect_response(
        lambda r: (
            r.url.split("?")[0] == FEDIS + "/api/v1/lists" and r.request.method == "GET"
        )
    ) as lists:
        page.goto(ELK + "/lists")
    assert lists.value.json() == [entry]
    expect(page.get_by_text("FixtureList", exact=True).first).to_be_visible()
    print("Verified Elk lists and direct membership reads")


def check_follow_requests(page, sql, auth, target):
    requester = reader(sql, "dave")
    sql("UPDATE fedis.accounts SET locked=true WHERE username='alex'")
    url = FEDIS + "/api/v1/follow_requests"
    account = FEDIS + "/api/v1/accounts/" + target
    assert request_json(page, url, auth, 200) == []
    request_json(page, account + "/follow", requester, 200, {})
    pending = request_json(page, url, auth, 200)
    assert [a["acct"] for a in pending] == ["dave"]
    assert request_json(page, url, requester, 200) == []
    request_json(page, account + "/unfollow", requester, 200, {})
    assert request_json(page, url, auth, 200) == []
    print("Verified incoming follow requests directly from Elk's origin")


def check_picker(page):
    # The first opening in this fresh profile must fetch the catalog.
    editor = page.locator('[contenteditable="true"]').first
    editor.click()
    url = FEDIS + "/api/v1/custom_emojis"
    with page.expect_response(
        lambda r: r.url == url and r.request.method == "GET"
    ) as catalog:
        page.get_by_role("button", name="Add emojis").first.click()
    assert catalog.value.status == 200 and catalog.value.json() == []
    page.locator('em-emoji-picker button[aria-label="😀"]').first.click()
    expect(editor.locator('img[alt="😀"]')).to_be_visible()
    print("Verified cold emoji catalog and standard emoji insertion")


def reader(sql, name):
    token = secrets.token_hex(32)
    digest = hashlib.sha256(token.encode()).hexdigest()
    sql(f"""SELECT fedis.provision_owner('{name}@one.test','{name}',sha256('{name}'));
        UPDATE fedis.users SET state='active',handoff_digest=NULL,handoff_expires_at=NULL
        WHERE id IN (SELECT user_id FROM fedis.account_memberships m
            JOIN fedis.accounts a ON a.id=m.account_id WHERE a.username='{name}');
        INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,
            application_id,grant_generation,callback,scopes)
        SELECT decode('{digest}','hex'),sha256('{name}'),m.id,app.id,
            app.grant_generation,app.callbacks[1],ARRAY['read','write']
        FROM fedis.account_memberships m JOIN fedis.accounts a ON a.id=m.account_id
        CROSS JOIN fedis.oauth_applications app WHERE a.username='{name}'""")
    return "Bearer " + token


def publish(page, sql):
    print("Publishing from Elk", flush=True)
    follower = reader(sql, "bob")
    unrelated = reader(sql, "carol")
    sql("""INSERT INTO fedis.local_follows(follower,followed,active)
        SELECT b.id,a.id,true FROM fedis.accounts a CROSS JOIN fedis.accounts b
        WHERE a.username='alex' AND b.username='bob'""")
    page.reload()
    expect(page.get_by_text("FixturePost45", exact=True)).to_be_visible()
    page.locator('[contenteditable="true"]').first.fill("FixtureDraft")
    page.get_by_label("Change content visibility").first.click()
    page.get_by_text("Followers only", exact=True).click()
    url = FEDIS + "/api/v1/statuses"
    with page.expect_response(
        lambda r: r.url == url and r.request.method == "POST"
    ) as created:
        page.locator(".publish-button").first.click()
    response = created.value
    request = response.request
    assert request.header_value("content-type") == "application/json"
    assert not request.header_value("idempotency-key")
    draft = request.post_data_json
    assert draft == {
        "status": "FixtureDraft",
        "quote_approval_policy": "public",
        "visibility": "private",
        "sensitive": False,
        "spoiler_text": "",
        "language": "en",
        "media_ids": [],
    }
    assert response.status == 200
    post = response.json()
    assert post["visibility"] == "private" and post["content"] == "<p>FixtureDraft</p>"
    author = request.header_value("authorization")
    with page.expect_response(
        lambda r: r.url.startswith(HOME + "?") and r.request.method == "GET"
    ) as home:
        page.reload()
    assert any(item["id"] == post["id"] for item in home.value.json())
    expect(page.get_by_text("FixtureDraft", exact=True)).to_be_visible()

    def api(auth, status, *, body=None, key=None, path=""):
        return request_json(page, url + path, auth, status, body, key)

    path = "/" + post["id"]
    assert api(follower, 200, path=path)["content"] == post["content"]
    assert api(unrelated, 200, path="/65581")["content"] == "<p>FixturePost45</p>"
    api(unrelated, 404, path=path)
    api(
        follower,
        422,
        body={
            "status": "Quote",
            "visibility": "public",
            "quoted_status_id": post["id"],
        },
    )
    for fields in [{"quote_policy": "nobody"}, {"quote_approval_policy": "followers"}]:
        api(author, 422, body=draft | fields)
    closed = api(
        author,
        200,
        body=draft
        | {
            "status": "ClosedDraft",
            "visibility": "public",
            "quote_approval_policy": "nobody",
        },
    )
    api(
        follower,
        422,
        body={
            "status": "Quote",
            "visibility": "public",
            "quoted_status_id": closed["id"],
        },
    )
    # Elk omits the key. Exercise keyed retries with a distinct text.
    keyed = draft | {"status": "KeyedDraft"}
    first = api(author, 200, body=keyed, key="retry")
    assert api(author, 200, body=keyed, key="retry")["id"] == first["id"]
    assert (
        sql("""SELECT string_agg(source_text,',' ORDER BY source_text)
        FROM fedis.posts WHERE source_text IN ('FixtureDraft','KeyedDraft','Quote')""")
        == "FixtureDraft,KeyedDraft"
    )
    print("Verified private draft, quote restrictions and keyed replay")


def check_home(page, pages, account):
    print("Checking virtualized home timeline", flush=True)
    # Elk removes cards outside the viewport. Walk overlapping windows and
    # require every seeded card in order, including across the cursor.
    posts = page.get_by_text(re.compile(r"^FixturePost[0-9]+$"))
    expect(posts.first).to_have_text("FixturePost45", timeout=15000)
    seen = 0
    for _ in range(50):
        window = posts.all_text_contents()
        if window:
            start = 45 - int(window[0].removeprefix("FixturePost"))
            assert 0 <= start <= seen
            assert window == [
                f"FixturePost{45 - i}" for i in range(start, start + len(window))
            ]
            seen = max(seen, start + len(window))
        if seen >= 45:
            break
        page.mouse.move(640, 480)
        page.mouse.wheel(0, 400)
        page.wait_for_timeout(150)
    assert seen == 45

    # Hydration can restart the initial fetch. Check the actual pair
    # immediately around the first cursor, before issuing any direct probe.
    index = next(
        i for i, r in enumerate(pages) if "max_id" in parse_qs(urlsplit(r.url).query)
    )
    assert index > 0
    first, second = pages[index - 1 : index + 1]
    assert first.ok and second.ok
    initial, following = first.json(), second.json()
    assert initial and following
    items = initial + following
    assert [item["id"] for item in items] == [str(65536 + n) for n in range(45, 0, -1)]
    assert all(item["account"]["id"] == account for item in items)
    # Read the header in the browser's CORS context, not through DevTools.
    link = page.evaluate(
        """async ([url,authorization]) => {
        const response=await fetch(url,{headers:{authorization},redirect:"error"});
        return response.headers.get("Link");
    }""",
        [first.url, first.request.header_value("authorization")],
    )
    assert link == first.headers["link"]
    assert f'<{second.url}>; rel="next"' in link
    print("Verified page sizes", len(initial), len(following))


if __name__ == "__main__":
    if not __debug__ or os.getenv("DEBUG") or os.getenv("PWDEBUG"):
        sys.exit("Run with assertions enabled and debugging disabled")
    try:
        with ExitStack() as stack:
            drill(stack)
    except Exception as error:  # noqa: BLE001 - redact every failure
        # Playwright exceptions can include credentials and callback URLs.
        print(
            type(error).__name__,
            [
                f.lineno
                for f in traceback.extract_tb(error.__traceback__)
                if f.filename == __file__
            ],
        )
        sys.exit(1)

"""One day in the web client, with a follower on Mastodon v5.0.4 and Elk beside it.

bash docs/experiments/mastodon-pair.sh day ELK starts the servers and one of these
stories per engine. All containers share a network without any way out."""

import hashlib
import json
import os
import re
import secrets
import subprocess
import sys
import tempfile
import time
import traceback
from contextlib import contextmanager, suppress
from pathlib import Path

import playwright
from playwright.sync_api import TimeoutError as PlaywrightTimeout
from playwright.sync_api import expect, sync_playwright

import web
from web import at, hide, notice_of, press, say

FEDIS = web.FEDIS = "https://author.test"
MASTODON = "https://reader.test"
ELK = "https://elk.test"
ENGINE = sys.argv[4]
# Three engines share the servers, so each brings people of its own.
TAG = secrets.token_hex(2)
SILENT = "Fedis isn't answering."
KEPT = SILENT + " Your text is still here."
# WebKit resolves no name without a network. Node does, and reaches only these servers.
GATEWAY = """const [host, port] = process.argv[1].split(":");
require("node:http").createServer((_, answer) => answer.writeHead(502).end())
    .on("connect", ({ url }, browser) => {
        const [name, to] = url.split(":");
        const server = require("node:net").connect(Number(to), name, () =>
            browser.write("HTTP/1.1 200 OK\\r\\n\\r\\n"));
        browser.on("error", () => server.destroy());
        server.on("error", () => browser.destroy());
        browser.pipe(server).pipe(browser);
    }).listen(Number(port), host);"""
# WebKit cannot pass an upload on that somebody else has caught.
LOSE_UPLOAD = """() => {
    const { prototype } = XMLHttpRequest;
    const real = prototype.send;
    prototype.send = function (body) {
        prototype.send = real;
        this.onload = event => {
            window.uploaded = this.status;
            this.onerror(event);
        };
        this.send(body);
    };
}"""
LABELS = {
    "Public": "Post publicly",
    "Quiet public": "Post quietly",
    "Followers": "Post to followers",
}
GONE = "This post is gone or not visible to you."


def soon(check, seconds=30):
    """Wait for something that both servers do in the background."""
    end = time.monotonic() + seconds
    while not check():
        assert time.monotonic() < end, "it did not happen in time"
        time.sleep(0.2)


def run(*command, text=None):
    return subprocess.run(
        command, input=text, check=True, capture_output=True, text=True
    ).stdout.strip()


class Servers:
    def __init__(self, proxy, database, mastodon):
        self.proxy, self.database, self.mastodon = proxy, database, mastodon

    def sql(self, query, database="pair"):
        psql = ("psql", "-h", "127.0.0.1", "-U", "postgres", "-XqAt")
        psql += ("-v", "ON_ERROR_STOP=1", database, "-f", "-")
        return run("docker", "exec", "-i", self.database, *psql, text=query)

    def rails(self, code):
        shell = "source /tmp/keys; bundle exec rails runner -"
        command = ("docker", "exec", "-i", self.mastodon, "bash", "-ec", shell)
        return run(*command, text=code).splitlines()[-1]


class Person:
    """Somebody with an API token. Members of Fedis also have both clients."""

    def __init__(self, driver, origin, name, token):
        self.name, self.token = name, token
        self.handle = name if origin == FEDIS else f"{name}@reader.test"
        headers = {"Authorization": "Bearer " + hide(token)} if token else {}
        self.requests = driver.request.new_context(
            base_url=origin, ignore_https_errors=True, extra_http_headers=headers
        )
        self.page = self.elk = None

    def ask(self, method, path, status=200, **options):
        for _ in range(100):
            answer = self.requests.fetch("/api/v1" + path, method=method, **options)
            # Fedis answers 206 until it has prepared the whole page.
            if answer.status != 206:
                break
            time.sleep(0.1)
        assert answer.status == status, (
            f"{method} {path.partition('?')[0]} returned {answer.status} to {self.name}"
        )
        return answer.json()

    def finds(self, number):
        answer = self.requests.get(f"/api/v1/statuses/{number}")
        assert answer.status in (200, 404), f"{self.name} got {answer.status}"
        return answer.json() if answer.status == 200 else None

    def home(self):
        return self.ask("GET", "/timelines/home?limit=40")


class Day:
    def __init__(self, servers, driver, browser, report):
        self.servers, self.sql = servers, servers.sql
        self.driver, self.browser, self.report = driver, browser, report
        self.people = {}

    def join(self, name):
        """Create a member of Fedis who is signed in to both clients."""
        local, cookie, token = (
            f"{name}{TAG}",
            secrets.token_hex(32),
            secrets.token_hex(32),
        )
        digest = [hashlib.sha256(one.encode()).hexdigest() for one in (cookie, token)]
        email = f"{local}@author.test"
        self.sql(f"""SELECT fedis.provision_owner('{email}','{local}',sha256('{local}'));
            UPDATE fedis.users SET state='active',handoff_digest=NULL,
                handoff_expires_at=NULL WHERE email='{email}';
            INSERT INTO fedis.browser_grants(digest,user_id,idle_until,ends_at)
                SELECT decode('{digest[0]}','hex'),id,now()+interval '1 day',
                    now()+interval '1 day' FROM fedis.users WHERE email='{email}';
            INSERT INTO fedis.user_tokens(token_digest,code_digest,membership_id,
                    application_id,grant_generation,callback,scopes)
                SELECT decode('{digest[1]}','hex'),sha256('{token}'),m.id,app.id,
                    app.grant_generation,app.callbacks[1],app.scopes
                FROM fedis.account_memberships m
                    JOIN fedis.accounts a ON a.id=m.account_id
                    CROSS JOIN (SELECT * FROM fedis.oauth_applications
                        WHERE id>0 ORDER BY id LIMIT 1) app
                WHERE a.username='{local}'""")
        person = Person(self.driver, FEDIS, local, token)
        person.id = person.ask("GET", "/accounts/verify_credentials")["id"]
        self.open_client(person, hide(cookie))
        self.open_elk(person)
        self.people[name] = person
        return person

    def open_client(self, person, cookie=None):
        context = self.browser.new_context(ignore_https_errors=True, locale="en-US")
        web.watch(context, self.report)
        if cookie:
            flags = {"secure": True, "httpOnly": True, "sameSite": "Strict"}
            name = {"name": "__Host-fedis-web", "value": cookie, "url": FEDIS + "/"}
            context.add_cookies([name | flags])
        context.set_default_timeout(10_000)
        person.page = context.new_page()

    def open_elk(self, person):
        context = self.browser.new_context(ignore_https_errors=True, locale="en-US")
        # Elk's composer waits for a language model of Chromium, and none can arrive here.
        context.add_init_script("delete globalThis.LanguageDetector")
        context.set_default_timeout(10_000)
        person.elk = context.new_page()
        if person.token:
            query = f"server=author.test&token={person.token}&vapid_key="
            person.elk.goto(f"{ELK}/signin/callback?{query}", wait_until="commit")

    def refresh(self):
        """Nobody has to wait because this day passes in two minutes."""
        self.sql("DELETE FROM fedis.abuse_counts")

    def visit(self, person, path, title, name=None):
        self.refresh()
        person.page.goto(FEDIS + path)
        at(person.page, path, title, name)

    def copies(self, words):
        """Count what both servers have with these words."""
        query = "SELECT count(*) FROM {} WHERE deleted_at IS NULL AND {} LIKE '%{}%'"
        return tuple(
            int(self.sql(query.format(table, column, words), database))
            for table, column, database in (
                ("fedis.posts", "content_html", "pair"),
                ("statuses", "text", "reader"),
            )
        )

    def remote(self, status):
        """Find this post of Fedis on Mastodon."""
        return self.sql(
            f"SELECT id FROM statuses WHERE uri='{status['uri']}'", "reader"
        )

    def compare(self, status, words, readers, at_home=()):
        """The API, the client, Elk and Mastodon agree on who can read a post, and
        each home has it once."""
        self.refresh()
        number, author = status["id"], status["account"]["acct"]
        local = [one for one in self.people.values() if one.page]
        for person in local:
            path = f"/@{author}/{number}"
            person.page.goto(FEDIS + path, wait_until="commit")
            person.elk.goto(f"{ELK}/author.test{path}", wait_until="commit")
        for name, person in self.people.items():
            if not person.page:
                continue
            may = name in readers
            found = person.finds(number)
            assert bool(found) == may, f"the API is wrong about {name}"
            assert not found or words in found["content"], f"{name} reads other words"
            article = person.page.locator(f"#detail [data-id='{number}'] > article")
            if may:
                expect(article).to_contain_text(words)
                expect(person.elk.locator("main")).to_contain_text(
                    words, timeout=20_000
                )
            else:
                expect(person.page.get_by_role("main")).to_contain_text(GONE)
                expect(person.page.locator("body")).not_to_contain_text(words)
                expect(person.elk.locator("main")).to_contain_text(
                    "Post not found", timeout=20_000
                )
                expect(person.elk.locator("body")).not_to_contain_text(words)
        for name in ("bob", "carol"):
            person = self.people[name]
            if name in readers:
                soon(lambda person=person: self.reads(person, status, words))
            else:
                copy = self.remote(status)
                assert not copy or not person.finds(copy), f"{name} can read it"
        for name, person in self.people.items():
            if not person.token:
                continue
            count = sum(one["uri"] == status["uri"] for one in person.home())
            assert count == (name in at_home), f"{name} has it {count} times in home"
        for name in ("alex", "sam", "kim", "lee"):
            person = self.people[name]
            person.page.goto(FEDIS + "/home", wait_until="commit")
        for name in ("alex", "sam", "kim", "lee"):
            page = self.people[name].page
            at(page, "/home", "Home")
            expect(page.locator("#list").get_by_role("status").first).to_be_attached()
            row = page.locator(f"#list [data-id='{number}']")
            expect(row).to_have_count(1 if name in at_home else 0)

    def reads(self, person, status, words):
        copy = self.remote(status)
        found = copy and person.finds(copy)
        return bool(found) and words in found["content"]


@contextmanager
def lost(page, method, pattern, arrives):
    """Lose one request, or only its answer."""
    taken, over = [], []

    def handle(route):
        if route.request.method != method or taken:
            return route.fallback()
        taken.append(route)
        if arrives:
            assert route.fetch().ok
        route.abort()
        over.append(route)

    page.route(pattern, handle)
    yield
    # Handlers only run while the page is asked something.
    for _ in range(200):
        if over:
            break
        page.wait_for_timeout(50)
    assert over, f"nothing sent {method}"
    page.unroute(pattern, handle)


@contextmanager
def offline(page, control):
    """The computer loses its network, also the live connection, right before
    somebody uses this control."""
    expect(control).to_be_visible()
    page.context.set_offline(True)
    try:
        yield
    finally:
        page.context.set_offline(False)


def tell(day):
    """Alex writes, Sam and Bob follow, Kim is named and Lee knows nobody."""
    alex, sam = day.join("alex"), day.join("sam")
    kim, lee = day.join("kim"), day.join("lee")
    names = [f"{name}{TAG}" for name in ("bob", "carol")]
    tokens = json.loads(
        day.servers.rails(f"""
        app = Doorkeeper::Application.find_by!(superapp: true)
        puts JSON.generate(%w[{" ".join(names)}].map do |name|
          user = User.create!(account: Account.new(username: name), agreement: true,
                              email: "#{{name}}@reader.test", password: SecureRandom.hex,
                              bypass_registration_checks: true, confirmed_at: Time.current)
          user.approve!
          Doorkeeper::AccessToken.create!(application: app, resource_owner_id: user.id,
                                          scopes: 'read write follow').token
        end)""")
    )
    for name, local, token in zip(("bob", "carol"), names, tokens):
        day.people[name] = Person(day.driver, MASTODON, local, token)
    bob = day.people["bob"]
    visitor = Person(day.driver, FEDIS, "visitor", None)
    day.open_client(visitor)
    day.open_elk(visitor)
    day.people["visitor"] = visitor
    everybody = set(day.people)
    followers = {"alex", "sam", "bob"}
    page = alex.page
    main = page.get_by_role("main")
    text = page.get_by_role("textbox", name="Text")
    alert = main.get_by_role("alert")
    posts = "**/api/v1/statuses"
    one = "**/api/v1/statuses/*"

    def choose(article, name, timeout=None):
        button(article, "More").press("Enter", timeout=timeout)
        role = "link" if name == "Edit post" else "button"
        article.get_by_role(role, name=name).press("Enter", timeout=timeout)

    def button(area, name):
        return area.get_by_role("button", name=name, exact=True)

    def told(person, words):
        expect(notice_of(person.page)).to_have_text(words)

    def row(person, status):
        return person.page.locator(f"#detail [data-id='{status['id']}'] > article")

    def open_post(person, status):
        path = f"/@{status['account']['acct']}/{status['id']}"
        day.visit(person, path, "Conversation")
        expect(row(person, status)).to_be_visible()
        return row(person, status)

    def publish(person, label, words, look=None):
        """Send a post without a network, lose the answer and send it once more."""
        tab = person.page
        area = tab.get_by_role("main")
        before = day.copies(words)
        with offline(tab, button(area, label)):
            press(area, label)
            expect(area.get_by_role("alert")).to_have_text(KEPT)
        assert day.copies(words) == before, "a post left without a network"
        # The text survives a reload. A page needs a moment to save it.
        tab.wait_for_timeout(300)
        tab.reload()
        expect(area.get_by_role("textbox", name="Text")).to_have_value(
            re.compile(words)
        )
        with lost(tab, "POST", posts, True):
            press(area, label)
            expect(area.get_by_role("alert")).to_have_text(KEPT)
        if look:
            look()
        press(area, label)
        expect(tab).to_have_url(re.compile(rf"/@{person.name}/\d+$"))
        assert day.copies(words)[0] == before[0] + 1, "a post is missing or doubled"
        return person.finds(tab.url.rpartition("/")[2])

    def write(person, words, audience):
        """Begin a post and return the name of the button that sends it."""
        day.visit(person, "/publish", "Write")
        area = person.page.get_by_role("main")
        area.get_by_role("textbox", name="Text").fill(words)
        # Whoever approves followers by hand starts with them, everybody else publicly.
        area.get_by_role("button", name=re.compile("^To (everyone|followers)$")).press(
            "Enter"
        )
        menu = area.get_by_role("group", name="Who can read this")
        menu.get_by_role("button", name=re.compile(f"^{audience}")).press("Enter")
        return LABELS.get(audience)

    # Everybody meets. Alex approves followers by hand.
    say("They follow each other")
    day.sql(f"UPDATE fedis.accounts SET locked=true WHERE id={alex.id}")

    def follow(person, handle, label, words):
        """Lose the request, then only the answer. The client finds out by itself."""
        path = f"/@{handle}"
        name = handle.partition("@")[0]
        day.visit(person, path, path[1:], name)
        detail = person.page.locator("#detail")
        with offline(person.page, button(detail, label)):
            press(detail, label)
            told(person, SILENT)
        with lost(person.page, "POST", "**/follow", True):
            press(detail, label)
            told(person, words)

    asked = "Request sent. You follow @{} as soon as it is approved.".format
    now = "You follow @{} now. New posts appear in Home.".format
    follow(sam, alex.name, "Ask to follow", asked(alex.name))
    follow(alex, sam.name, "Follow", now(sam.name))
    # Bob and Alex find each other by the whole address.
    target = day.servers.rails(
        f"puts ResolveAccountService.new.call('{alex.name}@author.test').id"
    )
    bob.ask("POST", f"/accounts/{target}/follow")
    page.goto(FEDIS + "/search")
    page.get_by_role("searchbox").fill(f"@{bob.handle}")
    page.keyboard.press("Enter")
    expect(page).to_have_url(f"{FEDIS}/@{bob.handle}")
    follow(alex, bob.handle, "Follow", asked(bob.handle))
    expect(page.locator("#detail")).to_contain_text("You follow", timeout=20_000)
    soon(lambda: len(alex.ask("GET", "/follow_requests")) == 2)
    day.visit(alex, "/follow_requests", "Follow requests")
    for person in (sam, bob):
        name = person.handle
        person_row = page.locator("#list article").filter(has_text=f"@{name}")
        with offline(page, button(person_row, "Approve")):
            press(person_row, "Approve")
            told(alex, SILENT)
        with lost(page, "POST", "**/authorize?*", True):
            press(person_row, "Approve")
            told(alex, SILENT)
        # The list can have learned the answer by itself, because it was offline before.
        approve = button(person_row, "Approve")
        with suppress(PlaywrightTimeout):
            approve.press("Enter", timeout=2000)
        expect(approve).to_have_count(0)
    soon(
        lambda: bob.ask("GET", f"/accounts/relationships?id[]={target}")[0]["following"]
    )
    web.inspect(page)

    # The same words must reach exactly those whom the author has chosen.
    say("Alex writes to every audience")
    words = f"To everybody {TAG}"
    label = write(alex, words, "Public")
    public = publish(alex, label, words, lambda: web.inspect(page))
    day.compare(public, words, everybody, followers)
    words = f"To all, quietly {TAG}"
    label = write(alex, words, "Quiet public")
    quiet = publish(alex, label, words)
    day.compare(quiet, words, everybody, followers)
    words = f"To followers {TAG}"
    label = write(alex, words, "Followers")
    private = publish(alex, label, words)
    day.compare(private, words, followers, followers)
    words = f"To followers and Kim {TAG}"
    label = write(alex, f"@{kim.name} {words}", "Followers")
    press(main, f"Add @{kim.name}")
    mention = publish(alex, label, words)
    day.compare(mention, words, followers | {"kim"}, followers)
    words = f"Only for you {TAG}"
    write(alex, f"@{kim.name} {words}", "Private mention")
    press(main, f"Add @{kim.name}")
    direct = publish(alex, f"Send to @{kim.name}", words)
    day.compare(direct, words, {"alex", "kim"}, {"alex"})
    words = f"Across the border {TAG}"
    write(alex, f"@{bob.handle} {words}", "Private mention")
    press(main, f"Add @{bob.handle}")
    abroad = publish(alex, f"Send to @{bob.handle}", words)
    day.compare(abroad, words, {"alex", "bob"}, {"alex", "bob"})

    say("They answer each other")

    def begin(person, status, key, path, title):
        """Answer or quote a post with a key."""
        open_post(person, status)
        expect(row(person, status)).to_be_focused()
        person.page.keyboard.press(key)
        at(person.page, f"/publish?{path}={status['id']}", title)
        return person.page.get_by_role("textbox", name="Text")

    words = f"Gladly {TAG}"
    answer = begin(sam, private, "r", "reply", f"Reply to @{alex.name}")
    answer.press("End")
    answer.press_sequentially(words)
    reply = publish(sam, "Post to followers", words)
    assert reply["in_reply_to_id"] == private["id"]
    # Sam's followers are Alex alone. Bob follows only Alex.
    day.compare(reply, words, {"alex", "sam"}, {"alex", "sam"})
    words = f"Thanks from Kim {TAG}"
    begin(kim, direct, "r", "reply", f"Reply to @{alex.name}").fill(words)
    thanks = publish(kim, f"Send to @{alex.name}", words)
    day.compare(thanks, words, {"alex", "kim"}, {"kim"})
    words = f"Hello from Mastodon {TAG}"
    status = {"status": f"@{alex.name}@author.test {words}", "visibility": "private"}
    status |= {"in_reply_to_id": day.remote(private)}
    theirs = bob.ask("POST", "/statuses", data=status)
    copy = f"SELECT id FROM fedis.posts WHERE object_uri='{theirs['uri']}'"
    soon(lambda: day.sql(copy))
    article = open_post(alex, alex.finds(day.sql(copy)))
    expect(article).to_contain_text(words)
    for person in (sam, kim, lee):
        assert not person.finds(day.sql(copy)), f"{person.name} reads Bob"

    say("Sam quotes and votes, Alex sends a photo")
    words = f"Worth reading {TAG}"
    begin(sam, public, "q", "quote", f"Quote @{alex.name}").fill(words)
    quote = publish(sam, "Post publicly", words)
    # Until Alex agrees nobody else learns which post it is.
    here = everybody - {"bob", "carol"}
    day.compare(quote, words, here, {"alex", "sam"})
    for person in (kim, visitor):
        assert public["id"] not in json.dumps(person.finds(quote["id"]))
    article = open_post(alex, quote)
    allow = button(article, "Allow quote")
    with offline(page, allow):
        allow.press("Enter")
        told(alex, SILENT)
    assert public["id"] not in json.dumps(kim.finds(quote["id"]))
    with lost(page, "POST", "**/quote/approve", True):
        allow.press("Enter")
    told(alex, "Quote allowed.")
    day.compare(quote, words, here, {"alex", "sam"})
    for person in (sam, kim, visitor):
        for tab in (open_post(person, quote), person.elk.locator("main")):
            expect(tab).to_contain_text(f"To everybody {TAG}")
    words = f"Tea or coffee {TAG}"
    label = write(alex, words, "Followers")
    press(main, "Add a poll")
    question = main.get_by_role("group", name="Poll")
    question.get_by_role("textbox", name="Answer 1").fill("Tea")
    question.get_by_role("textbox", name="Answer 2").fill("Coffee")
    poll = publish(alex, label, words)
    day.compare(poll, words, followers, followers)
    found = open_post(sam, poll).get_by_role("group", name="Poll")
    found.get_by_role("radio", name="Tea").press("Space")
    with offline(sam.page, button(found, "Vote")):
        press(found, "Vote")
        told(sam, SILENT)
    with lost(sam.page, "POST", "**/votes", True):
        press(found, "Vote")
        told(sam, "Voted.")
    theirs = bob.finds(day.remote(poll))["poll"]["id"]
    bob.ask("POST", f"/polls/{theirs}/votes", data={"choices": [1]})
    soon(lambda: alex.finds(poll["id"])["poll"]["votes_count"] == 2)
    counted = alex.finds(poll["id"])["poll"]["options"]
    assert [one["votes_count"] for one in counted] == [1, 1], counted

    words = f"Look at this {TAG}"
    label = write(alex, words, "Followers")
    files = main.get_by_role("group", name="Files", exact=True)
    picture = {"name": "dot.png", "mimeType": "image/png"}
    picture["buffer"] = web.png(64, 48, (30, 120, 90))
    with offline(page, button(main, label)):
        main.locator("input[type=file]").set_input_files([picture])
        expect(files).to_contain_text(SILENT)
    page.evaluate(LOSE_UPLOAD)
    press(files, "Try again")
    expect(files).to_contain_text(SILENT)
    assert page.evaluate("uploaded") in (200, 202), "the file never arrived"
    press(files, "Try again")
    ready = files.get_by_role("status")
    expect(ready).to_contain_text("The file is ready.", timeout=30_000)
    files.get_by_label("Description").fill("A green dot")
    photo = publish(alex, label, words)
    day.compare(photo, words, followers, followers)
    (attached,) = photo["media_attachments"]
    assert attached["description"] == "A green dot"
    shown = open_post(sam, photo).get_by_role("img", name="A green dot")
    web.loaded(shown)
    web.inspect(sam.page)
    for name in ("sam", "kim", "lee", "visitor"):
        answer = day.people[name].requests.get(attached["url"]).status
        assert (answer == 200) == (name == "sam"), f"{name} got {answer} for the photo"

    say("Alex changes a post, Sam reacts and somebody deletes")
    choose(open_post(alex, private), "Edit post")
    at(page, f"/publish?edit={private['id']}", "Edit post")
    words = f"To followers, corrected {TAG}"
    text.fill(words)
    with offline(page, button(main, "Save changes")):
        press(main, "Save changes")
        expect(alert).to_have_text(KEPT)
    with lost(page, "PUT", one, True):
        press(main, "Save changes")
        expect(alert).to_have_text(KEPT)
    press(main, "Save changes")
    told(alex, "Changes saved.")
    day.compare(private, words, followers, followers)
    assert len(alex.ask("GET", f"/statuses/{private['id']}/history")) == 2
    article = open_post(sam, public)
    for name, path, field in (
        ("Like", "favourite", "favourited"),
        ("Boost", "reblog", "reblogged"),
        ("Save", "bookmark", "bookmarked"),
    ):
        reaction = button(article, name)
        with offline(sam.page, reaction):
            reaction.press("Enter")
            told(sam, SILENT)
        expect(reaction).to_have_attribute("aria-pressed", "false")
        assert not sam.finds(public["id"])[field]
        with lost(sam.page, "POST", f"**/{path}", True):
            reaction.press("Enter")
        soon(lambda field=field: sam.finds(public["id"])[field])
        expect(reaction).to_have_attribute("aria-pressed", "true")
    bob.ask("POST", f"/statuses/{day.remote(public)}/favourite")
    soon(lambda: alex.finds(public["id"])["favourites_count"] == 2)
    assert alex.finds(public["id"])["reblogs_count"] == 1
    expect(open_post(alex, public)).to_contain_text("2 likes")
    # A boost brings the post to nobody a second time.
    day.compare(public, f"To everybody {TAG}", everybody, followers)

    def delete(status):
        article = open_post(alex, status)

        def order():
            choose(article, "Delete post")
            press(page.get_by_role("dialog", name="Delete this post?"), "Delete post")

        with offline(page, article):
            order()
            told(alex, SILENT)
        assert alex.finds(status["id"])
        with lost(page, "DELETE", one, True):
            order()
            told(alex, SILENT)
        # The live connection can bring the deletion before somebody tries again.
        with suppress(PlaywrightTimeout):
            choose(article, "Delete post", timeout=2000)
            press(page.get_by_role("dialog", name="Delete this post?"), "Delete post")
        expect(article).to_have_count(0)
        assert not alex.finds(status["id"])

    copy = day.remote(quiet)
    delete(quiet)
    soon(lambda: not bob.finds(copy))
    day.compare(quiet, f"To all, quietly {TAG}", set())

    say("Elk writes and reads the same")
    tab = alex.elk
    day.refresh()
    # Elk has no draft of a new profile until somebody has moved between two pages.
    tab.goto(ELK + "/compose")
    for name in ("Home", "Compose"):
        tab.get_by_role("link", name=name, exact=True).first.click()
        expect(tab).to_have_url(f"{ELK}/{name.lower()}")
    editor = tab.locator('[contenteditable="true"]').first
    words = f"Written in Elk {TAG}"
    editor.click()
    tab.keyboard.type(words)
    tab.get_by_label("Change content visibility").first.click()
    tab.get_by_text("Followers only", exact=True).click()
    with tab.expect_response(
        lambda r: r.url.endswith("/api/v1/statuses") and r.request.method == "POST"
    ) as sent:
        tab.locator(".publish-button").first.click()
    foreign = sent.value.json()
    assert foreign["visibility"] == "private"
    day.compare(foreign, words, followers, followers)
    tab = sam.elk
    tab.goto(f"{ELK}/author.test/@{alex.name}/{foreign['id']}")
    tab.get_by_role("button", name="Favorite", exact=True).first.click()
    soon(lambda: sam.finds(foreign["id"])["favourited"])
    article = open_post(sam, foreign)
    liked = button(article, "Like")
    expect(liked).to_have_attribute("aria-pressed", "true")
    liked.press("Enter")
    soon(lambda: not sam.finds(foreign["id"])["favourited"])
    tab.reload()
    expect(tab.get_by_role("button", name="Favorite", exact=True).first).to_be_visible()

    say("Alex mutes and blocks")

    def part(person, command, path, words):
        """Send a command from the menu of a profile, as in `follow`."""
        handle = person.handle
        day.visit(alex, f"/@{handle}", f"@{handle}", person.name)
        header = page.locator("#detail header").first
        dialog = page.get_by_role("dialog", name=f"{command} @{handle}?")

        def order():
            choose(header, f"{command} @{handle}")
            press(dialog, command)

        with offline(page, header):
            order()
            told(alex, SILENT)
        with lost(page, "POST", f"**/{path}", True):
            order()
            told(alex, words)

    part(sam, "Mute", "mute", f"@{sam.name} is muted until you unmute them.")
    day.compare(reply, f"Gladly {TAG}", {"alex", "sam"}, {"sam"})
    day.compare(photo, f"Look at this {TAG}", followers, followers)
    day.visit(alex, f"/@{sam.name}", f"@{sam.name}", sam.name)
    press(page.locator("#detail"), "Unmute")
    told(alex, f"@{sam.name} is no longer muted.")
    day.compare(reply, f"Gladly {TAG}", {"alex", "sam"}, {"alex", "sam"})
    ended = "@{} is blocked. Undo ends the block, but follows don't return.".format
    part(sam, "Block", "block", ended(sam.name))
    web.inspect(page)
    part(bob, "Block", "block", ended(bob.handle))
    soon(
        lambda: (
            not bob.ask("GET", f"/accounts/relationships?id[]={target}")[0]["following"]
        )
    )
    # Neither reads what comes next. Whoever may read public posts still does.
    words = f"After the block {TAG}"
    label = write(alex, words, "Followers")
    last = publish(alex, label, words)
    day.compare(last, words, {"alex"}, {"alex"})
    day.compare(public, f"To everybody {TAG}", everybody - {"sam"}, {"alex"})

    # Nothing of this day has gone further in the meantime.
    for status, words, author in (
        (direct, f"Only for you {TAG}", "alex"),
        (thanks, f"Thanks from Kim {TAG}", "kim"),
    ):
        day.compare(status, words, {"alex", "kim"}, {author})
        assert day.copies(words) == (1, 0), "it reached the other server"


def main():
    servers = Servers(*sys.argv[1:4])
    findings = []

    def report(*finding):
        findings.append(": ".join(finding))

    driver_path = Path(playwright.__file__).parent / "driver"
    box = run(
        *("docker", "run", "-d", "--init", f"--network=container:{servers.proxy}"),
        *("--log-driver=none", "--shm-size=1g", "--user=pwuser"),
        *("-v", f"{driver_path}:{driver_path}:ro", web.BROWSERS, "sleep", "1200"),
    )
    try:
        with tempfile.TemporaryDirectory() as work:
            node = Path(work) / "node"
            command = f'exec setsid docker exec -i {box} {driver_path}/node "$@"'
            node.write_text(f"#!/bin/sh\n{command}\n")
            node.chmod(0o700)
            os.environ["PLAYWRIGHT_NODEJS_PATH"] = str(node)
            with sync_playwright() as driver:
                gateway = f"127.0.0.5:{8100 + web.ENGINES.index(ENGINE)}"
                run(
                    "docker",
                    "exec",
                    "-d",
                    box,
                    f"{driver_path}/node",
                    "-e",
                    GATEWAY,
                    gateway,
                )
                browser = getattr(driver, ENGINE).launch(
                    proxy={"server": f"http://{gateway}"}
                )
                say(f"{ENGINE} {browser.version}: a day with a peer")
                began = time.monotonic()
                tell(Day(servers, driver, browser, report))
                assert not findings, "the client caused findings"
                say(f"{ENGINE}: the day passed in {time.monotonic() - began:.0f} s")
    finally:
        for finding in dict.fromkeys(findings):
            say(f"{ENGINE}: {finding}")
        run("docker", "rm", "-fv", box)


if __name__ == "__main__":
    if not __debug__ or os.getenv("DEBUG") or os.getenv("PWDEBUG"):
        sys.exit("Run with assertions enabled and debugging disabled")
    try:
        main()
    except Exception as error:  # noqa: BLE001 - redact every failure
        # The first line names the problem. The rest can quote a page or a request.
        say(f"{ENGINE}: {type(error).__name__}: {(str(error).splitlines() or [''])[0]}")
        for frame in traceback.extract_tb(error.__traceback__):
            if Path(frame.filename).parent == Path(__file__).parent:
                say(f"  {Path(frame.filename).name}:{frame.lineno} {frame.name}")
        sys.exit(1)

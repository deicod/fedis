import { expect, test } from "vitest";
import type { Post } from "../api/entities.ts";
import { status } from "../api/testing.ts";
import {
  arrived,
  changes,
  differ,
  losesVotes,
  type Version,
  versionOf,
} from "./version.ts";

const HOUR = 3600;
const EDITED = "2026-01-01T12:00:00.000Z";
const at = (seconds: number) =>
  new Date(Date.parse(EDITED) + seconds * 1000).toISOString();

const file = (id: string, description: string | null) => ({
  ...{ id, type: "image" as const, url: "", preview_url: null },
  ...{ description, meta: {} },
});
const poll = (titles: string[], expires_at: string, hidden = false) => ({
  ...{ id: "7", multiple: false, expires_at, expired: false },
  ...{ votes_count: 0, voters_count: 0 },
  options: titles.map((title) => ({ title, votes_count: hidden ? null : 0 })),
});
const made = (more: Partial<Post> = {}): Post => ({
  ...(status("42", { language: "en" }) as unknown as Post),
  ...{ edited_at: null, ...more },
});
const source = (text: string, spoiler_text = "") => ({ text, spoiler_text });

const first = versionOf(
  made({
    media_attachments: [file("5", null)],
    poll: poll(["Tea", "Coffee"], at(HOUR)),
  }),
  source("Rain"),
);
/** What Fedis was asked to change and the post that it shows now */
const found = (
  sent: Partial<Version>,
  post: Partial<Post>,
  ...text: Parameters<typeof source>
) =>
  !!arrived(
    { opened: first, sent: { ...first, ...sent } },
    made({
      edited_at: EDITED,
      media_attachments: [file("5", null)],
      poll: poll(["Tea", "Coffee"], at(HOUR)),
      ...post,
    }),
    source(...text),
  );

test("a lost edit has arrived if all that it changed is there", () => {
  const text = "Sun https://a.test/b?c=1&utm_source=x#d";
  expect(found({ text }, {}, text)).toBe(true);
  expect(found({ text }, {}, "Sun https://a.test/b?c=1#d")).toBe(true);
  expect(found({ text }, {}, "Sun https://a.test/c?c=1#d")).toBe(false);
  expect(found({ text }, {}, "Sun https://a.test/b#d")).toBe(true);
  // Fedis never changes the value of a parameter.
  expect(found({ text }, {}, "Sun https://a.test/b?c=2#d")).toBe(false);
  expect(found({ text }, {}, "Rain")).toBe(false);
  // Without a new version nothing has arrived.
  expect(found({ text }, { edited_at: null }, text)).toBe(false);

  expect(found({ warning: "Wet" }, {}, "Rain", "Wet")).toBe(true);
  expect(found({ warning: "Wet" }, {}, "Rain", "Dry")).toBe(false);
  expect(found({ sensitive: true }, { sensitive: true }, "Rain")).toBe(true);
  expect(found({ sensitive: true }, {}, "Rain")).toBe(false);
  expect(found({ language: "de" }, { language: "de" }, "Rain")).toBe(true);
  expect(found({ language: "de" }, {}, "Rain")).toBe(false);

  // Others can change whatever this edit has left alone.
  expect(
    found(
      { text },
      {
        ...{ sensitive: true, language: "de", poll: null },
        media_attachments: [file("5", "Clouds")],
      },
      text,
      "Wet",
    ),
  ).toBe(true);
  expect(found({ sensitive: true }, { sensitive: true }, "Sun", "Wet")).toBe(
    true,
  );
});

test("a lost edit has arrived only with its files and its poll", () => {
  const files = [{ id: "5", description: "Clouds" }];
  const has = (...media_attachments: Post["media_attachments"]) =>
    found({ files }, { media_attachments }, "Rain");
  expect(has(file("5", "Clouds"))).toBe(true);
  expect(has(file("5", null))).toBe(false);
  expect(has(file("6", "Clouds"))).toBe(false);
  expect(has()).toBe(false);

  const asked = { ...first.poll!, choices: ["Tea", "Milk"] };
  const milk = ["Tea", "Milk"];
  const asks = (question: Version["poll"], post: Post["poll"]) =>
    found({ poll: question }, { poll: post }, "Rain");
  // It kept its end or began anew with the edit.
  expect(asks(asked, poll(milk, at(HOUR)))).toBe(true);
  expect(asks(asked, poll(milk, at(3 * HOUR)))).toBe(false);
  const anew = { ...asked, duration: 3 * HOUR };
  expect(asks(anew, poll(milk, at(3 * HOUR)))).toBe(true);
  expect(asks(anew, poll(milk, at(HOUR)))).toBe(false);
  expect(asks(asked, poll(["Tea", "Coffee"], at(HOUR)))).toBe(false);
  expect(asks({ ...asked, hidden: true }, poll(milk, at(HOUR)))).toBe(false);
  expect(asks({ ...asked, hidden: true }, poll(milk, at(HOUR), true))).toBe(
    true,
  );
  expect(asks(asked, null)).toBe(false);
  expect(asks(undefined, null)).toBe(true);
  expect(asks(undefined, poll(milk, at(HOUR)))).toBe(false);
});

test("a version without a change sends nothing", () => {
  expect(changes(first, { ...first, edited_at: EDITED })).toEqual({});
  const { choices } = first.poll!;
  const same = { ...first.poll!, choices: [...choices, " "] };
  expect(differ(first, { ...first, poll: same })).toBe(false);
  expect(differ(first, { ...first, poll: { ...same, ends: at(1) } })).toBe(
    true,
  );
  expect(differ(first, { ...first, poll: undefined })).toBe(true);
  expect(differ({ ...first, poll: undefined }, first)).toBe(true);
  expect(differ(first, { ...first, files: [] })).toBe(true);
});

test("only votes that can be there get lost", () => {
  const asks = (...choices: string[]) => ({
    ...{ ...first, poll: { ...first.poll!, choices } },
  });
  expect(losesVotes(first, first)).toBe(false);
  expect(losesVotes(first, asks("Tea", "Coffee", "Milk"))).toBe(true);
  expect(losesVotes(asks("Tea", "Coffee", "Milk"), first)).toBe(true);
  expect(losesVotes(first, { ...first, poll: undefined })).toBe(true);
  expect(losesVotes({ ...first, poll: undefined }, first)).toBe(false);
});

test("whether a poll hides its votes follows from the votes", () => {
  const hidden = poll(["Tea", "Coffee"], at(HOUR), true);
  expect(versionOf(made({ poll: hidden }), source("")).poll!.hidden).toBe(true);
  expect(first.poll!.hidden).toBe(false);
});

test("a changed parameter is no trace of tracking", () => {
  const [before, after] = ["a.test/?id=1", "a.test/?id=2&utm_source=x"].map(
    (link) => `Rain https://${link}`,
  ) as [string, string];
  const opened = { ...first, text: before };
  const now = (text: string) =>
    arrived(
      { opened, sent: { ...opened, text: after } },
      made({ edited_at: EDITED }),
      source(text, "Wet"),
    );
  // Somebody else has changed the warning. The old text is still there.
  expect(now(before)).toBeUndefined();
  expect(now("Rain https://a.test/?id=3")).toBeUndefined();
  // What is there now differs from the draft, so it is sent again.
  const filtered = "Rain https://a.test/?id=2";
  expect(now(filtered)).toMatchObject({ text: filtered, edited_at: EDITED });
  // Without its new parameter the text says the same as before.
  const more = { ...opened, text: `${before}&page=2` };
  expect(
    arrived(
      { opened, sent: more },
      made({ edited_at: EDITED }),
      source(before),
    ),
  ).toBeUndefined();
});

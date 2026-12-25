import { expect, test } from "vitest";
import { blank, remaining, scalars } from "./length.ts";

const limits = {
  max_characters: 5000,
  characters_reserved_per_url: 23,
  max_spoiler_characters: 500,
  max_media_attachments: 4,
};
/** How much a text adds to one that is almost complete */
const used = (text: string) =>
  999 - remaining(`${"a".repeat(4000)} ${text}`, limits);

// The browser drill sends texts at the limit to Fedis and compares both.
test.for<[string, string, number]>([
  ["nothing", "", 0],
  ["white space of every kind", "a  b\n\n\tc\u00a0\u3000\u0085", 11],
  ["a zero width space, which is none", "a\u200bb\ufeffc", 5],
  ["an emoji outside the first plane", "🦊", 1],
  ["a family joined from seven", "👨‍👩‍👧‍👦", 7],
  ["a letter with a combining mark", "e\u0301", 2],
  ["a long link", `https://one.test/${"b".repeat(80)}`, 23],
  ["a short link", "http://a.b", 10],
  ["a link with all that follows it", `xmpp:${"b".repeat(80)}!)`, 23],
  ["two links", `https://${"a".repeat(40)}\nhttp://${"b".repeat(40)}`, 47],
  ["a link inside a word", `(https://${"a".repeat(40)}`, 49],
  ["a next line after a link", `https://${"a".repeat(40)}\u0085b`, 25],
  ["no white space in a link", `https://${"a".repeat(40)}\ufeffb`, 23],
  ["a scheme in capitals", `HTTPS://${"a".repeat(40)}`, 48],
])("Fedis counts %s", ([, text, count]) => {
  expect(used(text)).toBe(count);
});

test("links do not hide more bytes than the longest text has", () => {
  expect(remaining("🦊".repeat(5000), limits)).toBe(0);
  const link = (length: number) => `https://${"b".repeat(length - 8)}`;
  expect(remaining(link(20_000), limits)).toBe(0);
  expect(remaining(link(20_001), limits)).toBe(-1);
  expect(remaining(link(19_000), limits)).toBe(250);
});

test("a text needs more than white space, a warning is counted plainly", () => {
  expect(blank(" \n\u3000\u0085")).toBe(true);
  expect(blank("\u200b")).toBe(false);
  expect(scalars(`🦊 https://${"a".repeat(40)}`)).toBe(50);
});

import { expect, test } from "vitest";
import { disarm } from "./content.ts";

/** What a parser makes of a character reference in a text or a value */
const decode = (html: string) =>
  html.replace(/&#(\d+);/g, (_, code) => String.fromCharCode(Number(code)));

test("no style attribute reaches the parser", () => {
  for (const html of [
    `<p style="color: red">text</p>`,
    `<p STYLE\t=\n"color: red">text</p>`,
    `<p class="a"style=color:red>write style="…" here</p>`,
    `<a href="https://news.test/?Style=1&style=2">text</a>`,
  ]) {
    const disarmed = disarm(html);
    expect(disarmed).not.toMatch(/style\s*=/i);
    expect(decode(disarmed)).toBe(html);
  }
  expect(disarm("<p>In style</p>")).toBe("<p>In style</p>");
});

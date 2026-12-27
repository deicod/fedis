import { expect, test } from "vitest";
import { disarm, paragraphs } from "./content.ts";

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

test.for([
  ["", ""],
  [" \n \n", ""],
  ["One\r\nTwo\n \n\nThree", "<p>One<br>Two</p><p>Three</p>"],
  [
    `<b title="x">&amp;</b>`,
    "<p>&#60;b title=&#34;x&#34;&#62;&#38;amp;&#60;/b&#62;</p>",
  ],
  ["See https://a.test/b.", "<p>See [https://a.test/b].</p>"],
  [
    "(https://a.test/b_(c)) https://a.test)",
    "<p>([https://a.test/b_(c)]) [https://a.test])</p>",
  ],
  [
    "https://a.test/?a=1&b=2, http://b.test!",
    "<p>[https://a.test/?a=1&#38;b=2], [http://b.test]!</p>",
  ],
  // The same signs end an address as on the server.
  ["https://a.test/b。", "<p>[https://a.test/b]。</p>"],
  [
    "「https://a.test/b」、https://a.test/c！",
    "<p>「[https://a.test/b]」、[https://a.test/c]！</p>",
  ],
  [
    "https://a.test. https://a.test/x(",
    "<p>[https://a.test]. [https://a.test/x](</p>",
  ],
  [
    "https://a.test/x)y https://a.test/(a.)b",
    "<p>[https://a.test/x])y [https://a.test/(a.)b]</p>",
  ],
  [
    "https://127.0.0.1/ https://a@b.test/ https://a.test_b",
    "<p>https://127.0.0.1/ https://a@b.test/ https://a.test_b</p>",
  ],
  // Nothing else becomes a link.
  [
    "javascript:alert(1) a.test https://localhost/ https://",
    "<p>javascript:alert(1) a.test https://localhost/ https://</p>",
  ],
  [
    "xhttps://a.test me@https://a.test",
    "<p>xhttps://a.test me@https://a.test</p>",
  ],
  // A quotation mark ends the address, so it cannot leave its attribute.
  [`https://a.test/"onclick=x`, "<p>[https://a.test/]&#34;onclick=x</p>"],
] as const)("%j becomes safe HTML", ([text, html]) => {
  const linked = html.replace(/\[(.+?)\](?!\w)/g, `<a href="$1">$1</a>`);
  expect(paragraphs(text)).toBe(linked);
});

test("a long text of brackets takes no noticeable time", () => {
  const began = performance.now();
  paragraphs(`https://a.test/${")".repeat(20_000)}`);
  paragraphs("https://a.test/a ".repeat(1200));
  expect(performance.now() - began).toBeLessThan(200);
});

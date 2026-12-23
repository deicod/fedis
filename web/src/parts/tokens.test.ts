import { readFileSync } from "node:fs";
import { expect, test } from "vitest";

type Pair = [light: string, dark: string];

const read = (path: string) =>
  readFileSync(new URL(path, import.meta.url), "utf8");
const tokens = colors(
  read("./tokens.css"),
  /^ {2}--(\w+): light-dark\((#[0-9a-f]{6}), (#[0-9a-f]{6})\);$/gm,
);
const { page, sheet, edge } = tokens;
const text = ["ink", "quiet", "pine", "heather", "resin", "clay"].map(
  (name) => tokens[name]!,
);

test("colors match the design document", () => {
  const documented = colors(
    read("../../../docs/web-design.md"),
    /^\| (\w+) \| `(#[0-9a-f]{6})` \| `(#[0-9a-f]{6})` \|/gm,
  );
  expect(Object.keys(documented)).toHaveLength(10);
  expect(tokens).toEqual(documented);
});

test("text reaches 6.2:1 and outlines 3.6:1 on page and sheet", () => {
  expect(lowest(text)).toBeGreaterThanOrEqual(6.2);
  expect(lowest([edge!])).toBeGreaterThanOrEqual(3.6);
});

function colors(source: string, row: RegExp): Record<string, Pair> {
  return Object.fromEntries(
    [...source.matchAll(row)].map(([, name, light, dark]) => [
      name!.toLowerCase(),
      [light!, dark!],
    ]),
  );
}

function lowest(foregrounds: Pair[]): number {
  return Math.min(
    ...foregrounds.flatMap((pair) =>
      [page!, sheet!].flatMap((ground) =>
        ([0, 1] as const).map((scheme) =>
          contrast(pair[scheme], ground[scheme]),
        ),
      ),
    ),
  );
}

/** https://www.w3.org/TR/WCAG22/#dfn-contrast-ratio */
function contrast(a: string, b: string): number {
  const [dark, light] = [luminance(a), luminance(b)].sort((x, y) => x - y);
  return (light! + 0.05) / (dark! + 0.05);
}

function luminance(hex: string): number {
  const [r, g, b] = [1, 3, 5].map((start) => {
    const value = parseInt(hex.slice(start, start + 2), 16) / 255;
    return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r! + 0.7152 * g! + 0.0722 * b!;
}

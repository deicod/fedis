import { randomBytes } from "node:crypto";
import { mkdtemp, readdir, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { brotliCompressSync, brotliDecompressSync } from "node:zlib";
import { build, type Rolldown } from "vite";
import { beforeAll, expect, test, vi } from "vitest";
import { budget } from "./budget.ts";

beforeAll(() => {
  // Measure what is shipped. Vitest says "test", and Svelte then adds its own
  // code for development.
  vi.stubEnv("NODE_ENV", "production");
  return () => vi.unstubAllEnvs();
});

test("the page contains no inline script, style or data address", async () => {
  const { output } = (await build({
    logLevel: "silent",
    build: { write: false },
  })) as Rolldown.RolldownOutput;
  const text = (name: RegExp) =>
    output
      .filter((file) => name.test(file.fileName))
      .map((file) => (file.type === "chunk" ? file.code : String(file.source)));

  const [page] = text(/^index\.html$/);
  expect(page).toMatch(/<script type="module"[^>]* src="\/assets\/[^"]+">/);
  expect(page).not.toMatch(/<style|\s(style|on\w+)=|<script(?![^>]*\ssrc=)/i);
  expect(page).not.toMatch(/<script[^>]*>[^<]/i);

  const styles = text(/\.css$/);
  expect(styles).not.toHaveLength(0);
  expect(styles.join()).not.toMatch(/url\(["']?data:/i);
  expect(text(/OFL.*\.txt$/)).toHaveLength(1);
});

test("the worker is one file that keeps nothing", async () => {
  const dir = await mkdtemp(join(tmpdir(), "fedis-web-"));
  try {
    await build({ logLevel: "silent", build: { outDir: dir } });
    const worker = await readFile(join(dir, "worker.js"), "utf8");
    // An old page or somebody else's data can only come out of such a store.
    expect(worker).not.toMatch(/\bcaches\b|indexedDB|cookieStore/);
    expect(worker).not.toMatch(/\bimport\b|importScripts|\/assets\//);

    const read = (name: string) => readFile(join(dir, name));
    const manifest = JSON.parse(String(await read("manifest.webmanifest")));
    const page = String(await read("index.html"));
    const icons = manifest.icons.map(({ src }: { src: string }) => src);
    const named = [
      ...icons,
      ...[...page.matchAll(/href="(\/[^/"]+)"/g)].map(([, path]) => path),
      ...[...worker.matchAll(/`(\/[\w-]+\.png)`/g)].map(([, path]) => path),
    ];
    expect(named.length).toBeGreaterThan(8);
    for (const path of named) expect((await read(path)).length).toBeTruthy();
  } finally {
    await rm(dir, { recursive: true });
  }
});

test("every text file that shrinks has a Brotli copy with the same content", async () => {
  const dir = await mkdtemp(join(tmpdir(), "fedis-web-"));
  try {
    await build({ logLevel: "silent", build: { outDir: dir } });
    const files = (await readdir(dir, { recursive: true })).sort();
    const copies = files.filter((name) => name.endsWith(".br"));
    // A copy that saves next to nothing is not worth its place.
    const shrinks = await Promise.all(
      files.map(async (name) => {
        const source = await readFile(join(dir, name)).catch(() => undefined);
        if (!source || !/\.(html|css|js|txt)$/.test(name)) return false;
        return brotliCompressSync(source).length < source.length * 0.9;
      }),
    );
    expect(copies.map((name) => name.slice(0, -3))).toEqual(
      files.filter((_, index) => shrinks[index]),
    );
    expect(copies.length).toBeGreaterThan(5);
    for (const name of copies) {
      expect(
        brotliDecompressSync(await readFile(join(dir, name))).equals(
          await readFile(join(dir, name.slice(0, -3))),
        ),
      ).toBe(true);
    }
  } finally {
    await rm(dir, { recursive: true });
  }
});

test("the budget limits the start and each area with its imports", async () => {
  // Hexadecimal digits compress to about half their length.
  await expect(bundle({ start: 100, area: 80 })).resolves.toBeDefined();
  await expect(bundle({ start: 180 })).rejects.toThrow(/Start: .* of 80 KiB/);
  await expect(bundle({ area: 140 })).rejects.toThrow(/_area: .* of 60 KiB/);
  await expect(bundle({ shared: 140 })).rejects.toThrow(/_area: .* of 60 KiB/);
  await expect(bundle({ styles: 180 })).rejects.toThrow(/Start: .* of 80 KiB/);
});

type Sizes = Partial<Record<"start" | "styles" | "area" | "shared", number>>;

/** Bundle one lazy area with modules of the given sizes in KiB. */
function bundle({ start = 1, styles = 1, area = 1, shared = 1 }: Sizes) {
  const noise = (kib: number) => randomBytes(kib * 512).toString("hex");
  const log = (kib: number) => `console.log("${noise(kib)}");`;
  const modules: Record<string, string> = {
    "virtual:start": `import "virtual:styles.css"; ${log(start)}
      import("virtual:area"); import("virtual:other");`,
    "virtual:styles.css": `body { --noise: "${noise(styles)}"; }`,
    "virtual:area": `import "virtual:shared"; ${log(area)}`,
    "virtual:other": `import "virtual:shared"; ${log(1)}`,
    "virtual:shared": log(shared),
  };
  return build({
    configFile: false,
    logLevel: "silent",
    plugins: [
      {
        name: "modules",
        resolveId: (id) => (id in modules ? id : undefined),
        load: (id) => modules[id],
      },
      budget(),
    ],
    build: { write: false, rolldownOptions: { input: "virtual:start" } },
  });
}

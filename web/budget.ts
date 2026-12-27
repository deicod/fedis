import { brotliCompressSync } from "node:zlib";
import type { Plugin, Rolldown } from "vite";

const KIB = 1024;
/** Brotli limits from docs/web-client.md#budgets. */
const START = 80 * KIB;
/** The area that members see first */
const FIRST = "Home";
const AREA = 60 * KIB;

/**
 * Fail the build before it writes any file if scripts and styles outgrow
 * their budget. The start covers index.html and home with everything they
 * import statically. Any other area is a dynamic import with whatever it adds.
 */
export function budget(): Plugin {
  return {
    name: "fedis-budget",
    apply: "build",
    generateBundle: {
      order: "post",
      handler(_options, bundle) {
        const chunks = Object.values(bundle).filter(
          (file) => file.type === "chunk",
        );
        const start = new Set(
          chunks
            .filter((chunk) => chunk.isEntry || chunk.name === FIRST)
            .flatMap((chunk) => [...load(bundle, chunk.fileName)]),
        );
        // A shared chunk or stylesheet has the same size in every area.
        const sizesByFile = new Map<string, number>();
        const sizes = [
          {
            name: "Start",
            size: weigh(bundle, start, sizesByFile),
            max: START,
          },
        ];
        for (const chunk of chunks) {
          if (!chunk.isDynamicEntry || chunk.name === FIRST) continue;
          const added = new Set(
            [...load(bundle, chunk.fileName)].filter(
              (name) => !start.has(name),
            ),
          );
          sizes.push({
            name: `Area ${chunk.name}`,
            size: weigh(bundle, added, sizesByFile),
            max: AREA,
          });
        }
        const report = sizes.map(
          ({ name, size, max }) =>
            `${name}: ${(size / KIB).toFixed(1)} of ${max / KIB} KiB with Brotli`,
        );
        if (sizes.some(({ size, max }) => size > max)) {
          this.error(`Size budget exceeded\n${report.join("\n")}`);
        }
        this.info(report.join("\n"));
      },
    },
  };
}

/** A chunk with its static imports and all of their styles. */
function load(
  bundle: Rolldown.OutputBundle,
  name: string,
  files = new Set<string>(),
): Set<string> {
  const chunk = bundle[name];
  if (chunk?.type !== "chunk" || files.has(name)) return files;
  files.add(name);
  chunk.viteMetadata?.importedCss.forEach((css) => files.add(css));
  chunk.imports.forEach((next) => load(bundle, next, files));
  return files;
}

function weigh(
  bundle: Rolldown.OutputBundle,
  files: Set<string>,
  sizesByFile: Map<string, number>,
): number {
  return [...files].reduce((sum, name) => {
    const known = sizesByFile.get(name);
    if (known !== undefined) return sum + known;
    const file = bundle[name];
    if (!file) throw new Error(`Missing ${name} in the bundle`);
    const source = file.type === "chunk" ? file.code : file.source;
    const size = brotliCompressSync(source).length;
    sizesByFile.set(name, size);
    return sum + size;
  }, 0);
}

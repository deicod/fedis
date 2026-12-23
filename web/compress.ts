import { readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { brotliCompressSync } from "node:zlib";
import type { Plugin } from "vite";

/**
 * Put a Brotli copy next to every written file that shrinks noticeably.
 * Fedis embeds both and sends the copy to browsers that accept it.
 */
export function compress(): Plugin {
  return {
    name: "fedis-compress",
    apply: "build",
    async writeBundle({ dir }, bundle) {
      if (!dir) throw new Error("The build needs an output directory");
      for (const name of Object.keys(bundle)) {
        const source = await readFile(join(dir, name));
        const copy = brotliCompressSync(source);
        // Typefaces and images are compressed already.
        if (copy.length < source.length * 0.9) {
          await writeFile(join(dir, `${name}.br`), copy);
        }
      }
    },
  };
}

import { join } from "node:path";
import { build, type Plugin, type Rolldown } from "vite";

/**
 * Add the service worker as one file without imports. It keeps its address,
 * because browsers look there for a newer version.
 */
export function worker(): Plugin {
  let root: string;
  return {
    name: "fedis-worker",
    apply: "build",
    configResolved(config) {
      root = config.root;
    },
    async generateBundle() {
      const { output } = (await build({
        root,
        configFile: false,
        publicDir: false,
        logLevel: "silent",
        build: {
          write: false,
          rolldownOptions: {
            input: join(root, "src/worker/worker.ts"),
            output: { format: "iife" },
          },
        },
      })) as Rolldown.RolldownOutput;
      const [script, ...rest] = output;
      if (rest.length) this.error("The worker needs more than one file");
      this.emitFile({
        type: "asset",
        fileName: "worker.js",
        source: script.code,
      });
    },
  };
}

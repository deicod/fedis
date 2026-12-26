import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defaultClientConditions } from "vite";
import { defineConfig } from "vitest/config";
import { budget } from "./budget.ts";
import { compress } from "./compress.ts";
import { worker } from "./worker.ts";

export default defineConfig({
  plugins: [svelte(), budget(), worker(), compress()],
  // Vite's own default for browsers. Vitest replaces it unless it is named.
  resolve: { conditions: [...defaultClientConditions] },
  // The content security policy refuses data: addresses.
  build: { assetsInlineLimit: 0 },
  test: { environment: "./client-environment.ts" },
});

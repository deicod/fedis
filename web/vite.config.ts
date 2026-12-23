import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";
import { budget } from "./budget.ts";
import { compress } from "./compress.ts";

export default defineConfig({
  plugins: [svelte(), budget(), compress()],
  // The content security policy refuses data: addresses.
  build: { assetsInlineLimit: 0 },
});

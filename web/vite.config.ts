import { svelte } from "@sveltejs/vite-plugin-svelte";
import { defineConfig } from "vite";
import { budget } from "./budget.ts";

export default defineConfig({
  plugins: [svelte(), budget()],
  // The content security policy refuses data: addresses.
  build: { assetsInlineLimit: 0 },
});

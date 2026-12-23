import type { Environment } from "vitest/runtime";

/** Test Svelte's browser build. The default environment gets the server's. */
export default {
  name: "client",
  viteEnvironment: "client",
  setup: () => ({ teardown() {} }),
} satisfies Environment;

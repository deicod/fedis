<script lang="ts">
  import { Failure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { preferences } from "./preferences.svelte.ts";

  /** Without an error the code of the page is missing. */
  let { error }: { error?: unknown } = $props();
  const failure = $derived(
    error instanceof Failure ? error : new Failure("unreachable"),
  );
</script>

<h1 tabindex="-1">{shell().failed}</h1>
<Empty text={explain(failure, preferences.language)}>
  <!-- A new release may have replaced the missing file. -->
  <Button main onclick={() => location.reload()}>{shell().retry}</Button>
</Empty>

<style>
  h1 {
    font-size: var(--text-title);
    line-height: 1.3;
  }
</style>

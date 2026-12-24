<script lang="ts">
  import type { Snippet } from "svelte";
  import { getPlace } from "./places.svelte.ts";

  /** The heading of a page. Show it at once, because it takes the focus. */
  interface Props {
    text: string;
    /** What to show instead of the text */
    children?: Snippet;
  }
  let { text, children }: Props = $props();
  const place = getPlace();
  $effect(() => {
    place.title = text;
  });
</script>

<h1 tabindex="-1">
  {#if children}{@render children()}{:else}{text}{/if}
</h1>

<style>
  h1 {
    font-size: var(--title, var(--text-title));
    line-height: 1.3;
  }
</style>

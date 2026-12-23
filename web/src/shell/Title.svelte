<script lang="ts">
  import { getPlace } from "./places.svelte.ts";

  /** The heading of a page. Show it at once, because it takes the focus. */
  let { text }: { text: string } = $props();
  const place = getPlace();
  $effect(() => {
    place.title = text;
  });
</script>

<h1 tabindex="-1">{text}</h1>

<style>
  h1 {
    font-size: var(--title, var(--text-title));
    line-height: 1.3;
  }
</style>

<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    /** What is missing and how that changes */
    text: string;
    /** A link or button that helps */
    children?: Snippet;
  }
  let { text, children }: Props = $props();
</script>

<div>
  <p>{text}</p>
  {@render children?.()}
</div>

<style>
  div {
    display: grid;
    gap: var(--space-4);
    justify-items: start;
    padding-block: var(--space-4);
  }

  p {
    max-width: var(--measure);
    color: var(--quiet);
  }
</style>

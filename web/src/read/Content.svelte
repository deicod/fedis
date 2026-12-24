<script lang="ts">
  import { untrack } from "svelte";
  import type { Post } from "../api/entities.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { rebuild } from "./content.ts";
  import { lead } from "./links.ts";

  let { post }: { post: Post } = $props();
  const { store } = getApi();
  // A like or a boost must not replace what somebody reads or selects.
  const html = $derived(post.content);

  const show = (html: string) => (node: HTMLElement) => {
    node.replaceChildren(
      untrack(() =>
        rebuild(html, (address, text) => lead(address, text, post, store)),
      ),
    );
  };
</script>

<div lang={post.language || undefined} {@attach show(html)}></div>

<style>
  div {
    /* Stacked marks must not reach the lines around the text. */
    overflow: clip;
    margin: calc(-1 * var(--space-2));
    padding: var(--space-2);
    max-inline-size: calc(var(--measure) + 2 * var(--space-2));
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }

  /* Each line finds its own direction and cannot turn its surroundings. */
  div,
  div :global(:is(p, div, li, pre)) {
    unicode-bidi: plaintext;
  }

  div :global(a) {
    unicode-bidi: isolate;
  }

  div :global(small) {
    unicode-bidi: isolate;
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  div :global(:is(p, ul, ol, blockquote, pre)) {
    margin: 0;
  }

  div :global(* + :is(p, ul, ol, blockquote, pre)) {
    margin-block-start: var(--space-3);
  }

  div :global(:is(ul, ol)) {
    padding-inline-start: var(--space-6);
  }

  div :global(blockquote) {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--rule);
  }

  div :global(:is(pre, code)) {
    font-family: ui-monospace, monospace;
    font-size: 0.9375rem;
    white-space: pre-wrap;
  }
</style>

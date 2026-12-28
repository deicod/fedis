<script lang="ts">
  import { untrack } from "svelte";
  import type { Post } from "../api/entities.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { anchor, rebuild } from "./content.ts";
  import { lead, web } from "./links.ts";

  interface Props {
    post: Pick<Post, "content" | "language" | "mentions" | "tags">;
    /** Link addresses left in the text of a post. */
    linkText?: boolean;
    /** Make a link of a text that is nothing but an address. */
    bare?: boolean;
  }
  let { post, linkText = false, bare = false }: Props = $props();
  const { store } = getApi();
  // A like or a boost must not replace what somebody reads or selects.
  const html = $derived(post.content);

  const show = (html: string) => (node: HTMLElement) => {
    untrack(() => {
      const follow = (address: string | null, text: string) =>
        lead(address, text, post, store);
      node.replaceChildren(rebuild(html, follow, linkText));
      const text = node.textContent.trim();
      if (!bare || /\s/.test(text) || !web(text)) return;
      node.replaceChildren(anchor(follow(text, text)!));
    });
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

<script lang="ts">
  import type { HTMLTextareaAttributes } from "svelte/elements";
  import { hashtags, people } from "../api/reading.ts";
  import { nameOf } from "../read/links.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { writing } from "../words/writing.ts";
  import { type Begun, begunAt } from "./names.ts";

  interface Props extends HTMLTextareaAttributes {
    value: string;
    /** Ctrl+Enter */
    onsend: () => void;
  }
  let { value = $bindable(), onsend, ...rest }: Props = $props();

  interface Suggestion {
    /** What stands in the text afterwards */
    text: string;
    name?: string;
  }

  /** How long the keys have to rest before a search, in milliseconds */
  const REST = 200;
  const id = $props.id();
  const api = getApi();
  const place = getPlace();
  const words = $derived(writing());
  let node: HTMLTextAreaElement;
  let found = $state.raw<Suggestion[]>([]);
  let chosen = $state(-1);
  let begun: Begun | undefined;
  /** Where somebody has closed the list */
  let closed: number | undefined;
  let search = new AbortController();

  /** Suggest something for the word at the caret. Typing never waits for it. */
  function look() {
    const { selectionStart: caret, selectionEnd: end } = node;
    const next = caret === end ? begunAt(node.value, caret) : undefined;
    if (next?.start === begun?.start && next?.query === begun?.query) return;
    search.abort();
    chosen = -1;
    if (next?.start !== begun?.start) found = [];
    if (next?.start !== closed) closed = undefined;
    begun = next;
    if (!next || closed !== undefined) return;
    search = new AbortController();
    const signal = AbortSignal.any([place.signal, search.signal]);
    setTimeout(() => signal.aborted || void suggest(next, signal), REST);
  }

  async function suggest({ kind, query }: Begun, signal: AbortSignal) {
    let next: Suggestion[] = [];
    try {
      next =
        kind === "person"
          ? (await people(api, query, { signal })).map((one) => ({
              text: `@${one.acct}`,
              name: nameOf(one),
            }))
          : (await hashtags(api, query, { signal })).map((name) => ({
              text: `#${name}`,
            }));
    } catch {
      // Whoever writes can go on without suggestions.
    }
    if (signal.aborted) return;
    // Older suggestions were still there. Nobody chooses another one unseen.
    const text = found[chosen]?.text;
    found = next;
    chosen = next.findIndex((one) => one.text === text);
  }

  /** The same word opens it again only after a change. */
  function hide() {
    search.abort();
    found = [];
    chosen = -1;
  }

  function close() {
    hide();
    closed = begun?.start;
  }

  function take({ text }: Suggestion) {
    const caret = node.selectionStart;
    const start = begun?.start ?? caret;
    const space = /^\s/.test(node.value.slice(caret)) ? "" : " ";
    node.setRangeText(text + space, start, caret, "end");
    close();
    node.dispatchEvent(new InputEvent("input", { bubbles: true }));
  }

  function onkeydown(event: KeyboardEvent) {
    const { key } = event;
    if (event.isComposing) return;
    if (key === "Enter" && (event.ctrlKey || event.metaKey)) {
      if (!event.repeat) onsend();
      return;
    }
    if (!found.length || event.ctrlKey || event.metaKey || event.altKey) return;
    if (key === "ArrowDown") chosen = (chosen + 1) % found.length;
    else if (key === "ArrowUp") {
      chosen = (chosen < 1 ? found.length : chosen) - 1;
    } else if (key === "Escape") close();
    else if ((key === "Enter" || key === "Tab") && found[chosen]) {
      take(found[chosen]!);
    } else return;
    event.preventDefault();
  }

  $effect(() => () => search.abort());
</script>

<div>
  <textarea
    {...rest}
    aria-autocomplete="list"
    aria-controls={found.length ? `${id}-list` : undefined}
    aria-activedescendant={chosen < 0 ? undefined : `${id}-${chosen}`}
    aria-keyshortcuts="Control+Enter Meta+Enter"
    dir="auto"
    rows="5"
    bind:value
    bind:this={node}
    {onkeydown}
    oninput={look}
    onkeyup={look}
    onclick={look}
    onblur={hide}></textarea>
  {#if found.length}
    <div
      id="{id}-list"
      role="listbox"
      aria-label={words.suggestions}
      {@attach (list) => list.scrollIntoView({ block: "nearest" })}
    >
      {#each found as one, index (one.text)}
        <!-- The focus stays in the text. -->
        <button
          type="button"
          id="{id}-{index}"
          role="option"
          tabindex="-1"
          aria-selected={index === chosen}
          onmousedown={(event) => event.preventDefault()}
          onclick={() => take(one)}
        >
          {#if one.name}<bdi>{one.name}</bdi>{/if}
          <span class={{ handle: one.name }}>{one.text}</span>
        </button>
      {/each}
    </div>
  {/if}
  <p role="status">{found.length ? words.suggested(found.length) : ""}</p>
</div>

<style>
  div {
    position: relative;
  }

  textarea {
    display: block;
    inline-size: 100%;
    max-block-size: 60dvh;
    padding: var(--space-2) 0;
    background: none;
    border: 0;
    border-radius: var(--space-1);
    resize: vertical;
    /* Grows with the text. Other browsers offer the corner. */
    field-sizing: content;
    min-block-size: 9rem;

    &::placeholder {
      color: var(--quiet);
      opacity: 1;
    }
  }

  /* It covers what follows, so that nothing moves while somebody types. */
  [role="listbox"] {
    position: absolute;
    inset: 100% 0 auto;
    z-index: 1;
    padding: var(--space-2);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
    box-shadow: 0 0.5rem 1.5rem rgb(0 0 0 / 20%);
  }

  button {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0 var(--space-3);
    inline-size: 100%;
    min-block-size: 2.75rem;
    padding: var(--space-1) var(--space-3);
    background: none;
    border: 0;
    border-radius: var(--round-control);
    color: inherit;
    text-align: start;
    overflow-wrap: anywhere;
  }

  button:is(:hover, [aria-selected="true"]) {
    background: var(--page);
  }

  [aria-selected="true"] {
    outline: 3px solid var(--pine);
    outline-offset: -3px;
  }

  bdi {
    font-weight: 600;
  }

  .handle {
    color: var(--quiet);
  }

  p {
    position: absolute;
    clip-path: inset(50%);
  }
</style>

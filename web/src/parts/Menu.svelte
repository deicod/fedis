<script lang="ts">
  import type { Snippet } from "svelte";
  import { on } from "svelte/events";

  interface Props {
    label: string;
    trigger: Snippet;
    /** Links and buttons, alone or in groups. Each choice closes the menu. */
    children: Snippet;
    /** It is on screen. */
    open?: boolean;
  }
  let { label, trigger, children, open = $bindable(false) }: Props = $props();
  const id = $props.id();
</script>

<!-- The browser opens it, closes it with Escape and returns the focus. -->
<button type="button" popovertarget={id}>{@render trigger()}</button>
<div
  {id}
  popover
  role="group"
  aria-label={label}
  onbeforetoggle={({ newState }) => (open = newState === "open")}
  {@attach (menu) => on(menu, "click", () => menu.hidePopover())}
>
  {@render children()}
</div>

<style>
  button {
    background: none;
    border: 0;
    padding: 0;
    text-align: start;
  }

  div {
    min-inline-size: 12rem;
    max-inline-size: calc(100vw - 2 * var(--space-4));
    max-block-size: calc(100dvh - var(--bar) - 2 * var(--space-4));
    overflow-y: auto;
    padding: var(--space-2);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
    box-shadow: 0 0.5rem 1.5rem rgb(0 0 0 / 20%);
    color: var(--ink);
    font: var(--text-body) / var(--line) var(--typeface);

    :global(:is(a, button)) {
      display: flex;
      align-items: center;
      inline-size: 100%;
      min-block-size: 2.75rem;
      padding: var(--space-2) var(--space-3);
      background: none;
      border: 0;
      border-radius: var(--round-control);
      color: inherit;
      text-align: start;
      text-decoration: none;
    }

    :global(:is(a, button):hover) {
      background: var(--page);
    }
  }

  /* Without anchors the menu opens in the middle of the window. */
  @supports (position-area: block-end) {
    div {
      inset: auto;
      margin: var(--space-1);
      position-area: block-end span-inline-end;
      position-try-fallbacks:
        flip-block,
        flip-inline,
        flip-block flip-inline;
      /* It takes the side with more room and scrolls if that is too little, for
         example on a phone on its side. The percentage is the room there. */
      position-try-order: most-block-size;
      max-block-size: calc(100% - 2 * var(--space-1));
    }
  }

  @media (prefers-reduced-motion: no-preference) {
    div {
      transition: opacity 120ms;
    }

    @starting-style {
      div:popover-open {
        opacity: 0;
      }
    }
  }
</style>

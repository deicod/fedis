<script lang="ts">
  import type { Snippet } from "svelte";
  import Close from "./Close.svelte";

  interface Props {
    title: string;
    /** Remove the dialog now. Whatever had the focus has it again. */
    onclose: () => void;
    /** Fill the window. The first child takes the space that is left. */
    large?: boolean;
    children: Snippet;
  }
  let { title, onclose, large = false, children }: Props = $props();
  const id = $props.id();
  let dialog: HTMLDialogElement;
</script>

<!-- The browser keeps the focus inside and closes it with Escape. -->
<dialog
  class={{ large }}
  bind:this={dialog}
  aria-labelledby={id}
  {onclose}
  {@attach (node) => node.showModal()}
>
  <header>
    <h2 {id}>{title}</h2>
    <Close onclick={() => dialog.close()} />
  </header>
  {@render children()}
</dialog>

<style>
  dialog {
    inline-size: min(30rem, 100vw - 2 * var(--space-4));
    max-block-size: calc(100dvh - 2 * var(--space-4));
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
    box-shadow: 0 0.5rem 1.5rem rgb(0 0 0 / 20%);
    color: var(--ink);
  }

  .large[open] {
    display: grid;
    grid-template-rows: auto minmax(0, 1fr);
    inline-size: calc(100vw - 2 * var(--space-4));
    max-inline-size: none;
    block-size: 100dvh;
  }

  dialog::backdrop {
    background: rgb(0 0 0 / 50%);
  }

  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-4);
    margin-block-end: var(--space-4);
  }

  h2 {
    font-size: var(--text-title);
    line-height: 1.3;
  }

  @media (prefers-reduced-motion: no-preference) {
    dialog {
      transition: opacity 120ms;
    }

    @starting-style {
      dialog[open] {
        opacity: 0;
      }
    }
  }
</style>

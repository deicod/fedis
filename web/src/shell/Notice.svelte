<script lang="ts">
  import Button from "../parts/Button.svelte";
  import Close from "../parts/Close.svelte";
  import { shell } from "../words/shell.ts";
  import { notices } from "./notices.svelte.ts";

  const notice = $derived(notices.current);
</script>

<!-- The empty region is already there when a text arrives to be announced. -->
<div class={{ shown: notice }}>
  <p role="status">{notice?.text}</p>
  {#if notice?.undo}
    <Button onclick={notices.undo}>{shell().undo}</Button>
  {/if}
  {#if notice}<Close onclick={notices.close} />{/if}
</div>

<style>
  div {
    position: fixed;
    inset-block-end: calc(var(--bar) + var(--space-2));
    inset-inline: var(--space-2);
    z-index: 1;
  }

  .shown {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2);
    max-inline-size: 36rem;
    padding: var(--space-2);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
    box-shadow: 0 0.5rem 1.5rem rgb(0 0 0 / 20%);
  }

  p {
    flex: 1 1 12rem;
    padding-inline: var(--space-2);
  }

  @media (width >= 48rem) {
    div {
      inset-block-end: var(--space-4);
      inset-inline-start: calc(var(--rail) + var(--space-4));
    }
  }
</style>

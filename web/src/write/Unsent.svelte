<script lang="ts">
  import Copy from "../account/Copy.svelte";
  import Button from "../parts/Button.svelte";
  import { writing as words } from "../words/writing.ts";

  /** A text that nobody can publish from here any more. It can still be copied. */
  interface Props {
    /** Why it is here */
    reason: string;
    text: string;
    ondiscard: () => void;
  }
  let { reason, text, ondiscard }: Props = $props();
</script>

<div class="unsent" role="group" aria-label={words().unsent}>
  <p>{reason}</p>
  {#if text}<blockquote dir="auto">{text}</blockquote>{/if}
  <div class="buttons">
    {#if text}<Copy {text} done={words().copied} />{/if}
    <Button onclick={ondiscard}>{words().discard}</Button>
  </div>
</div>

<style>
  .unsent {
    display: grid;
    gap: var(--space-3);
    margin-block: var(--space-4);
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
  }

  blockquote {
    max-block-size: 20rem;
    margin: 0;
    overflow-y: auto;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-3);
  }
</style>

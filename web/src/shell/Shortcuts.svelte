<script lang="ts">
  import Dialog from "../parts/Dialog.svelte";
  import { shell } from "../words/shell.ts";
  import { preferences } from "./preferences.svelte.ts";
  import type { Shortcut } from "./shortcuts.ts";

  interface Props {
    shortcuts: Shortcut[];
    onclose: () => void;
  }
  let { shortcuts, onclose }: Props = $props();
  const words = $derived(shell());
</script>

<Dialog title={words.shortcuts} {onclose}>
  {#if !preferences.keys}<p>{words.keysOff}</p>{/if}
  <dl>
    {#each shortcuts as { name, keys } (name)}
      <div>
        <dt>
          {#each keys as sequence, index (sequence)}
            {#if index > 0}{` ${words.either} `}{/if}
            {#each sequence.split(" ") as key, index (index)}
              {#if index > 0}{` ${words.then} `}{/if}<kbd>{key}</kbd>
            {/each}
          {/each}
        </dt>
        <dd>{words.keys[name]}</dd>
      </div>
    {/each}
  </dl>
</Dialog>

<style>
  p {
    margin-block-end: var(--space-4);
    color: var(--quiet);
  }

  dl {
    display: grid;
    gap: var(--space-3);
    margin: 0;
  }

  div {
    display: grid;
    grid-template-columns: 8rem 1fr;
    gap: var(--space-3);
  }

  dt {
    color: var(--quiet);
  }

  dd {
    margin: 0;
  }

  kbd {
    display: inline-block;
    min-inline-size: 1.75rem;
    padding-inline: var(--space-1);
    border: 1px solid var(--edge);
    border-radius: var(--space-1);
    color: var(--ink);
    font: inherit;
    text-align: center;
  }
</style>

<script lang="ts">
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import { access as words } from "../words/access.ts";
  import Copy from "./Copy.svelte";

  /** The only time that anybody sees these codes */
  interface Props {
    codes: string[];
    email: string;
    onclose: () => void;
  }
  let { codes, email, onclose }: Props = $props();
  let list: HTMLElement;
</script>

<Dialog title={words().codesTitle} {onclose}>
  <p>{words().codesText}</p>
  <div class="codes" bind:this={list}>
    <p>{words().codesFor(email, location.host)}</p>
    <ol>
      {#each codes as code (code)}<li><code>{code}</code></li>{/each}
    </ol>
  </div>
  <div class="buttons">
    <Copy text={codes.join("\n")} />
    <Button onclick={() => print()}>{words().print}</Button>
    <Button main onclick={() => list.closest("dialog")!.close()}>
      {words().saved}
    </Button>
  </div>
</Dialog>

<style>
  ol {
    padding-inline-start: 2rem;
    overflow-wrap: anywhere;
  }

  li {
    padding-block: var(--space-1);
  }

  .codes {
    margin-block: var(--space-4);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-3);
  }

  /* Paper shows the codes and nothing else of the page. */
  @media print {
    :global(body:has(.codes) :not(:has(.codes), .codes, .codes *)) {
      display: none !important;
    }

    :global(dialog:has(.codes)) {
      position: static;
      max-block-size: none;
      border: 0;
      box-shadow: none;
      color: #000000;
    }
  }
</style>

<script lang="ts">
  import type { Attachment as File } from "../api/entities.ts";
  import Button from "../parts/Button.svelte";
  import { words } from "../words/post.ts";
  import Attachment from "./Attachment.svelte";

  interface Props {
    files: File[];
    restricted: boolean;
    /** Covered until the reader asks for them */
    sensitive: boolean;
    own: boolean;
  }
  let { files, restricted, sensitive, own }: Props = $props();
  let open = $state(false);
</script>

{#if sensitive}
  <div class="cover">
    <p><strong>{words().sensitive}</strong></p>
    {#if !open}
      {#each files as { id, description } (id)}
        {#if description}<p>{description}</p>{/if}
      {/each}
    {/if}
    <Button aria-expanded={open} onclick={() => (open = !open)}>
      {open ? words().hideMedia : words().showMedia}
    </Button>
  </div>
{/if}
{#if open || !sensitive}
  <div class={{ files: true, several: files.length > 1 }}>
    <!-- An edit changes the address of a file, but not always its ID. -->
    {#each files as attachment (attachment.url)}
      <Attachment {attachment} {restricted} {own} alone={files.length === 1} />
    {/each}
  </div>
{/if}

<style>
  .cover {
    display: grid;
    gap: var(--space-2);
    justify-items: start;
  }

  p {
    max-inline-size: var(--measure);
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }

  strong {
    color: var(--resin);
  }

  .files {
    display: grid;
    gap: var(--space-2);
  }

  .several {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }

  .several > :global(:last-child:nth-child(odd)) {
    grid-column: 1 / -1;
  }
</style>

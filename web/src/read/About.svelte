<script lang="ts">
  import type { Account } from "../api/entities.ts";
  import Content from "./Content.svelte";

  /** What a profile says about itself. Both come as HTML, but without links. */
  interface Props {
    note: string;
    fields: Pick<Account["fields"][number], "name" | "value">[];
  }
  let { note, fields }: Props = $props();

  const text = (content: string) => ({
    content,
    language: null,
    mentions: [],
    tags: [],
  });
</script>

{#if note}<Content post={text(note)} />{/if}
{#if fields.length}
  <dl class="fields">
    {#each fields as { name, value }, n (n)}
      <div>
        <dt><Content post={text(name)} /></dt>
        <dd><Content post={text(value)} bare /></dd>
      </div>
    {/each}
  </dl>
{/if}

<style>
  .fields {
    inline-size: 100%;
    max-inline-size: none;
    margin: 0;
  }

  dd {
    margin: 0;
  }

  div {
    padding-block: var(--space-2);
    border-block-start: 1px solid var(--rule);
  }

  div:last-child {
    border-block-end: 1px solid var(--rule);
  }

  dt {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    label: string;
    hint?: string;
    /** An input, select or textarea that takes these attributes */
    control: Snippet<[{ id: string; "aria-describedby": string | undefined }]>;
  }
  let { label, hint, control }: Props = $props();
  const id = $props.id();
</script>

<div>
  <label for={id}>{label}</label>
  {@render control({ id, "aria-describedby": hint && `${id}-hint` })}
  {#if hint}<p id="{id}-hint">{hint}</p>{/if}
</div>

<style>
  div {
    display: grid;
    gap: var(--space-1) var(--space-3);
  }

  label {
    font-weight: 600;
  }

  p {
    max-width: var(--measure);
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  div > :global(:is(input, select, textarea)) {
    min-block-size: 2.75rem;
    min-inline-size: 0;
    padding: var(--space-2) var(--space-3);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-control);
    color: var(--ink);
  }

  /* A box stands before its label. */
  div:has(> :global([type="checkbox"])) {
    grid-template-columns: auto 1fr;
    align-items: center;

    label {
      grid-area: 1 / 2;
      padding-block: var(--space-2);
    }

    p {
      grid-column: 2;
    }

    > :global([type="checkbox"]) {
      grid-area: 1 / 1;
      inline-size: 1.5rem;
      margin: 0;
      accent-color: var(--pine);
    }
  }
</style>

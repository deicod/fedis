<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    label: string;
    hint?: string;
    /** What is wrong with the value and how to correct it */
    error?: string | undefined;
    /** An input, select or textarea that takes these attributes */
    control: Snippet<[Attributes]>;
  }
  interface Attributes {
    id: string;
    "aria-describedby": string | undefined;
    "aria-invalid": true | undefined;
  }
  let { label, hint, error, control }: Props = $props();
  const id = $props.id();
  const described = $derived(
    [error && `${id}-error`, hint && `${id}-hint`].filter(Boolean).join(" "),
  );
</script>

<div>
  <label for={id}>{label}</label>
  {@render control({
    id,
    "aria-describedby": described || undefined,
    "aria-invalid": error ? true : undefined,
  })}
  {#if error}<p id="{id}-error" class="error" role="alert">{error}</p>{/if}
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

  .error {
    color: var(--clay);
  }

  div > :global([aria-invalid]) {
    border-color: var(--clay);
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

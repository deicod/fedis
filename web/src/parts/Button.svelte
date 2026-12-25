<script lang="ts">
  import type { HTMLButtonAttributes } from "svelte/elements";

  interface Props extends HTMLButtonAttributes {
    /** The one action the page is about */
    main?: boolean;
  }
  let { main = false, children, ...rest }: Props = $props();
</script>

<button type="button" class={{ main }} {...rest}>{@render children?.()}</button>

<style>
  button {
    min-inline-size: 2.75rem;
    min-block-size: 2.75rem;
    padding: var(--space-2) var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-control);
    color: var(--pine);
    font-weight: 600;
  }

  .main {
    background: var(--pine);
    border-color: var(--pine);
    color: var(--page);
  }

  button:is(:disabled, [aria-disabled="true"]) {
    background: none;
    border-color: var(--rule);
    color: var(--quiet);
  }
</style>

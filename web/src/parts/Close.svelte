<script lang="ts">
  import { shell } from "../words/shell.ts";
  import Icon from "./Icon.svelte";

  let { onclick, label }: { onclick: () => void; label?: string } = $props();
</script>

<button type="button" aria-label={label ?? shell().close} {onclick}>
  <Icon name="close" />
</button>

<style>
  button {
    display: grid;
    flex: none;
    place-items: center;
    inline-size: 2.75rem;
    block-size: 2.75rem;
    padding: 0;
    background: none;
    border: 0;
    border-radius: var(--round-control);
    color: var(--quiet);
  }
</style>

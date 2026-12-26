<script lang="ts">
  import { rights } from "../words/rights.ts";
  import type { Ability } from "./rights.ts";

  /** What somebody can do or not, one below the other */
  let { abilities }: { abilities: Ability[] } = $props();
</script>

<ul>
  {#each abilities as ability (ability)}
    <li data-ability={ability}>{rights().can[ability]}</li>
  {/each}
</ul>

<style>
  ul {
    margin: 0;
    padding-inline-start: var(--space-4);
  }
</style>

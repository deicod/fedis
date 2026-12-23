<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import Loading from "../parts/Loading.svelte";
  import Failed from "./Failed.svelte";
  import { type Place, setPlace } from "./places.svelte.ts";

  /** The shell creates a new page for each place. */
  let props: { place: Place } = $props();
  const place = setPlace(untrack(() => props.place));
  onDestroy(() => place.leave());
</script>

{#if place.failed}
  <Failed />
{:else if place.area}
  <place.area />
{:else}
  <Loading />
{/if}

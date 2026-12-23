<script lang="ts">
  import type { Snippet } from "svelte";
  import { file } from "../api/reading.ts";
  import { getApi } from "../shell/places.svelte.ts";

  interface Props {
    url: string;
    /** Only the post's audience can read the file. Fetch it with the bearer. */
    restricted: boolean;
    onfail: () => void;
    /** Gets the address for `src` */
    children: Snippet<[string]>;
  }
  let { url, restricted, onfail, children }: Props = $props();
  const api = getApi();
  let copy = $state<string>();

  // The copy in memory goes with this component, so none outlives a sign-out.
  $effect(() => {
    if (!restricted) return;
    const leave = new AbortController();
    let mine: string | undefined;
    file(api, url, { signal: leave.signal }).then(
      (blob) => {
        if (leave.signal.aborted) return;
        copy = mine = URL.createObjectURL(blob);
      },
      () => {
        if (!leave.signal.aborted) onfail();
      },
    );
    return () => {
      leave.abort();
      copy = undefined;
      if (mine) URL.revokeObjectURL(mine);
    };
  });

  const src = $derived(restricted ? copy : url);
</script>

{#if src}{@render children(src)}{/if}

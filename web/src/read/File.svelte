<script lang="ts">
  import type { Snippet } from "svelte";
  import { file } from "../api/reading.ts";
  import { getApi } from "../shell/places.svelte.ts";

  interface Props {
    url: string;
    /** Only the post's audience can read the file. Fetch it with the bearer. */
    restricted: boolean;
    /** How the type of a file with an unknown one has to begin */
    accept?: string | undefined;
    onfail: () => void;
    /** Gets the address for `src` */
    children: Snippet<[string]>;
    /** Shown until a copy has arrived */
    waiting?: Snippet;
  }
  let { url, restricted, accept, onfail, children, waiting }: Props = $props();
  const api = getApi();
  // Fedis has verified the type that comes with the file.
  const fetched = $derived(restricted || accept !== undefined);
  let copy = $state<string>();

  // The copy in memory goes with this component, so none outlives a sign-out.
  $effect(() => {
    if (!fetched) return;
    const expected = accept ?? "";
    const leave = new AbortController();
    let mine: string | undefined;
    file(api, url, { signal: leave.signal }).then(
      (blob) => {
        if (leave.signal.aborted) return;
        if (!blob.type.startsWith(expected)) return onfail();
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

  const src = $derived(fetched ? copy : url);
</script>

{#if src}{@render children(src)}{:else}{@render waiting?.()}{/if}

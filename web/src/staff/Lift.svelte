<script lang="ts">
  import type { Decision, Judged } from "../api/cases.ts";
  import Ask from "../parts/Ask.svelte";
  import { cases } from "../words/cases.ts";
  import { judging } from "../words/judging.ts";
  import { holds } from "./choosing.svelte.ts";

  /** What comes back with a decision that is lifted, what doesn't and what remains */
  interface Props {
    one: Decision;
    about: Judged;
    onyes: () => void;
    onclose: () => void;
  }
  let { one, about, onyes, onclose }: Props = $props();
  const words = $derived(judging());
  const host = $derived(about.domain || null);
  const others = $derived(
    about.decisions.filter(
      (other) =>
        other.id !== one.id &&
        holds(other) &&
        other.type === one.type &&
        other.status_id === one.status_id &&
        other.user_id === one.user_id,
    ).length,
  );
  /** Rules for a server and the server itself limit and suspend, nothing else. */
  const ruled = $derived(
    host !== null && (one.type === "silence" || one.type === "suspend"),
  );
</script>

<Ask
  title={words.lifting(cases().past[one.type])}
  yes={words.lift}
  {onyes}
  {onclose}
>
  <div>
    {#if others}
      <p>{words.others(others)}</p>
    {:else}
      <p>{words.returns[one.type](host)}</p>
      <p>{words.stays[one.type](host)}</p>
    {/if}
    {#if ruled}<p>{words.rule(host!)}</p>{/if}
  </div>
</Ask>

<style>
  div {
    display: grid;
    gap: var(--space-3);
  }
</style>

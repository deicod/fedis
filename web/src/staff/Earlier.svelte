<script lang="ts">
  import type { Case } from "../api/cases.ts";
  import Button from "../parts/Button.svelte";
  import Loading from "../parts/Loading.svelte";
  import { cases as texts } from "../words/cases.ts";
  import { shell } from "../words/shell.ts";
  import type { Deciding } from "./deciding.svelte.ts";
  import Decisions from "./Decisions.svelte";

  /** What staff have decided about the profile so far, newest first */
  interface Props {
    deciding: Deciding;
    shown: Case;
    /** Why they are missing */
    unread: string;
    onretry: () => void;
  }
  let { deciding, shown, unread, onretry }: Props = $props();
  const words = $derived(texts());
  const uid = $props.id();

  /** The rest waits behind a button, unless it still holds. */
  const FIRST = 5;
</script>

{#if !deciding.barred}
  <section aria-labelledby={uid}>
    <h2 id={uid}>{words.earlier}</h2>
    {#if deciding.about}
      {#if deciding.about.decisions.length}
        <Decisions
          decisions={deciding.about.decisions}
          first={FIRST}
          here={shown.id}
          posts={shown.status_ids}
        />
      {:else}
        <p>{words.noDecisions}</p>
      {/if}
    {:else if unread}
      <p class="error" role="alert">{words.noHistory} {unread}</p>
      <div><Button onclick={onretry}>{shell().retry}</Button></div>
    {:else}
      <Loading />
    {/if}
  </section>
{/if}

<style>
  section {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  h2 {
    font-size: var(--text-body);
  }

  .error {
    color: var(--clay);
  }
</style>

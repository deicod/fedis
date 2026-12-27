<script lang="ts">
  import type { Case, Decision } from "../api/cases.ts";
  import Button from "../parts/Button.svelte";
  import Loading from "../parts/Loading.svelte";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { caseAddress } from "../shell/staff.ts";
  import { cases as texts } from "../words/cases.ts";
  import { shell } from "../words/shell.ts";
  import { day } from "../words/time.ts";
  import type { Deciding } from "./deciding.svelte.ts";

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
  let all = $state(false);
  const decisions = $derived(deciding.about?.decisions ?? []);
  const some = $derived(
    all
      ? decisions
      : decisions.filter((one, at) => at < FIRST || one.lifted_at === null),
  );
  let list = $state<HTMLElement>();

  /** Which of the reported posts it is about, counted from 1 */
  const place = ({ status_id }: Decision) =>
    shown.status_ids.indexOf(status_id ?? "") + 1;
  const date = (time: string) => day(time, preferences.language);

  function open() {
    // The button leaves, and the first new entry takes its place.
    const at = some.length;
    all = true;
    requestAnimationFrame(() => {
      const next = list?.children[at];
      if (next instanceof HTMLElement) next.focus();
    });
  }
</script>

{#if !deciding.barred}
  <section aria-labelledby={uid}>
    <h2 id={uid}>{words.earlier}</h2>
    {#if deciding.about}
      {#if decisions.length}
        <ul bind:this={list}>
          {#each some as one (one.id)}
            <li tabindex="-1">
              <p>{words.past[one.type]}</p>
              <p class="facts">
                {#if place(one)}<span>{words.at(place(one))}</span>{/if}
                <span>{date(one.created_at)}</span>
                <span>
                  {one.decided_by_self ? words.byYou : words.byColleague}
                </span>
                {#if one.lifted_at}
                  <span>{words.lifted(date(one.lifted_at))}</span>
                {/if}
                {#if one.report_id === shown.id}<span>{words.here}</span>{/if}
              </p>
              {#if one.text}<p class="note" dir="auto">{one.text}</p>{/if}
              {#if one.report_id && one.report_id !== shown.id}
                <a href={caseAddress(one.report_id)}>{words.elsewhere}</a>
              {/if}
            </li>
          {/each}
        </ul>
        {#if some.length < decisions.length}
          <div>
            <Button onclick={open}>{words.all(decisions.length)}</Button>
          </div>
        {/if}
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
  section,
  ul {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  h2 {
    font-size: var(--text-body);
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--rule);
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  /* Whatever a colleague has written stays inside of its line. */
  .note {
    max-inline-size: var(--measure);
    overflow: clip;
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
    white-space: pre-wrap;
  }

  a {
    display: inline-grid;
    align-items: center;
    min-block-size: 2.75rem;
  }

  .error {
    color: var(--clay);
  }
</style>

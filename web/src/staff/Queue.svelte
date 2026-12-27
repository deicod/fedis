<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import type { Case } from "../api/cases.ts";
  import { HERE } from "../api/cases.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import type { Desk } from "../api/staff.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { now } from "../shell/clock.ts";
  import { keepFocus } from "../shell/moving.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { caseAddress, CLOSED, WAITING } from "../shell/staff.ts";
  import { cases as texts } from "../words/cases.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";
  import { ago } from "../words/time.ts";
  import { casesOf } from "./cases.svelte.ts";

  /** Cases one below the other, those that wait longest first */
  let { desk, closed }: { desk: Desk; closed: boolean } = $props();
  const { signal } = getPlace();
  const cases = casesOf(getApi().store);
  // svelte-ignore state_referenced_locally
  const view = closed ? "closed" : "waiting";
  const words = $derived(texts());
  const rows = $derived(cases.rows(view));
  const uid = $props.id();

  /** How often to look whether the list is too old */
  const BEAT = 5000;
  let failure = $state.raw<Failure>();
  let body: HTMLElement;

  async function load(options: { quiet?: boolean; further?: boolean }) {
    failure = undefined;
    try {
      await cases.load(desk, view, { signal, ...options });
    } catch (error) {
      if (signal.aborted) return;
      if (error instanceof Failure) failure = error;
      else if (!(error instanceof DOMException)) throw error;
    }
  }
  void load({ quiet: true });

  /** Nobody needs a newer list in another tab or behind a case. */
  function turn() {
    if (document.visibilityState !== "visible" || !body.checkVisibility()) {
      return;
    }
    if (cases.due(view)) void load({ quiet: true });
  }
  onMount(() => {
    const timer = setInterval(turn, BEAT);
    return () => clearInterval(timer);
  });
  onDestroy(() => closed && cases.leave(view));
  // Somebody has repeated the login, here or for the case next to it.
  let ended = false;
  $effect(() => {
    if (ended && !cases.locked) turn();
    ended = cases.locked;
  });
  // A case that leaves takes the focus along. The next one gets it.
  $effect.pre(() => {
    if (rows && document.activeElement)
      void keepFocus(document.activeElement)();
  });

  const say = (error: Failure) =>
    isFailure(error, "denied")
      ? words.denied
      : explain(error, preferences.language);
  const reason = ({ category, rules }: Case) =>
    rules.length
      ? rules.map(({ text }) => text).join(" · ")
      : words.reasons[category];
  const facts = (one: Case) => [
    closed && one.action_taken_at
      ? words.closed(
          ago(one.action_taken_at, now(), preferences.language),
          one.action_taken_by_account
            ? one.action_taken_by_account.id === HERE
              ? "colleague"
              : "you"
            : undefined,
        )
      : ago(one.created_at, now(), preferences.language),
    ...(one.status_ids.length ? [words.posts(one.status_ids.length)] : []),
    ...(!closed && one.assigned
      ? [one.assigned_to_self ? words.you : words.colleague]
      : []),
  ];
</script>

<svelte:document onvisibilitychange={turn} />

<div class="queue" bind:this={body}>
  {#if rows && cases.locked}
    <div class="ended">
      <p role="status">{words.ended}</p>
      <Button main onclick={() => load({})}>{staff().confirm}</Button>
    </div>
  {/if}
  {#if failure}
    <Empty text={say(failure)}>
      <Button onclick={() => load({ quiet: true })}>{shell().retry}</Button>
    </Empty>
  {/if}
  {#if rows}
    {#if rows.length}
      {#if !closed}
        <p class="count" role="status">{words.waiting(cases.count!)}</p>
      {/if}
      <ol>
        {#each rows as one (one.id)}
          {const { account } = $derived(one.target_account)}
          <li data-id={one.id} class={{ open: cases.chosen === one.id }}>
            <article
              tabindex="-1"
              aria-labelledby="{uid}-{one.id}"
              aria-describedby="{uid}-{one.id}-reason"
            >
              <h2 id="{uid}-{one.id}">
                <a
                  href={caseAddress(one.id)}
                  data-open
                  aria-current={cases.chosen === one.id ? "true" : undefined}
                >
                  <bdi>@{account.acct}</bdi>
                </a>
              </h2>
              <p id="{uid}-{one.id}-reason" class="reason" dir="auto">
                {reason(one)}
              </p>
              {#if one.comment}
                <p class="comment" dir="auto">{one.comment}</p>
              {/if}
              <p class="facts">
                {#each facts(one) as fact (fact)}<span>{fact}</span>{/each}
              </p>
              {#each one.priority_signals as { reason } (reason)}
                <p class="signal">{words.signals[reason] ?? reason}</p>
              {/each}
            </article>
          </li>
        {/each}
      </ol>
    {:else}
      <p class="nothing" role="status">
        {closed ? words.noneClosed : words.none}
      </p>
    {/if}
    {#if cases.more(view)}
      <Button
        aria-disabled={cases.busy}
        onclick={() => cases.busy || load({ further: true })}
      >
        {words.more}
      </Button>
    {/if}
  {:else if cases.locked}
    <Empty text={staff().locked}>
      <Button main onclick={() => load({})}>{staff().confirm}</Button>
    </Empty>
  {:else if !failure}
    <Loading />
  {/if}
  <p>
    <a class="other" href={closed ? WAITING : CLOSED}>
      {closed ? words.showWaiting : words.showClosed}
    </a>
  </p>
</div>

<style>
  .queue {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
    justify-items: start;
    padding-block: var(--space-4);
  }

  .ended {
    display: grid;
    gap: var(--space-3);
    justify-items: start;
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
  }

  /* The number stands next to the name of the place. */
  .count {
    position: absolute;
    clip-path: inset(50%);
  }

  ol {
    inline-size: 100%;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    border-block-end: 1px solid var(--rule);
  }

  article {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-1);
    padding: var(--space-4) var(--space-3);
  }

  .open > article {
    background: var(--sheet);
    border-inline-start: 3px solid var(--pine);
    padding-inline-start: calc(var(--space-3) - 3px);
  }

  h2 {
    font-size: inherit;
    line-height: inherit;
    overflow-wrap: anywhere;
  }

  h2 a {
    color: inherit;
    text-decoration: none;
  }

  /* The whole case is a target for a finger. */
  h2 a::after {
    position: absolute;
    inset: 0;
    content: "";
  }

  article:hover h2 a {
    text-decoration: underline;
  }

  .reason,
  .comment {
    display: -webkit-box;
    overflow: hidden;
    overflow-wrap: anywhere;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    unicode-bidi: plaintext;
  }

  .comment,
  .facts,
  .nothing {
    color: var(--quiet);
  }

  .facts,
  .signal {
    font-size: var(--text-hint);
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
  }

  .signal {
    padding-inline-start: var(--space-2);
    border-inline-start: 3px solid var(--resin);
  }

  .other {
    display: inline-grid;
    place-items: center;
    min-block-size: 2.75rem;
  }
</style>

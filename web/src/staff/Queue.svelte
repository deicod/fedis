<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import type { Appeal } from "../api/appeals.ts";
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
  import {
    appealAddress,
    caseAddress,
    CLOSED,
    queueParts,
    WAITING,
  } from "../shell/staff.ts";
  import { appeals as appealTexts } from "../words/appeals.ts";
  import { cases as texts } from "../words/cases.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";
  import { ago } from "../words/time.ts";
  import { appealsOf } from "./appeals.svelte.ts";
  import { casesOf } from "./cases.svelte.ts";
  import Entry from "./Entry.svelte";

  /** Appeals and then cases, those that wait longest first */
  let { desk, closed }: { desk: Desk; closed: boolean } = $props();
  const { signal } = getPlace();
  const { store, session } = getApi();
  const cases = casesOf(store);
  const appeals = appealsOf(store);
  const models = { cases, appeals };
  /** Whoever loses a right keeps what is on screen. The next look tells why. */
  const parts = queueParts(session?.acting?.account);
  type Part = (typeof parts)[number];
  // svelte-ignore state_referenced_locally
  const view = closed ? "closed" : "waiting";
  const words = $derived(texts());
  const told = $derived(appealTexts());
  const rows = $derived(cases.rows(view));
  const others = $derived(appeals.rows(view));

  /** How often to look whether the list is too old */
  const BEAT = 5000;
  let failures = $state.raw<Partial<Record<Part, Failure>>>({});
  let busy = $state(false);
  let body: HTMLElement;

  /** One after the other, so nobody has to repeat the login twice. */
  async function load(
    options: { quiet?: boolean; further?: boolean },
    some = parts,
  ) {
    if (busy) return;
    busy = true;
    try {
      for (const part of some) {
        failures = { ...failures, [part]: undefined };
        try {
          await models[part].load(desk, view, { signal, ...options });
        } catch (error) {
          if (signal.aborted) return;
          if (error instanceof Failure)
            failures = { ...failures, [part]: error };
          else if (error instanceof DOMException) return;
          else throw error;
        }
      }
    } finally {
      busy = false;
    }
  }
  void load({ quiet: true });

  /** Nobody needs a newer list in another tab or behind a case. */
  function turn() {
    if (document.visibilityState !== "visible" || !body.checkVisibility()) {
      return;
    }
    if (parts.some((part) => models[part].due(view))) {
      void load({ quiet: true });
    }
  }
  onMount(() => {
    const timer = setInterval(turn, BEAT);
    return () => clearInterval(timer);
  });
  onDestroy(() => {
    if (closed) for (const part of parts) models[part].leave(view);
  });
  // Somebody has repeated the login, here or for the case next to it.
  let ended = false;
  $effect(() => {
    if (ended && !cases.locked) turn();
    ended = cases.locked;
  });
  // Whatever leaves one of both lists takes the focus along. The next one gets it.
  $effect.pre(() => {
    const shown = [others, rows].some(Boolean);
    if (shown && document.activeElement)
      void keepFocus(document.activeElement)();
  });

  const say = (part: Part, error: Failure) =>
    isFailure(error, "denied")
      ? (part === "cases" ? words : told).denied
      : explain(error, preferences.language);
  const past = (time: string) => ago(time, now(), preferences.language);
  const named = (rules: Case["rules"]) =>
    rules.map(({ text }) => text).join(" · ");
  const reason = ({ category, rules }: Case) =>
    named(rules) || words.reasons[category];
  const facts = (one: Case) => [
    closed && one.action_taken_at
      ? words.closed(
          past(one.action_taken_at),
          one.action_taken_by_account
            ? one.action_taken_by_account.id === HERE
              ? "colleague"
              : "you"
            : undefined,
        )
      : past(one.created_at),
    ...(one.status_ids.length ? [words.posts(one.status_ids.length)] : []),
    ...(!closed && one.assigned
      ? [one.assigned_to_self ? words.you : words.colleague]
      : []),
  ];
  const against = ({ decision, reason, rules }: Appeal) => {
    const why =
      named(rules) || (reason === "moderation" ? "" : words.reasons[reason]);
    return words.past[decision.type] + (why && ` · ${why}`);
  };
  const about = (one: Appeal) => [
    one.reviewed_at
      ? told[one.approved ? "approved" : "rejected"](
          past(one.reviewed_at),
          !!one.reviewed_by_self,
        )
      : past(one.submitted_at),
    ...(one.decision.decided_by_self ? [told.ownDecision] : []),
    ...(!closed && one.decision.lifted_at ? [told.lifted] : []),
  ];
</script>

<svelte:document onvisibilitychange={turn} />

{#snippet trouble(part: Part)}
  {const failure = $derived(failures[part])}
  {#if failure}
    <Empty text={say(part, failure)}>
      <Button onclick={() => load({ quiet: true }, [part])}>
        {shell().retry}
      </Button>
    </Empty>
  {/if}
{/snippet}

{#snippet further(part: Part, text: string)}
  {#if models[part].more(view)}
    <Button
      aria-disabled={busy}
      onclick={() => load({ further: true }, [part])}
    >
      {text}
    </Button>
  {/if}
{/snippet}

<div class="queue" bind:this={body}>
  {#if (rows ?? others) && cases.locked}
    <div class="ended">
      <p role="status">{words.ended}</p>
      <Button main onclick={() => load({})}>{staff().confirm}</Button>
    </div>
  {/if}
  {@render trouble("appeals")}
  {#if others?.length}
    {#if !closed}
      <p class="count" role="status">
        {told.waiting(`${others.length}${appeals.more(view) ? "+" : ""}`)}
      </p>
    {/if}
    <ol aria-label={told.list}>
      {#each others as one (one.id)}
        <Entry
          id="appeal-{one.id}"
          href={appealAddress(one.id)}
          name={told.about(one.target_account.account.acct)}
          open={appeals.chosen === one.id}
          reason={against(one)}
          text={one.message}
          facts={about(one)}
        />
      {/each}
    </ol>
  {:else if others && !parts.includes("cases")}
    <p class="nothing" role="status">{closed ? told.noneClosed : told.none}</p>
  {/if}
  {@render further("appeals", told.more)}
  {@render trouble("cases")}
  {#if rows?.length}
    {#if !closed}
      <p class="count" role="status">{words.waiting(cases.count!)}</p>
    {/if}
    <ol aria-label={words.list}>
      {#each rows as one (one.id)}
        <Entry
          id={one.id}
          href={caseAddress(one.id)}
          name="@{one.target_account.account.acct}"
          open={cases.chosen === one.id}
          reason={reason(one)}
          text={one.comment}
          facts={facts(one)}
          signals={one.priority_signals.map(
            ({ reason }) => words.signals[reason] ?? reason,
          )}
        />
      {/each}
    </ol>
  {:else if rows}
    <p class="nothing" role="status">
      {closed ? words.noneClosed : words.none}
    </p>
  {/if}
  {@render further("cases", words.more)}
  {#if !rows && !others && cases.locked}
    <Empty text={staff().locked}>
      <Button main onclick={() => load({})}>{staff().confirm}</Button>
    </Empty>
  {:else if parts.some((part) => !failures[part] && !models[part].rows(view)) && !cases.locked}
    <Loading />
  {/if}
  <p>
    <a class="other" href={closed ? WAITING : CLOSED}>
      {#if parts.includes("cases")}
        {closed ? words.showWaiting : words.showClosed}
      {:else}
        {closed ? told.showWaiting : told.showClosed}
      {/if}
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

  .nothing {
    color: var(--quiet);
  }

  .other {
    display: inline-grid;
    place-items: center;
    min-block-size: 2.75rem;
  }
</style>

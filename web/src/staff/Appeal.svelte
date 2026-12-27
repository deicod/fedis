<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import { Failure, isFailure } from "../api/failure.ts";
  import type { Desk } from "../api/staff.ts";
  import Ask from "../parts/Ask.svelte";
  import Avatar from "../parts/Avatar.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { nameOf, personAddress } from "../read/links.ts";
  import { now } from "../shell/clock.ts";
  import { keepFocus } from "../shell/moving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import {
    judgedAddress,
    queueParts,
    staffPlaces,
    WAITING,
  } from "../shell/staff.ts";
  import Title from "../shell/Title.svelte";
  import { appeals as texts } from "../words/appeals.ts";
  import { cases as caseTexts } from "../words/cases.ts";
  import { explain } from "../words/failures.ts";
  import { judging } from "../words/judging.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";
  import { ago } from "../words/time.ts";
  import { appealsOf } from "./appeals.svelte.ts";
  import Decisions from "./Decisions.svelte";

  /** One appeal with the decision that it is about */
  let { desk, id }: { desk: Desk; id: string } = $props();
  const { signal } = getPlace();
  const { store, session } = getApi();
  const appeals = appealsOf(store);
  const account = session?.acting?.account;
  const opensCases = queueParts(account).includes("cases");
  const judges = staffPlaces(account).some(({ name }) => name === "people");
  const words = $derived(texts());
  const told = $derived(caseTexts());
  const found = $derived(appeals.get(id));
  /** Nothing else is on screen before Fedis has recorded the look. */
  let read = $state(false);
  const shown = $derived(read ? found : undefined);
  /** It has left, because a right for one of its profiles has. */
  const gone = $derived(read && !found);
  let failure = $state.raw<Failure>();
  let locked = $state(false);

  // svelte-ignore state_referenced_locally
  appeals.chosen = id;
  onDestroy(() => {
    if (appeals.chosen === id) appeals.chosen = undefined;
  });

  async function load(quiet: boolean) {
    failure = undefined;
    try {
      await appeals.read(desk, id, { signal, quiet });
    } catch (error) {
      if (signal.aborted) return;
      if (error instanceof Failure) failure = error;
      else if (error instanceof DOMException) locked = true;
      else throw error;
      return;
    }
    read = true;
    if (!locked) return;
    // The button that had the focus is gone.
    locked = false;
    await tick();
    line?.focus();
  }
  void load(true);

  const say = (error: Failure) =>
    isFailure(error, "missing", "denied")
      ? words.missing
      : isFailure(error, "unreachable")
        ? words.unconfirmed
        : explain(error, preferences.language);

  let busy = $state(false);
  /** What went wrong with the answer */
  let trouble = $state("");
  let line = $state<HTMLElement>();
  let asking = $state<"approve" | "reject">();

  const standing = $derived.by(() => {
    if (!shown?.reviewed_at) return words.open;
    const time = ago(shown.reviewed_at, now(), preferences.language);
    const how = shown.approved ? words.approved : words.rejected;
    return how(time, !!shown.reviewed_by_self);
  });

  /** What the answer does, and what it can't bring back */
  const effects = $derived.by(() => {
    if (!shown) return [];
    const { type, lifted_at } = shown.decision;
    const { returns, stays, others } = judging();
    if (asking === "reject") {
      if (lifted_at) return [words.liftedStays];
      return [type === "none" ? words.warningStays : words.stays];
    }
    if (lifted_at) return [words.noEffect];
    if (type === "none") return [words.warning];
    if (shown.other_decisions) return [others(shown.other_decisions)];
    return [
      returns[type](null),
      // The time for an appeal does not matter to one that is here.
      type === "delete" ? words.copies : stays[type](null),
    ];
  });

  /** Whoever has left the page still hears of it. */
  async function answer(choice: "approve" | "reject") {
    if (busy) return;
    busy = true;
    trouble = "";
    notices.close();
    const settle = keepFocus(document.activeElement!);
    let text: string;
    try {
      const done = await appeals.answer(desk, id, choice === "approve");
      const more = choice === "approve" && !!found?.other_decisions;
      text = !done
        ? words.newer
        : words.done[choice] + (more ? ` ${judging().remains}` : "");
    } catch (error) {
      // Closing the login changes nothing.
      if (error instanceof DOMException) return;
      if (!(error instanceof Failure)) throw error;
      if (signal.aborted) notices.show(say(error));
      else trouble = say(error);
      await settle();
      return;
    } finally {
      busy = false;
    }
    notices.show(text);
    await tick();
    // The buttons are gone. Whoever has gone on keeps the focus.
    if (document.activeElement === document.body) line?.focus();
  }
</script>

<p class="back"><a href={WAITING}>{staff().names.queue}</a></p>
<Title
  text={found ? words.about(found.target_account.account.acct) : words.appeal}
/>
{#if shown}
  {const { account: person } = $derived(shown.target_account)}
  {const { decision } = $derived(shown)}
  <div class="appeal">
    <div>
      <p class="state" tabindex="-1" role="status" bind:this={line}>
        {standing}
      </p>
      {#if decision.decided_by_self && shown.approved === null}
        <p class="note">{words.own}</p>
      {/if}
    </div>

    <div>
      <a class="person" href={personAddress(person.acct)}>
        <Avatar src={person.avatar_static} />
        <span>
          <bdi class="name">{nameOf(person)}</bdi>
          <bdi class="quiet">@{person.acct}</bdi>
        </span>
      </a>
      {#if judges}
        <p>
          <a class="link" href={judgedAddress(shown.account_id)}>
            {judging().everything}
          </a>
        </p>
      {/if}
    </div>

    <section>
      <h2>{words.message}</h2>
      <p class="quiet">
        {ago(shown.submitted_at, now(), preferences.language)}
      </p>
      <blockquote dir="auto">{shown.message}</blockquote>
    </section>

    <section>
      <h2>{words.decision}</h2>
      <Decisions
        decisions={[decision]}
        gone={() => !opensCases}
        acct={person.acct}
      />
      {#if shown.reason === "moderation"}
        <p>{words.alone}</p>
      {:else}
        <p>{words.because}</p>
        <ul>
          {#each shown.rules as rule (rule.id)}
            <li><bdi>{rule.text}</bdi></li>
          {:else}
            <li>{told.reasons[shown.reason]}</li>
          {/each}
        </ul>
      {/if}
      {#if decision.type === "disable"}
        <p>
          {shown.profiles.length
            ? words.acts(shown.profiles.length)
            : words.noProfile}
        </p>
        <ul>
          {#each shown.profiles as { id, account } (id)}
            <li><bdi>@{account.acct}</bdi></li>
          {/each}
        </ul>
      {/if}
    </section>

    {#if shown.approved === null}
      <section class="answer">
        <h2>{words.answer}</h2>
        {#if trouble}<p class="error" role="alert">{trouble}</p>{/if}
        <div class="buttons">
          <Button
            aria-disabled={busy}
            onclick={() => busy || (asking = "approve")}
          >
            {words.approve}
          </Button>
          <Button
            aria-disabled={busy}
            onclick={() => busy || (asking = "reject")}
          >
            {words.reject}
          </Button>
        </div>
      </section>
    {/if}
  </div>
  {#if asking}
    <Ask
      title={asking === "approve" ? words.approving : words.rejecting}
      yes={words[asking]}
      onyes={() => void answer(asking!)}
      onclose={() => (asking = undefined)}
    >
      <div class="effects">
        {#if decision.decided_by_self}<p>{words.own}</p>{/if}
        {#each effects as effect (effect)}<p>{effect}</p>{/each}
        <p>{words.told}</p>
      </div>
    </Ask>
  {/if}
{:else if failure || gone}
  <Empty text={failure ? say(failure) : words.missing}>
    <Button onclick={() => load(true)}>{shell().retry}</Button>
  </Empty>
{:else if locked}
  <Empty text={staff().locked}>
    <Button main onclick={() => load(false)}>{staff().confirm}</Button>
  </Empty>
{:else}
  <Loading />
{/if}

<style>
  .appeal,
  section,
  .effects {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  .appeal {
    gap: var(--space-6);
    padding-block: var(--space-4);
  }

  .state {
    font-weight: 600;
  }

  .back a,
  .link {
    display: inline-grid;
    align-items: center;
    min-block-size: 2.75rem;
  }

  h2 {
    font-size: var(--text-body);
  }

  .person {
    display: flex;
    gap: var(--space-3);
    align-items: center;
    color: inherit;
    text-decoration: none;
    overflow-wrap: anywhere;
  }

  .person:hover .name {
    text-decoration: underline;
  }

  .person > :global(:first-child) {
    flex: none;
  }

  .person > span {
    display: grid;
    min-inline-size: 0;
  }

  .name {
    font-weight: 600;
  }

  .quiet {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .note {
    max-inline-size: var(--measure);
    margin-block-start: var(--space-2);
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
  }

  /* Whatever somebody has written stays inside of its box. */
  blockquote {
    max-inline-size: var(--measure);
    margin: 0;
    padding: var(--space-3) var(--space-4);
    overflow: clip;
    background: var(--sheet);
    border: 1px solid var(--rule);
    border-radius: var(--round-control);
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
    white-space: pre-wrap;
  }

  ul {
    margin: 0;
    padding-inline-start: var(--space-4);
    overflow-wrap: anywhere;
  }

  .answer {
    padding-block-start: var(--space-4);
    border-block-start: 1px solid var(--rule);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  .error {
    color: var(--clay);
  }

  /* The queue itself stands next to the appeal. */
  @media (width >= 72rem) {
    :global(.beside) .back {
      display: none;
    }
  }
</style>

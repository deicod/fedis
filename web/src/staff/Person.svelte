<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import type { Case, Decision } from "../api/cases.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { casesAbout } from "../api/people.ts";
  import type { Desk } from "../api/staff.ts";
  import Avatar from "../parts/Avatar.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { nameOf, personAddress } from "../read/links.ts";
  import { now } from "../shell/clock.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { caseAddress } from "../shell/staff.ts";
  import Title from "../shell/Title.svelte";
  import { cases as caseTexts } from "../words/cases.ts";
  import { explain } from "../words/failures.ts";
  import { judging } from "../words/judging.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { staff } from "../words/staff.ts";
  import { ago } from "../words/time.ts";
  import { writing } from "../words/writing.ts";
  import { casesOf } from "./cases.svelte.ts";
  import { holds, type Outcome } from "./choosing.svelte.ts";
  import Decide from "./Decide.svelte";
  import Decisions from "./Decisions.svelte";
  import Lift from "./Lift.svelte";
  import { Acting, peopleOf } from "./people.svelte.ts";

  /** One profile with everything that staff have decided about it */
  let { desk, id }: { desk: Desk; id: string } = $props();
  const { signal } = getPlace();
  const { store } = getApi();
  const people = peopleOf(store);
  const cases = casesOf(store);
  const words = $derived(judging());
  const told = $derived(caseTexts());
  const uid = $props.id();

  // svelte-ignore state_referenced_locally
  people.chosen = id;
  // svelte-ignore state_referenced_locally
  const acting = new Acting(cases, people, id);
  onDestroy(() => {
    if (people.chosen === id) people.chosen = undefined;
  });
  const about = $derived(acting.about);

  let failure = $state.raw<Failure>();
  let locked = $state(false);

  /** Read the profile. False if that has failed, and the page then says why. */
  async function load(quiet: boolean): Promise<boolean> {
    failure = undefined;
    const pressed = locked || acting.stale;
    try {
      await acting.load(desk, { signal, quiet });
    } catch (error) {
      if (signal.aborted) return false;
      if (error instanceof Failure) failure = error;
      else if (error instanceof DOMException) locked = true;
      else throw error;
      return false;
    }
    locked = false;
    void look();
    if (pressed) {
      // The button that had the focus is gone.
      await tick();
      if (document.activeElement === document.body) heading?.focus();
    }
    return true;
  }
  void load(true);

  /** The cases about this profile, newest first */
  let found = $state.raw<Case[]>();
  let older = $state<string>();
  /** Why they are missing */
  let unread = $state("");
  let barred = $state(false);
  /** Only the last look counts, also after two clicks. */
  let looks = 0;
  async function look(from?: string) {
    const turn = ++looks;
    unread = "";
    barred = false;
    try {
      const page = await cases.work(
        desk,
        (bearer) => casesAbout(bearer, id, from, { signal }),
        { signal, quiet: !from },
      );
      if (turn !== looks) return;
      const known = from ? (found ?? []) : [];
      found = [...known, ...page.rows];
      older = page.older;
    } catch (error) {
      if (signal.aborted || turn !== looks) return;
      if (isFailure(error, "denied", "missing")) {
        found = undefined;
        barred = true;
        unread = words.casesDenied;
      } else if (error instanceof Failure) {
        unread = `${words.casesMissing} ${say(error)}`;
      } else if (!(error instanceof DOMException)) throw error;
      else unread = staff().locked;
    }
  }
  /** Nobody knows about a case behind the pages that are here. */
  const gone = (report: string) =>
    barred || (!!found && !older && !found.some(({ id }) => id === report));

  const say = (error: Failure) =>
    isFailure(error, "missing", "denied")
      ? words.missing
      : explain(error, preferences.language);

  // A warning restricts nothing.
  const holding = $derived(
    about?.decisions.filter((one) => holds(one) && one.type !== "none") ?? [],
  );
  const past = $derived(
    about?.decisions.filter((one) => !holding.includes(one)) ?? [],
  );
  const by = (type: Decision["type"]) =>
    holding.some((one) => one.type === type);
  /** Another server or a rule for it can do the same without any decision here. */
  const elsewhere = $derived(
    !!about &&
      ((about.suspended && !by("suspend")) ||
        (about.silenced && !by("silence"))),
  );
  /** Nobody brings back what was removed from another server. */
  const final = ({ type }: Decision) => type === "delete" && !!about?.domain;

  let busy = $state(false);
  /** What went wrong, next to whatever somebody has pressed */
  let trouble = $state.raw<{ at: string; text: string }>();
  let heading = $state<HTMLElement>();
  let asking = $state.raw<Decision>();

  /** One request after the other. Whoever has left the page still hears of it. */
  async function run(at: string, work: () => Promise<string | undefined>) {
    if (busy) return;
    busy = true;
    trouble = undefined;
    notices.close();
    let text: string | undefined;
    try {
      text = await work();
    } catch (error) {
      if (error instanceof Failure) text = say(error);
      else if (!(error instanceof DOMException)) throw error;
    } finally {
      busy = false;
    }
    if (!text) return;
    if (signal.aborted) notices.show(text);
    else trouble = { at, text };
  }

  /** The button is gone with the decision. Whoever has gone on keeps the focus. */
  async function settle(text: string) {
    notices.show(text);
    await tick();
    if (document.activeElement === document.body) heading?.focus();
  }

  /** Whether the profile, or the login, is still limited in the same way */
  function remains({ type, user_id }: Decision): boolean {
    if (!about) return false;
    if (type === "suspend") return about.suspended;
    if (type === "silence") return about.silenced;
    if (type === "sensitive") return about.sensitized;
    return (
      type === "disable" &&
      about.logins.some(
        (one) => one.user_id === user_id && one.state === "disabled",
      )
    );
  }

  const again = async () => void (await load(false));

  const lift = (one: Decision) =>
    run(one.id, async () => {
      let done: boolean;
      try {
        done = await acting.lift(desk, one);
      } catch (error) {
        if (isFailure(error, "missing", "denied")) return words.uncovered;
        if (isFailure(error, "unreachable")) return words.unconfirmed;
        throw error;
      }
      const text = done ? words.lifted : words.already;
      const fresh = signal.aborted || !done || (await load(true));
      const more = fresh && !signal.aborted && remains(one);
      await settle(more ? `${text} ${words.remains}` : text);
      return undefined;
    });

  /** Why a decision did not go on */
  function stopped({ newer, error }: Outcome): string | undefined {
    if (newer === "arrived") return told.arrived;
    if (newer) {
      const why = newer === "reach" ? told.reachNewer : told.changed;
      return `${told.nothing} ${why}`;
    }
    if (isFailure(error, "missing", "denied")) {
      return `${told.nothing} ${told.uncovered}`;
    }
    if (isFailure(error, "unreachable")) return told.unknown;
    throw error;
  }

  const decide = () =>
    run("decide", async () => {
      const { choice, excess, reach } = acting;
      if (choice === "close") return;
      if (excess) return writing().tooLong(excess);
      if (choice === "disable" && !reach) return told.chooseLogin;
      const { acct } = about!.account;
      const outcome = await acting.take(desk);
      if (!outcome.made) return stopped(outcome);
      if (!signal.aborted) await load(true);
      await settle(told.taken[choice](acct, 1));
      return undefined;
    });

  const standing = (state: string, frozen: boolean) =>
    words.loginStates[frozen ? "frozen" : state] ?? state;
  const reason = ({ category, rules }: Case) =>
    rules.length
      ? rules.map(({ text }) => text).join(" · ")
      : told.reasons[category];
</script>

{#snippet error(at: string)}
  {#if trouble?.at === at}
    <p class="error" role="alert">{trouble.text}</p>
  {/if}
{/snippet}

{#snippet lifting(one: Decision)}
  {#if final(one)}
    <p class="quiet">{words.final}</p>
  {:else}
    {@render error(one.id)}
    <div>
      <Button aria-disabled={busy} onclick={() => busy || (asking = one)}>
        {words.lift}
      </Button>
    </div>
  {/if}
{/snippet}

<p class="back"><a href={people.address}>{words.back}</a></p>
<Title text={about ? words.title(about.account.acct) : words.profile} />
{#if about}
  {const { account, suspended, silenced, sensitized, disabled } =
    $derived(about)}
  <div class="person">
    <div>
      <a class="who" href={personAddress(account.acct)}>
        <Avatar src={account.avatar_static} />
        <span>
          <bdi class="name">{nameOf(account)}</bdi>
          <bdi class="quiet">@{account.acct}</bdi>
        </span>
      </a>
      {#if suspended}<p class="note">{told.suspended}</p>{/if}
      {#if silenced}<p class="note">{told.limited}</p>{/if}
      {#if sensitized}<p class="note">{told.covered}</p>{/if}
      {#if disabled || about.logins.some(({ frozen }) => frozen)}
        <p class="note">
          {disabled ? `${words.facts.disabled}.` : told.frozenLogin}
        </p>
      {/if}
      {#if elsewhere}<p class="quiet">{words.notHere}</p>{/if}
      {#if acting.stale}
        <p class="error" role="alert">{words.stale}</p>
        <div>
          <Button aria-disabled={busy} onclick={() => run("stale", again)}>
            {shell().retry}
          </Button>
        </div>
      {/if}
    </div>

    <section aria-labelledby="{uid}-holding">
      <h2 id="{uid}-holding" tabindex="-1" bind:this={heading}>
        {words.holding}
      </h2>
      {#if holding.length}
        <Decisions
          decisions={holding}
          {gone}
          action={lifting}
          acct={account.acct}
        />
      {:else}
        <p>{words.noneHolding}</p>
      {/if}
    </section>

    {#if !about.domain}
      <section aria-labelledby="{uid}-logins">
        <h2 id="{uid}-logins">{words.logins}</h2>
        <ul>
          {#each about.logins as { user_id, role, state, frozen } (user_id)}
            <li>
              {told.loginName(signingIn().roles[role], user_id)}:
              {standing(state, frozen)}
              {#if frozen && !holding.some((one) => one.user_id === user_id)}
                <p class="quiet">{words.frozenElsewhere}</p>
              {/if}
            </li>
          {/each}
        </ul>
      </section>
    {/if}

    <section aria-labelledby="{uid}-cases">
      <h2 id="{uid}-cases">{words.cases}</h2>
      {#if found?.length}
        <ul class="cases">
          {#each found as one (one.id)}
            <li>
              <a href={caseAddress(one.id)} dir="auto">{reason(one)}</a>
              <p class="quiet">
                {one.action_taken_at
                  ? told.closed(
                      ago(one.action_taken_at, now(), preferences.language),
                    )
                  : `${words.openCase}, ${ago(one.created_at, now(), preferences.language)}`}
              </p>
            </li>
          {/each}
        </ul>
        {#if older}
          <div>
            <Button onclick={() => look(older)}>{words.moreCases}</Button>
          </div>
        {/if}
      {:else if found}
        <p>{words.noCases}</p>
      {/if}
      {#if unread}
        <p>{unread}</p>
      {:else if !found}
        <Loading />
      {/if}
    </section>

    <section aria-labelledby="{uid}-past">
      <h2 id="{uid}-past">{words.past}</h2>
      {#if past.length}
        <Decisions decisions={past} first={5} {gone} acct={account.acct} />
      {:else}
        <p>{words.nonePast}</p>
      {/if}
    </section>

    <section class="decide" aria-labelledby="{uid}-decide">
      <h2 id="{uid}-decide">{words.alone}</h2>
      <Decide {desk} deciding={acting} {busy} />
      {@render error("decide")}
      {#if acting.choice !== "close"}
        <div>
          <Button main aria-disabled={busy} onclick={decide}>
            {told.choices[acting.choice]}
          </Button>
        </div>
      {/if}
    </section>
  </div>
  {#if asking}
    <Lift
      one={asking}
      {about}
      onyes={() => void lift(asking!)}
      onclose={() => (asking = undefined)}
    />
  {/if}
{:else if failure}
  <Empty text={say(failure)}>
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
  .person,
  section {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  .person {
    gap: var(--space-6);
    padding-block: var(--space-4);
  }

  .back a,
  .cases a {
    display: inline-grid;
    align-items: center;
    min-block-size: 2.75rem;
  }

  h2 {
    font-size: var(--text-body);
  }

  .who {
    display: flex;
    gap: var(--space-3);
    align-items: center;
    color: inherit;
    text-decoration: none;
    overflow-wrap: anywhere;
  }

  .who:hover .name {
    text-decoration: underline;
  }

  .who > :global(:first-child) {
    flex: none;
  }

  .who > span {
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

  ul {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-2);
    margin: 0;
    padding: 0;
    list-style: none;
    overflow-wrap: anywhere;
  }

  .decide {
    padding-block-start: var(--space-4);
    border-block-start: 1px solid var(--rule);
  }

  .error {
    color: var(--clay);
  }

  /* The list itself stands next to the profile. */
  @media (width >= 72rem) {
    :global(.beside) .back {
      display: none;
    }
  }
</style>

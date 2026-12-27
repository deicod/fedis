<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import { type Evidence, HERE, type Step } from "../api/cases.ts";
  import { Failure, isFailure } from "../api/failure.ts";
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
  import { caseAddress, judgedAddress, WAITING } from "../shell/staff.ts";
  import Title from "../shell/Title.svelte";
  import { cases as texts } from "../words/cases.ts";
  import { explain } from "../words/failures.ts";
  import { judging } from "../words/judging.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";
  import { ago } from "../words/time.ts";
  import { writing } from "../words/writing.ts";
  import { casesOf } from "./cases.svelte.ts";
  import Decide from "./Decide.svelte";
  import { aboutPosts, type Outcome } from "./choosing.svelte.ts";
  import { Deciding } from "./deciding.svelte.ts";
  import Earlier from "./Earlier.svelte";
  import Reason from "./Reason.svelte";
  import Reported from "./Reported.svelte";

  /** One case with everything that staff need to finish it */
  let { desk, id }: { desk: Desk; id: string } = $props();
  const { signal } = getPlace();
  const cases = casesOf(getApi().store);
  const words = $derived(texts());
  const found = $derived(cases.get(id));
  /** Nothing else is on screen before Fedis has recorded the look. */
  let read = $state(false);
  const shown = $derived(read ? found : undefined);
  let failure = $state.raw<Failure>();
  let locked = $state(false);

  // svelte-ignore state_referenced_locally
  cases.chosen = id;
  // svelte-ignore state_referenced_locally
  const deciding = new Deciding(cases, id);
  /** Why the earlier decisions are missing */
  let unread = $state("");
  onDestroy(() => {
    if (cases.chosen === id) cases.chosen = undefined;
  });

  async function load(quiet: boolean) {
    failure = undefined;
    try {
      await cases.read(desk, id, { signal, quiet });
    } catch (error) {
      if (signal.aborted) return;
      if (error instanceof Failure) failure = error;
      else if (error instanceof DOMException) locked = true;
      else throw error;
      return;
    }
    read = true;
    void history(true);
    if (!locked) return;
    // The button that had the focus is gone.
    locked = false;
    await tick();
    line?.focus();
  }
  void load(true);

  /** A case can be closed without that. */
  async function history(quiet: boolean) {
    unread = "";
    try {
      await deciding.load(desk, { signal, quiet });
    } catch (error) {
      if (signal.aborted) return;
      if (error instanceof Failure) unread = say(error);
      else if (error instanceof DOMException) unread = staff().locked;
      else throw error;
    }
  }

  const say = (error: Failure) =>
    isFailure(error, "missing", "denied")
      ? words.missing
      : explain(error, preferences.language);

  let busy = $state(false);
  /** What went wrong, next to whatever somebody has pressed */
  let trouble = $state.raw<{ at: string; text: string }>();
  let line = $state<HTMLElement>();
  /** Somebody corrects the reason and has not saved that yet. */
  let correcting = $state(false);
  /** Opened evidence leaves with the page. Another look is recorded again. */
  let kept = $state.raw<Record<string, Evidence>>({});

  const standing = $derived.by(() => {
    if (!shown) return "";
    if (shown.action_taken_at) {
      const by = shown.action_taken_by_account?.id;
      return words.closed(
        ago(shown.action_taken_at, now(), preferences.language),
        by === undefined ? by : by === HERE ? "colleague" : "you",
      );
    }
    if (!shown.assigned) return words.open;
    return shown.assigned_to_self ? words.yours : words.theirs;
  });
  const step = $derived<Step>(
    shown?.action_taken
      ? "reopen"
      : shown?.assigned
        ? "unassign"
        : "assign_to_self",
  );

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
      // Closing the login changes nothing.
      if (error instanceof Failure) text = say(error);
      else if (!(error instanceof DOMException)) throw error;
    } finally {
      busy = false;
    }
    if (!text) return;
    if (signal.aborted) return notices.show(text);
    // A colleague has closed the case, and the buttons are gone with it.
    const gone = at === "close" && !!shown?.action_taken;
    trouble = { at: gone ? "state" : at, text };
    if (gone) settle(null);
  }

  /** The state gets the focus, unless somebody has gone on in the meantime. */
  function settle(pressed: Element | null) {
    const { activeElement: active, body } = document;
    if (active === pressed || active === body || active?.matches("h1")) {
      line?.focus();
    }
  }

  /** Take, release or reopen the case. */
  const move = (step: Step) =>
    run("state", async () => {
      const pressed = document.activeElement;
      const done = await cases.step(desk, id, step);
      settle(pressed);
      if (done) return;
      if (!signal.aborted) void history(true);
      return words.newer;
    });

  /** What is still missing before a decision */
  function incomplete(): string | undefined {
    const { choice, excess, posts, reach } = deciding;
    // The next case would open and the correction would be gone.
    if (correcting) return words.unsaved;
    if (choice === "close") return;
    if (excess) return writing().tooLong(excess);
    if (
      aboutPosts(choice) &&
      !deciding.eligible(choice, kept).some((post) => posts.has(post))
    ) {
      return words.choosePost;
    }
    if (choice === "disable" && !reach) return words.chooseLogin;
    return;
  }

  /** Why a decision did not go on. `taken` is what counts already. */
  function stopped(taken: string, { newer, error }: Outcome): string {
    const tell = (why: string) =>
      taken ? words.partly(taken, why) : `${words.nothing} ${why}`;
    if (newer === "arrived") return words.arrived;
    if (newer) {
      return tell(newer === "reach" ? words.reachNewer : words.changed);
    }
    if (isFailure(error, "missing", "denied")) return tell(words.uncovered);
    // Closing the login changes nothing.
    if (error instanceof DOMException) return taken && tell(words.confirmFirst);
    if (!(error instanceof Failure)) throw error;
    const why = isFailure(error, "unreachable") ? words.unknown : say(error);
    return taken ? tell(why) : why;
  }

  /** Take the decision, close the case and go on with the next one. */
  const finish = () =>
    run("close", async () => {
      const missing = incomplete();
      if (missing) return missing;
      const pressed = document.activeElement;
      const { choice } = deciding;
      const { acct } = cases.get(id)!.target_account.account;
      let taken = "";
      const outcome = await deciding.take(desk, kept);
      const { made, newer, error, revision: from } = outcome;
      if (choice !== "close" && made) taken = words.taken[choice](acct, made);
      if (newer || error) return stopped(taken, outcome);
      let closed: boolean;
      try {
        // The queue can know of a newer change that nobody has seen here.
        closed = await cases.step(desk, id, "resolve", { from });
      } catch (error) {
        // The decision counts, whatever has become of the rest.
        if (!taken) throw error;
        if (error instanceof Failure) return words.partly(taken, say(error));
        if (!(error instanceof DOMException)) throw error;
        return words.partly(taken, words.confirmFirst);
      }
      if (!closed) {
        const text = taken ? words.partly(taken, words.newer) : words.newer;
        if (signal.aborted) return text;
        void history(true);
        settle(pressed);
        trouble = { at: "state", text };
        return;
      }
      const next = signal.aborted
        ? undefined
        : await cases
            .next(desk, id, { signal, quiet: true })
            .catch(() => undefined);
      // A step back leads to the queue and not through all closed cases.
      if (next && !signal.aborted) location.replace(caseAddress(next));
      else settle(pressed);
      const last =
        !next && !signal.aborted && cases.count && !cases.more("waiting");
      const text = last ? words.last : words.done;
      // Opening the case again would not take the decision back.
      if (taken) notices.show(`${taken} ${text}`);
      else notices.show(text, reopen);
    });

  /** The page and its question for a login can be gone by now. */
  async function reopen() {
    try {
      const done = await cases.step(desk, id, "reopen", { quiet: true });
      if (location.pathname !== caseAddress(id)) {
        location.replace(caseAddress(id));
      }
      notices.show(done ? words.reopened : words.newer);
    } catch (error) {
      if (error instanceof Failure) notices.show(say(error));
      else if (!(error instanceof DOMException)) throw error;
      // That page asks for the login.
      else location.replace(caseAddress(id));
    }
  }

  const look = (
    post: string,
    { currentTarget }: MouseEvent,
    original = false,
  ) =>
    run(post, async () => {
      const card = (currentTarget as Element).closest("article");
      try {
        const found = await cases.look(desk, id, post, { signal });
        kept = { ...kept, [post]: found };
      } catch (error) {
        if (isFailure(error, "missing", "denied")) return words.lost;
        throw error;
      }
      await tick();
      // The button is gone. Whoever has gone on keeps the focus.
      if (document.activeElement === document.body) {
        const opened = original ? card?.nextElementSibling : card;
        if (opened instanceof HTMLElement) opened.focus();
      }
      return undefined;
    });
</script>

{#snippet error(at: string)}
  {#if trouble?.at === at}
    <p class="error" role="alert">{trouble.text}</p>
  {/if}
{/snippet}

<p class="back"><a href={WAITING}>{words.queue}</a></p>
<Title
  text={found ? words.about(found.target_account.account.acct) : words.case}
/>
{#if shown}
  {const {
    account: person,
    suspended,
    silenced,
    sensitized,
  } = $derived(shown.target_account)}
  {const time = $derived(ago(shown.created_at, now(), preferences.language))}
  {const secret = $derived(
    shown.status_ids.some(
      (post) => !kept[post] && !shown.statuses.some(({ id }) => id === post),
    ),
  )}
  <div class="case">
    <div class="state">
      <p tabindex="-1" role="status" bind:this={line}>{standing}</p>
      {@render error("state")}
      <div>
        <Button aria-disabled={busy} onclick={() => move(step)}>
          {words.steps[step]}
        </Button>
      </div>
    </div>

    <div>
      <a class="person" href={personAddress(person.acct)}>
        <Avatar src={person.avatar_static} />
        <span>
          <bdi class="name">{nameOf(person)}</bdi>
          <bdi class="handle">@{person.acct}</bdi>
        </span>
      </a>
      {#if suspended}<p class="note">{words.suspended}</p>{/if}
      {#if silenced}<p class="note">{words.limited}</p>{/if}
      {#if sensitized}<p class="note">{words.covered}</p>{/if}
      {#if deciding.logins.some(({ frozen }) => frozen)}
        <p class="note">{words.frozenLogin}</p>
      {/if}
      <!-- Whoever can judge the profile can lift decisions there. -->
      {#if deciding.about}
        <p class="back">
          <a href={judgedAddress(shown.target_account.id)}>
            {judging().everything}
          </a>
        </p>
      {/if}
    </div>

    <section>
      <h2>{words.comment}</h2>
      <p class="quiet">
        {shown.account.id === HERE
          ? words.fromHere(time)
          : words.from(shown.account.domain ?? "", time)}
      </p>
      {#if shown.comment}
        <blockquote dir="auto">{shown.comment}</blockquote>
      {:else}
        <p>{words.noComment}</p>
      {/if}
      {#each shown.priority_signals as { reason } (reason)}
        <p class="note">{words.signals[reason] ?? reason}</p>
      {/each}
    </section>

    <Reason
      {desk}
      {cases}
      {shown}
      bind:correcting
      onstep={() => (trouble = undefined)}
    />

    <section>
      <h2>{words.reported}</h2>
      {#if secret}<p class="note">{words.recorded}</p>{/if}
      {#if shown.status_ids.length}
        <ol>
          {#each shown.status_ids as post, index (post)}
            {const status = $derived(
              shown.statuses.find(({ id }) => id === post),
            )}
            {const edited = $derived((status?.reblog ?? status)?.edited_at)}
            {const original = $derived(kept[post]?.evidence.boost_of_id)}
            <li data-id={post}>
              <Reported at={index + 1} {status} kept={kept[post]}>
                {#if deciding.removed(post)}
                  <p class="quiet">{words.removed}</p>
                {/if}
                {#if !kept[post] && (!status || (edited && Date.parse(edited) > Date.parse(shown.created_at)))}
                  {#if status}<p class="quiet">{words.edited}</p>{/if}
                  {@render error(post)}
                  <div>
                    <Button
                      aria-disabled={busy}
                      onclick={(event) => look(post, event)}
                    >
                      {status ? words.lookAtFirst : words.look}
                    </Button>
                  </div>
                {/if}
                {#if original && !kept[original]}
                  {@render error(original)}
                  <div>
                    <Button
                      aria-disabled={busy}
                      onclick={(event) => look(original, event, true)}
                    >
                      {words.lookAtOriginal}
                    </Button>
                  </div>
                {/if}
              </Reported>
              {#if original && kept[original]}
                <Reported
                  at={index + 1}
                  title={words.original}
                  kept={kept[original]}
                />
              {/if}
            </li>
          {/each}
        </ol>
      {:else}
        <p>{words.noPosts}</p>
      {/if}
    </section>

    <Earlier {deciding} {shown} {unread} onretry={() => history(false)} />

    {#if !shown.action_taken}
      <div class="decide">
        <Decide
          {desk}
          {deciding}
          {shown}
          {kept}
          {busy}
          barred={deciding.barred}
        />
        {@render error("close")}
        <div>
          <Button main aria-disabled={busy} onclick={finish}>
            {deciding.choice === "close"
              ? words.steps.resolve
              : words.take[deciding.choice](deciding.posts.size)}
          </Button>
        </div>
      </div>
    {/if}
  </div>
{:else if failure || read}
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
  .case,
  .state,
  .decide,
  section,
  ol {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  ol > li {
    display: grid;
    gap: var(--space-3);
  }

  .case {
    gap: var(--space-6);
    padding-block: var(--space-4);
  }

  .state p:first-child {
    font-weight: 600;
  }

  .back a {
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

  .handle,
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

  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  .decide {
    padding-block-start: var(--space-4);
    border-block-start: 1px solid var(--rule);
  }

  .error {
    color: var(--clay);
  }

  /* The queue itself stands next to the case. */
  @media (width >= 72rem) {
    :global(.beside) .back {
      display: none;
    }
  }
</style>

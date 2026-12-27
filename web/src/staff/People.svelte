<script lang="ts">
  import { untrack } from "svelte";
  import type { Judged, Subject } from "../api/cases.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { passOf } from "../api/pass.svelte.ts";
  import { find, FROM, type From, searchAddress } from "../api/people.ts";
  import type { Desk } from "../api/staff.ts";
  import Avatar from "../parts/Avatar.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { nameOf } from "../read/links.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { judgedAddress, PEOPLE } from "../shell/staff.ts";
  import { explain } from "../words/failures.ts";
  import { judging } from "../words/judging.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";
  import { peopleOf } from "./people.svelte.ts";

  /** Profiles that staff look for, the newest first */
  let { desk }: { desk: Desk } = $props();
  const { address, signal } = getPlace();
  const { store } = getApi();
  const people = peopleOf(store);
  const pass = passOf(store);
  const words = $derived(judging());
  const uid = $props.id();
  people.address = address;

  const given = new URL(address, location.origin).searchParams;
  const from = given.get("from") as From;
  const wanted = {
    words: given.get("q") ?? "",
    from: FROM.includes(from) ? from : "everywhere",
    server: given.get("server") ?? "",
    restricted: given.has("restricted"),
  };
  const next = $state({ ...wanted });
  let server = $state<HTMLInputElement>();
  let missing = $state(false);

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const query = new URLSearchParams();
    const q = next.words.trim();
    const host = next.server.trim();
    missing = next.from === "server" && !host;
    if (missing) return server?.focus();
    if (q) query.set("q", q);
    if (next.from !== "everywhere") query.set("from", next.from);
    if (next.from === "server") query.set("server", host);
    if (next.restricted) query.set("restricted", "1");
    location.assign(query.size ? `${PEOPLE}?${query}` : PEOPLE);
  }

  let rows = $state.raw<Subject[]>();
  let older = $state<string>();
  let failure = $state.raw<Failure>();
  let locked = $state(false);
  let busy = $state(false);

  /** Fedis records every page with the profiles on it. */
  async function load(path: string, quiet: boolean) {
    if (busy) return;
    busy = true;
    failure = undefined;
    try {
      const page = await desk.run((bearer) => find(bearer, path, { signal }), {
        signal,
        quiet,
      });
      rows = [...(older ? (rows ?? []) : []), ...page.rows];
      older = page.older;
      locked = false;
    } catch (error) {
      if (signal.aborted) return;
      if (error instanceof Failure) failure = error;
      else if (error instanceof DOMException) locked = true;
      else throw error;
    } finally {
      busy = false;
    }
  }
  const first = searchAddress(wanted, location.host);
  const again = (quiet: boolean) => void load(older ?? first, quiet);
  again(true);
  // Somebody has repeated the login for the profile next to the list.
  $effect(() => {
    if (locked && !rows && pass.bearer) untrack(() => again(true));
  });
  // The profile next to the list has been read later than the list.
  $effect(() => {
    const now = people.seen;
    if (!now) return;
    rows = untrack(() => rows)?.map((one) => (one.id === now.id ? now : one));
  });

  function facts(one: Subject & Partial<Judged>): string[] {
    const { facts } = words;
    const found = (
      ["suspended", "silenced", "sensitized", "disabled"] as const
    ).filter((name) => one[name]);
    // Only a profile that has been opened names its logins. Otherwise nothing
    // else is left if somebody is restricted without any of these.
    const frozen = one.logins
      ? one.logins.some(({ frozen }) => frozen)
      : wanted.restricted && !found.length;
    const all = found.map((name) => facts[name]);
    return frozen && !one.disabled ? [...all, facts.frozen] : all;
  }
  const say = (error: Failure) =>
    isFailure(error, "denied", "missing")
      ? words.denied
      : explain(error, preferences.language);
</script>

<form role="search" onsubmit={submit}>
  <Field label={words.search} hint={words.hint}>
    {#snippet control(attributes)}
      <input
        {...attributes}
        bind:value={next.words}
        type="search"
        maxlength="200"
        autocapitalize="none"
        autocomplete="off"
        spellcheck="false"
        enterkeyhint="search"
      />
    {/snippet}
  </Field>
  <Field label={words.from}>
    {#snippet control(attributes)}
      <select {...attributes} bind:value={next.from}>
        {#each FROM as one (one)}
          <option value={one}>{words.places[one]}</option>
        {/each}
      </select>
    {/snippet}
  </Field>
  {#if next.from === "server"}
    <Field
      label={words.server}
      error={missing ? words.chooseServer : undefined}
    >
      {#snippet control(attributes)}
        <input
          {...attributes}
          bind:this={server}
          bind:value={next.server}
          maxlength="255"
          autocapitalize="none"
          autocomplete="off"
          spellcheck="false"
          enterkeyhint="search"
        />
      {/snippet}
    </Field>
  {/if}
  <label>
    <input type="checkbox" bind:checked={next.restricted} />
    {words.restricted}
  </label>
  <div><Button main type="submit">{words.submit}</Button></div>
</form>

{#if rows}
  {#if rows.length}
    <ol>
      {#each rows as one (one.id)}
        {const { account } = $derived(one)}
        <li data-id={one.id} class={{ open: people.chosen === one.id }}>
          <article
            tabindex="-1"
            aria-labelledby="{uid}-{one.id}"
            aria-describedby="{uid}-{one.id}-facts"
          >
            <Avatar src={account.avatar_static} />
            <div>
              <h2 id="{uid}-{one.id}">
                <a
                  href={judgedAddress(one.id)}
                  data-open
                  aria-current={people.chosen === one.id ? "true" : undefined}
                >
                  <bdi>{nameOf(account)}</bdi>
                </a>
              </h2>
              <p class="quiet"><bdi>@{account.acct}</bdi></p>
              <p id="{uid}-{one.id}-facts" class="facts">
                {#each facts(one) as fact (fact)}<span>{fact}</span>{/each}
              </p>
            </div>
          </article>
        </li>
      {/each}
    </ol>
  {:else}
    <p class="quiet" role="status">{words.none}</p>
  {/if}
{/if}
{#if failure}
  <Empty text={say(failure)}>
    <Button onclick={() => again(true)}>{shell().retry}</Button>
  </Empty>
{:else if locked}
  <Empty text={rows ? words.ended : staff().locked}>
    <Button main onclick={() => again(false)}>{staff().confirm}</Button>
  </Empty>
{:else if !rows}
  <Loading />
{:else if older}
  <div class="more">
    <Button aria-disabled={busy} onclick={() => again(true)}>
      {words.more}
    </Button>
  </div>
{/if}

<style>
  form {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(16rem, 100%), 1fr));
    gap: var(--space-4);
    align-items: start;
    padding-block: var(--space-4);
  }

  form > div,
  label {
    grid-column: 1 / -1;
  }

  label {
    display: flex;
    gap: var(--space-3);
    align-items: center;
    min-block-size: 2.75rem;
  }

  label > input {
    flex: none;
    inline-size: 1.5rem;
    block-size: 1.5rem;
    margin: 0;
    accent-color: var(--pine);
  }

  ol {
    margin: 0;
    padding: 0;
    border-block-start: 1px solid var(--rule);
    list-style: none;
  }

  li {
    border-block-end: 1px solid var(--rule);
  }

  article {
    position: relative;
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: var(--space-3);
    align-items: center;
    padding: var(--space-3);
    overflow-wrap: anywhere;
  }

  .open > article {
    padding-inline-start: calc(var(--space-3) - 3px);
    background: var(--sheet);
    border-inline-start: 3px solid var(--pine);
  }

  h2 {
    font-size: inherit;
    line-height: inherit;
  }

  h2 a {
    color: inherit;
    text-decoration: none;
  }

  /* The whole row is a target for a finger. */
  h2 a::after {
    position: absolute;
    inset: 0;
    content: "";
  }

  article:hover h2 a {
    text-decoration: underline;
  }

  .quiet {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
    font-size: var(--text-hint);
  }

  .facts > span {
    padding-inline-start: var(--space-2);
    border-inline-start: 3px solid var(--resin);
  }

  .more {
    padding-block: var(--space-4);
  }
</style>

<script lang="ts">
  import { PATH, read, type Event } from "../api/audit.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import type { Answer } from "../api/send.ts";
  import type { Desk } from "../api/staff.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import {
    caseAddress,
    judgedAddress,
    LOG,
    queueParts,
    staffPlaces,
  } from "../shell/staff.ts";
  import { audit, sentence } from "../words/audit.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";

  let { desk }: { desk: Desk } = $props();
  const { address, signal } = getPlace();
  const api = getApi();
  const account = $derived(api.session?.acting?.account);
  const canOpenCases = $derived(queueParts(account).includes("cases"));
  const canOpenPeople = $derived(
    staffPlaces(account).some(({ name }) => name === "people"),
  );
  const words = $derived(audit());
  const date = $derived(
    new Intl.DateTimeFormat(preferences.language, {
      dateStyle: "medium",
      timeStyle: "medium",
      timeZone: "UTC",
    }),
  );

  const given = new URL(address, location.origin).searchParams;
  const filters = $state({
    target_user_id: given.get("target_user_id") ?? "",
    actor_user_id: given.get("actor_user_id") ?? "",
    action: given.get("action") ?? "",
    from: given.get("from") ?? "",
    to: given.get("to") ?? "",
  });
  const first = new URLSearchParams(given);
  first.delete("max_id");
  first.delete("min_id");
  const logAddress = (query: URLSearchParams) =>
    query.size ? `${LOG}?${query}` : LOG;
  const latest = logAddress(first);
  if (!given.has("limit")) given.set("limit", "40");

  let page = $state.raw<Answer<Event[]>>();
  let failure = $state.raw<Failure>();
  let locked = $state(false);
  let busy = $state(false);
  let badDates = $state(false);

  async function load(quiet: boolean) {
    if (busy) return;
    busy = true;
    failure = undefined;
    page = undefined;
    try {
      page = await desk.run((bearer) => read(bearer, given, { signal }), {
        signal,
        quiet,
      });
      locked = false;
    } catch (error) {
      if (signal.aborted) return;
      locked = error instanceof DOMException;
      if (error instanceof Failure) failure = error;
      else if (!locked) throw error;
    } finally {
      busy = false;
    }
  }
  void load(true);

  function submit(event: SubmitEvent) {
    event.preventDefault();
    badDates = !!filters.from && !!filters.to && filters.from >= filters.to;
    if (badDates) return;
    const query = new URLSearchParams(
      Object.entries(filters).filter(([, value]) => value),
    );
    const path = logAddress(query);
    if (path === address) void load(false);
    else location.assign(path);
  }

  function neighbor(path: string | undefined) {
    return path?.startsWith(`${PATH}?`)
      ? `${LOG}${path.slice(PATH.length)}`
      : undefined;
  }

  const older = $derived(neighbor(page?.older));
  const newer = $derived(neighbor(page?.newer));
</script>

{#if !locked}
  <p>{words.recorded}</p>
  <form role="search" aria-label={words.search} onsubmit={submit}>
    <Field label={words.subject}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          bind:value={filters.target_user_id}
          inputmode="numeric"
          pattern={"[1-9][0-9]{0,18}"}
          maxlength="19"
        />
      {/snippet}
    </Field>
    <Field label={words.actor}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          bind:value={filters.actor_user_id}
          inputmode="numeric"
          pattern={"[1-9][0-9]{0,18}"}
          maxlength="19"
        />
      {/snippet}
    </Field>
    <Field label={words.action}>
      {#snippet control(attributes)}
        <select {...attributes} bind:value={filters.action}>
          <option value="">{words.any}</option>
          {#each Object.entries(words.actions) as [action, [label]] (action)}
            <option value={action}>{label}</option>
          {/each}
        </select>
      {/snippet}
    </Field>
    <Field label={words.from}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          bind:value={filters.from}
          type="date"
          min="0001-01-01"
          max="9999-12-31"
        />
      {/snippet}
    </Field>
    <Field label={words.before} error={badDates ? words.dates : undefined}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          bind:value={filters.to}
          type="date"
          min="0001-01-01"
          max="9999-12-31"
        />
      {/snippet}
    </Field>
    <Button main type="submit" disabled={busy}>{words.search}</Button>
  </form>
{/if}

{#if busy}
  <Loading />
{:else if locked}
  <Empty text={staff().locked}>
    <Button main onclick={() => load(false)}>{staff().confirm}</Button>
  </Empty>
{:else if failure}
  <p role="alert">
    {isFailure(failure, "denied")
      ? staff().denied
      : explain(failure, preferences.language)}
  </p>
  {#if !isFailure(failure, "denied")}
    <Button onclick={() => load(false)}>{shell().retry}</Button>
  {/if}
{:else if page}
  {#if page.body.length}
    <ul>
      {#each page.body as entry (entry.id)}
        <li>
          <p>{sentence(entry, words)}</p>
          <p class="context">
            <time datetime={entry.created_at}>
              {date.format(new Date(entry.created_at))} UTC
            </time>
            {#if entry.case_id}
              {#if entry.case_exists && canOpenCases}
                <a href={caseAddress(entry.case_id)}>
                  {words.case(entry.case_id)}
                </a>
              {:else}
                <span>{words.case(entry.case_id)}</span>
              {/if}
            {/if}
            {#if entry.account_id}
              {#if entry.account_exists && canOpenPeople}
                <a href={judgedAddress(entry.account_id)}>
                  {words.profile(entry.account_id)}
                </a>
              {:else}
                <span>{words.profile(entry.account_id)}</span>
              {/if}
            {/if}
          </p>
        </li>
      {/each}
    </ul>
  {:else}
    <Empty text={words.empty} />
  {/if}
  {#if newer || older || latest !== address}
    <nav aria-label={words.pages}>
      {#if latest !== address}<a href={latest}>{words.latest}</a>{/if}
      {#if newer}<a href={newer} rel="prev">{words.newer}</a>{/if}
      {#if older}<a href={older} rel="next">{words.older}</a>{/if}
    </nav>
  {/if}
{/if}

<style>
  form {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 12rem), 1fr));
    gap: var(--space-3);
    align-items: end;
    margin-block: var(--space-4);
  }

  form > :global(button) {
    justify-self: start;
  }

  ul {
    padding: 0;
    border-block-start: 1px solid var(--rule);
    list-style: none;
  }

  li {
    display: grid;
    gap: var(--space-1);
    padding-block: var(--space-3);
    border-block-end: 1px solid var(--rule);
    overflow-wrap: anywhere;
  }

  .context,
  nav {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-1) var(--space-3);
  }

  .context {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  nav {
    margin-block: var(--space-3);
  }
</style>

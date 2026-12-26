<script lang="ts">
  import { SvelteSet } from "svelte/reactivity";
  import type { Account } from "../api/entities.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { latest } from "../api/latest.ts";
  import {
    deleteList,
    isOnList,
    type List,
    list as readList,
    listPosts,
    membersPath,
    putOnList,
  } from "../api/lists.ts";
  import { peoplePage, relationships } from "../api/reading.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Parts from "../parts/Parts.svelte";
  import { entries } from "../shell/entries.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { lists as words } from "../words/lists.ts";
  import type { Kind } from "./feed.svelte.ts";
  import FindFollowed from "./FindFollowed.svelte";
  import { listAddress } from "./links.ts";
  import ListSettings from "./ListSettings.svelte";
  import Person from "./Person.svelte";
  import Posts from "./Posts.svelte";

  /** The posts of a list, or the people on it */
  const api = getApi();
  const { store } = api;
  const live = getLive();
  const place = getPlace();
  const { address, params, signal } = place;
  const id = params["id"]!;
  const profile = api.session!.acting!.account.acct;
  const people = address.split("?")[0]!.endsWith("/members");

  let list = $state.raw<List>();
  let gone = $state(false);
  let asking = $state<"change" | "delete">();
  const refusal = $derived(
    api.allows("manage_follows")
      ? undefined
      : explain(new Failure("denied"), preferences.language, { profile }),
  );

  const reading = latest();
  async function read() {
    const current = reading();
    try {
      const found = await readList(api, id, { signal });
      if (!current()) return;
      list = found;
      gone = false;
      // Fedis would end the connection for a list that is gone.
      if (!people) live?.hear(id, signal);
    } catch (error) {
      if (isFailure(error, "missing") && current() && !gone) {
        gone = true;
        // These stay in their place otherwise.
        if (people) place.keeper?.reload?.().catch(() => {});
      }
      throw error;
    }
  }
  // The posts or people say if this fails.
  read().catch(() => {});
  live?.follow({ refresh: read }, signal);

  async function remove() {
    try {
      await deleteList(api, id);
    } catch (error) {
      // An answer can get lost after the change.
      await read().catch(() => {});
      if (!gone) return notices.fail(error, { profile });
    }
    live?.related();
    if (!signal.aborted) location.replace(entries.lists);
  }

  /** Whom this page knows to be on the list or has taken off it */
  const members = new SvelteSet<string>();
  const busy = new SvelteSet<string>();
  /** Grows with each command and each answer to one */
  let steps = 0;
  const kind: Kind = {
    async page(api, path, options) {
      const page = await peoplePage(api, path, options);
      page.ids.forEach((one) => members.add(one));
      return page;
    },
    existing: ({ store }, ids) => ids.filter((one) => store.account(one)),
    keep: (people) => ({ people }),
    review: relationships,
  };

  /** Somebody can stand on a page of the list that nobody has loaded. */
  async function recognize(found: Account[]) {
    for (let before = -1; before !== steps;) {
      before = steps;
      const answers = await Promise.all(
        found.map((one) => isOnList(api, id, one.id, { signal })),
      );
      // Somebody was added or taken off meanwhile, so ask again.
      if (before !== steps) continue;
      found.forEach((one, n) => members[answers[n] ? "add" : "delete"](one.id));
    }
  }

  async function put(person: Account, on: boolean, found = false) {
    if (refusal) return notices.show(refusal);
    if (busy.has(person.id)) return;
    busy.add(person.id);
    steps++;
    try {
      await putOnList(api, id, person.id, on);
      members[on ? "add" : "delete"](person.id);
      const { title = "" } = list ?? {};
      notices.show(
        words()[on ? "added" : "takenOff"](person.acct, title),
        () => void put(person, !on, found),
      );
      // Whoever was found stands in the list below as well.
      if (found) place.keeper?.reload?.().catch(() => {});
      live?.related();
    } catch (error) {
      if (isFailure(error, "refused")) {
        notices.show(words().follow(person.acct));
      } else if (isFailure(error, "missing")) {
        read().catch(() => {});
      } else {
        notices.fail(error, { profile });
      }
    } finally {
      busy.delete(person.id);
      steps++;
    }
  }
</script>

{#snippet head()}
  <header>
    <Title text={list?.title ?? words().list} />
    {#if !gone}
      <Parts
        label={words().parts}
        links={[
          {
            href: listAddress(id),
            text: words().posts,
            current: !people,
          },
          {
            href: `${listAddress(id)}/members`,
            text: words().people,
            current: people,
          },
        ]}
      />
    {/if}
    {#if list && !gone}
      <p>
        {[
          words().shows[list.replies_policy],
          ...(list.exclusive ? [words().away] : []),
        ].join(" · ")}
      </p>
      <div>
        {#each ["change", "delete"] as const as step (step)}
          <Button
            aria-disabled={!!refusal}
            title={refusal}
            onclick={() => (refusal ? notices.show(refusal) : (asking = step))}
          >
            {step === "change" ? words().change : words().remove}
          </Button>
        {/each}
      </div>
    {/if}
  </header>
{/snippet}

{#snippet missing()}
  <Empty text={words().gone}>
    <a href={entries.lists}>{words().all}</a>
  </Empty>
{/snippet}

{#snippet membership(person: Account, found: boolean)}
  {const on = $derived(members.has(person.id))}
  <Person account={person}>
    {#snippet children(describedby)}
      <div class="step">
        <Button
          main={!on}
          aria-disabled={busy.has(person.id) || !!refusal}
          aria-describedby={describedby}
          title={refusal}
          onclick={() => put(person, !on, found)}
        >
          {on ? words().takeOff : words().add}
        </Button>
      </div>
    {/snippet}
  </Person>
{/snippet}

{#if people}
  {@render head()}
  {#if list && !gone && !refusal}
    <FindFollowed prepare={recognize}>
      {#snippet row(person: Account)}{@render membership(
          person,
          true,
        )}{/snippet}
    </FindFollowed>
  {/if}
  <!-- Whoever is taken off stays in place, so the same button helps. -->
  <Posts
    first={(api, options) => kind.page(api, membersPath(id), options)}
    {kind}
    fixed
    {missing}
  >
    {#snippet row(one: string)}
      {const person = $derived(store.account(one))}
      {#if person}{@render membership(person, false)}{/if}
    {/snippet}
    {#snippet empty()}<Empty text={words().nobody} />{/snippet}
    {#snippet end()}<p class="end">{words().end}</p>{/snippet}
  </Posts>
{:else}
  <Posts first={listPosts(id)} live="published" of={id} {missing}>
    {@render head()}
    {#snippet empty()}
      <Empty text={words().noPosts}>
        <a href="{listAddress(id)}/members">{words().people}</a>
      </Empty>
    {/snippet}
  </Posts>
{/if}

{#if asking === "change"}
  <ListSettings
    {list}
    onsave={(saved) => {
      reading()();
      list = saved;
    }}
    onclose={() => (asking = undefined)}
  />
{:else if asking && list}
  <Ask
    title={words().question.title(list.title)}
    text={words().question[list.exclusive ? "textExclusive" : "text"]}
    yes={words().remove}
    onyes={remove}
    onclose={() => (asking = undefined)}
  />
{/if}

<style>
  header {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    padding-block-end: var(--space-4);
    overflow-wrap: anywhere;
  }

  header div {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .step {
    margin-inline-start: calc(2.75rem + var(--space-3));
  }

  .end {
    padding-block: var(--space-4);
  }
</style>

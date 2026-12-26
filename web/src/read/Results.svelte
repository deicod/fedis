<script lang="ts">
  import { type Found, KINDS } from "../api/finding.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { latest } from "../api/latest.ts";
  import { relationships } from "../api/reading.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { scroller } from "../shell/moving.ts";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { search as words } from "../words/search.ts";
  import { shell } from "../words/shell.ts";
  import { POSTS } from "./feed.svelte.ts";
  import { resultsAddress } from "./links.ts";
  import Result from "./Result.svelte";
  import { find, target } from "./target.ts";

  /** The best results of every kind. Whatever the text names opens at once. */
  let { q }: { q: string } = $props();
  /** Show this many of each kind and ask for one more. */
  const SHOWN = 5;

  const api = getApi();
  const { store } = api;
  const place = getPlace();
  const member = !!api.session?.acting;
  const aim = $derived(target(q, location));

  let found = $state.raw<Found>();
  let failure = $state.raw<unknown>();
  let frame = $state<HTMLElement>();
  store.hold(
    () => ({ posts: found?.statuses ?? [], people: found?.accounts ?? [] }),
    place.signal,
  );
  const exists = {
    accounts: (id: string) => !!store.account(id),
    hashtags: () => true,
    statuses: (id: string) => !!store.post(id),
  };
  const groups = $derived(
    KINDS.map((kind) => {
      const ids = found?.[kind].filter(exists[kind]) ?? [];
      return { kind, ids: ids.slice(0, SHOWN), more: ids.length > SHOWN };
    }).filter(({ ids }) => ids.length),
  );

  const asking = latest();
  async function ask() {
    const newest = asking();
    failure = undefined;
    try {
      const { signal } = place;
      const answer = await find(api, q, aim, SHOWN + 1, { signal });
      if (!newest()) return;
      found = answer.found;
      // It opens next to this page or on top of it. A reload keeps it there, so
      // this page must not open it again.
      const here = location.pathname + location.search;
      if (answer.page && here === place.address) {
        location.replace(answer.page);
      }
    } catch (error) {
      if (!place.signal.aborted && newest()) failure = error;
    }
  }
  // Another search is another page. An effect would repeat it with each session.
  void ask();

  /** What was found stays, unless it is gone or out of sight. Events can get lost. */
  async function review() {
    const { accounts = [], statuses = [] } = found ?? {};
    const options = { signal: place.signal };
    await Promise.all([
      POSTS.review!(api, statuses.filter(exists.statuses), options),
      accounts.length && relationships(api, accounts, options),
    ]);
  }
  getLive()?.follow({ refresh: review, steady: true }, place.signal);

  let y = 0;
  place.keeper = {
    save() {
      if (frame?.checkVisibility()) y = scroller(frame).scrollTop;
    },
    restore() {
      if (frame) scroller(frame).scrollTop = y;
    },
    restart: () => void ask(),
  };
</script>

<div bind:this={frame}>
  {#if failure}
    {#if isFailure(failure, "refused")}
      <Empty text={words().refused} />
    {:else}
      <Empty
        text={explain(
          failure instanceof Failure ? failure : new Failure("unreachable"),
          preferences.language,
        )}
      >
        <Button onclick={ask}>{shell().retry}</Button>
      </Empty>
    {/if}
  {:else if !found}
    <Loading />
  {:else}
    {#each groups as { kind, ids, more } (kind)}
      <section aria-labelledby="results-{kind}">
        <h2 id="results-{kind}">{words()[kind]}</h2>
        <ol>
          {#each ids as id (id)}
            <li data-id={id}><Result {kind} {id} /></li>
          {/each}
        </ol>
        {#if more}
          <a class="more" href={resultsAddress(q, kind)}>
            {words().all[kind]}
          </a>
        {/if}
      </section>
    {:else}
      <Empty text={member && aim ? words().unknown(q) : words().none(q)} />
    {/each}
  {/if}
</div>

<style>
  section {
    padding-block-start: var(--space-6);
  }

  h2 {
    font-size: 1.125rem;
  }

  ol {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    padding-block: var(--space-4);
    border-block-end: 1px solid var(--rule);
  }

  .more {
    display: grid;
    align-items: center;
    inline-size: fit-content;
    min-block-size: 2.75rem;
  }
</style>

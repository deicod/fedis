<script lang="ts">
  import { Failure } from "../api/failure.ts";
  import { latest } from "../api/latest.ts";
  import { type List, lists as readLists } from "../api/lists.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { lists as words } from "../words/lists.ts";
  import { shell } from "../words/shell.ts";
  import { listAddress } from "./links.ts";
  import ListSettings from "./ListSettings.svelte";

  /** All lists of the acting profile */
  const api = getApi();
  const { signal } = getPlace();
  const profile = api.session!.acting!.account.acct;
  const refusal = $derived(
    api.allows("manage_follows")
      ? undefined
      : explain(new Failure("denied"), preferences.language, { profile }),
  );

  let all = $state.raw<List[]>();
  let failure = $state.raw<unknown>();
  let creating = $state(false);
  const reading = latest();
  async function read() {
    const current = reading();
    const found = await readLists(api, undefined, { signal });
    if (!current()) return;
    all = found;
    failure = undefined;
  }
  function load() {
    failure = undefined;
    read().catch((error) => (failure = error));
  }
  load();
  getLive()?.follow({ refresh: read }, signal);
</script>

<Title text={shell().lists} />
<p>{words().about}</p>
<Button
  main
  aria-disabled={!!refusal}
  title={refusal}
  onclick={() => refusal || (creating = true)}
>
  {words().create}
</Button>
{#if refusal}<p>{refusal}</p>{/if}
{#if all?.length}
  <ul>
    {#each all as list (list.id)}
      <li>
        <a href={listAddress(list.id)}><bdi>{list.title}</bdi></a>
        {#if list.exclusive}<span>{words().away}</span>{/if}
      </li>
    {/each}
  </ul>
{:else if all}
  <Empty text={words().none} />
{:else if failure}
  <Empty
    text={explain(
      failure instanceof Failure ? failure : new Failure("unreachable"),
      preferences.language,
    )}
  >
    <Button onclick={load}>{shell().retry}</Button>
  </Empty>
{:else}
  <Loading />
{/if}
{#if creating}
  <!-- An empty list has nothing to read, so its people come first. -->
  <ListSettings
    onsave={({ id }) => location.assign(`${listAddress(id)}/members`)}
    onclose={() => {
      creating = false;
      // Without an answer nobody knows whether the list exists.
      read().catch(() => {});
    }}
  />
{/if}

<style>
  p {
    max-inline-size: var(--measure);
    padding-block: var(--space-3);
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  ul {
    margin: var(--space-4) 0 0;
    padding: 0;
    border-block-start: 1px solid var(--rule);
    list-style: none;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
    align-items: center;
    border-block-end: 1px solid var(--rule);
    overflow-wrap: anywhere;
  }

  a {
    display: flex;
    flex: 1;
    align-items: center;
    min-inline-size: min(12rem, 100%);
    min-block-size: 2.75rem;
    color: inherit;
    font-weight: 600;
    text-decoration: none;
  }

  a:hover {
    text-decoration: underline;
  }

  span {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

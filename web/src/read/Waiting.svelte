<script lang="ts">
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import { requests as words } from "../words/requests.ts";
  import Request from "./Request.svelte";
  import { Requests } from "./requests.svelte.ts";

  /** The page with all requests */
  let { href }: { href: string } = $props();
  const uid = $props.id();
  const api = getApi();
  const { signal } = getPlace();

  /** Show this many above the inbox. One more tells whether there are others. */
  const SHOWN = 3;
  const requests = new Requests(api, SHOWN + 1);
  let ids = $state.raw<string[]>([]);
  api.store.hold(() => requests.keep(ids), signal);
  const open = $derived(requests.existing(api, ids));

  async function load() {
    ({ ids } = await requests.first(api, { signal }));
  }
  // Nobody asked for this. If it fails, the next look makes up for it.
  const look = () => void load().catch(() => {});
  look();
  getLive()?.follow({ refresh: load }, signal);
</script>

{#if open.length}
  <section aria-labelledby={uid}>
    <p id={uid}>{words().waiting}</p>
    <ul>
      {#each open.slice(0, SHOWN) as id (id)}
        <li data-id={id}>
          <Request {requests} request={requests.get(id)!} onchange={look} />
        </li>
      {/each}
    </ul>
    {#if open.length > SHOWN}<a {href}>{words().every}</a>{/if}
  </section>
{/if}

<style>
  section {
    display: grid;
    gap: var(--space-3);
    margin-block-start: var(--space-4);
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--rule);
    border-radius: var(--round-control);
  }

  p {
    font-weight: 600;
  }

  ul {
    display: grid;
    gap: var(--space-4);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li + li {
    padding-block-start: var(--space-4);
    border-block-start: 1px solid var(--rule);
  }

  a {
    display: grid;
    align-items: center;
    justify-self: start;
    min-block-size: 2.75rem;
  }
</style>

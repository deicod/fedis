<script lang="ts">
  import { Asking } from "../account/access.svelte.ts";
  import Confirm from "../account/Confirm.svelte";
  import { Desk } from "../api/staff.ts";
  import Empty from "../parts/Empty.svelte";
  import Parts from "../parts/Parts.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { CLOSED, staffPlaces } from "../shell/staff.ts";
  import Title from "../shell/Title.svelte";
  import { staff as words } from "../words/staff.ts";
  import Case from "./Case.svelte";
  import { casesOf } from "./cases.svelte.ts";
  import Instance from "./Instance.svelte";
  import Queue from "./Queue.svelte";

  /** The frame around every place for staff, with the login that they need */
  const api = getApi();
  const { address, params } = getPlace();
  const path = address.split("?")[0]!;
  const { acct: profile } = api.session!.acting!.account;
  const places = $derived(staffPlaces(api.session?.acting?.account));
  // Whoever loses a right keeps the text on screen. Saving tells why it fails.
  const before = staffPlaces(api.session!.acting!.account);
  const queue = before.find(({ name }) => name === "queue");
  const chosen =
    path === "/admin" ? before[0] : before.find(({ href }) => href === path);
  const cases = casesOf(api.store);

  const asking = new Asking();
  const desk = new Desk(api, () => asking.ask(false));
</script>

{#if params["id"] && queue}
  <Case {desk} id={params["id"]} />
{:else}
  <Title text={words().title} />
  {#if chosen}
    <Parts
      label={words().places}
      links={places.map(({ name, href }) => ({
        href,
        text:
          name === "queue" && Number.parseInt(cases.count ?? "0")
            ? `${words().names.queue} ${cases.count}`
            : words().names[name],
        current: name === chosen.name,
      }))}
    />
    {#if chosen.name === "queue"}
      <Queue {desk} closed={address === CLOSED} />
    {:else}
      <Instance {desk} />
    {/if}
  {:else}
    <Empty text={words().none(profile)} />
  {/if}
{/if}
{#if asking.open}
  <Confirm
    access={{ read: (options) => desk.enter(options) }}
    why={words().why}
    stranger={words().stranger(profile)}
    onclose={asking.close}
  />
{/if}

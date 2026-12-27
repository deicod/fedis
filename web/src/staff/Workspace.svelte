<script lang="ts">
  import { Asking } from "../account/access.svelte.ts";
  import Confirm from "../account/Confirm.svelte";
  import { Failure } from "../api/failure.ts";
  import { Desk } from "../api/staff.ts";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import Parts from "../parts/Parts.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { appealAddress, CLOSED, staffPlaces } from "../shell/staff.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { staff as words } from "../words/staff.ts";
  import Appeal from "./Appeal.svelte";
  import { appealsOf, waiting } from "./appeals.svelte.ts";
  import Case from "./Case.svelte";
  import { casesOf } from "./cases.svelte.ts";
  import People from "./People.svelte";
  import Person from "./Person.svelte";
  import Queue from "./Queue.svelte";

  /** The frame around every place for staff, with the login that they need */
  const api = getApi();
  const { address, params } = getPlace();
  const path = address.split("?")[0]!;
  const { acct: profile } = api.session!.acting!.account;
  const places = $derived(staffPlaces(api.session?.acting?.account));
  // Whoever loses a right keeps the text on screen. Saving tells why it fails.
  const before = staffPlaces(api.session!.acting!.account);
  const { id } = params;
  const appeal = !!id && path === appealAddress(id);
  /** The place that one case, one appeal or one profile belongs to */
  const around = before.find(({ name, href }) =>
    appeal ? name === "queue" : path.startsWith(`${href}/`),
  )?.name;
  const chosen =
    path === "/admin" ? before[0] : before.find(({ href }) => href === path);
  const cases = casesOf(api.store);
  const appeals = appealsOf(api.store);
  const count = $derived(waiting(cases, appeals));

  const asking = new Asking();
  const desk = new Desk(api, () => asking.ask(false));
  const loadPage = {
    servers: () => import("./Servers.svelte"),
    instance: () => import("./Instance.svelte"),
    log: () => import("./Log.svelte"),
  };
</script>

{#if id && around && appeal}
  <Appeal {desk} {id} />
{:else if id && around === "queue"}
  <Case {desk} {id} />
{:else if id && around === "people"}
  <Person {desk} {id} />
{:else}
  <Title text={words().title} />
  {#if chosen}
    <Parts
      label={words().places}
      links={places.map(({ name, href }) => ({
        href,
        text:
          name === "queue" && Number.parseInt(count ?? "0")
            ? `${words().names.queue} ${count}`
            : words().names[name],
        current: name === chosen.name,
      }))}
    />
    {#if chosen.name === "queue"}
      <Queue {desk} closed={address === CLOSED} />
    {:else if chosen.name === "people"}
      <People {desk} />
    {:else}
      {#await loadPage[chosen.name]()}
        <Loading />
      {:then { default: StaffPage }}
        <StaffPage {desk} />
      {:catch}
        <Empty
          text={explain(new Failure("unreachable"), preferences.language)}
        />
      {/await}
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

<script lang="ts">
  import { Asking } from "../account/access.svelte.ts";
  import Confirm from "../account/Confirm.svelte";
  import { Desk } from "../api/staff.ts";
  import Empty from "../parts/Empty.svelte";
  import Parts from "../parts/Parts.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { staffPlaces } from "../shell/staff.ts";
  import Title from "../shell/Title.svelte";
  import { staff as words } from "../words/staff.ts";
  import Instance from "./Instance.svelte";

  /** The frame around every place for staff, with the login that they need */
  const api = getApi();
  const path = getPlace().address.split("?")[0]!;
  const { acct: profile } = api.session!.acting!.account;
  const places = $derived(staffPlaces(api.session?.acting?.account));
  // Whoever loses a right keeps the text on screen. Saving tells why it fails.
  const before = staffPlaces(api.session!.acting!.account);
  const chosen =
    path === "/admin" ? before[0] : before.find(({ href }) => href === path);

  const asking = new Asking();
  const desk = new Desk(api, () => asking.ask(false));
</script>

<Title text={words().title} />
{#if chosen}
  <Parts
    label={words().places}
    links={places.map(({ name, href }) => ({
      href,
      text: words().names[name],
      current: name === chosen.name,
    }))}
  />
  <Instance {desk} />
{:else}
  <Empty text={words().none(profile)} />
{/if}
{#if asking.open}
  <Confirm
    access={{ read: (options) => desk.enter(options) }}
    why={words().why}
    stranger={words().stranger(profile)}
    onclose={asking.close}
  />
{/if}

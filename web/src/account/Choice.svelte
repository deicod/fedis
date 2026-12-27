<script lang="ts">
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import { act, signOut } from "../shell/acting.ts";
  import { APPEAL } from "../shell/entries.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import LeftBehind from "../write/LeftBehind.svelte";
  import { Access, Asking } from "./access.svelte.ts";
  import Confirm from "./Confirm.svelte";
  import { nearby } from "./nearby.ts";
  import Offers from "./Offers.svelte";
  import { Team } from "./team.svelte.ts";

  const api = getApi();
  const place = getPlace();
  const words = $derived(signingIn());
  const profiles = $derived(api.session?.profiles ?? []);
  const asking = new Asking();
  const access = new Access(asking.ask);
  const team = new Team(api, access);
  const open = ({ currentTarget }: MouseEvent) =>
    void nearby(currentTarget as Element, () =>
      team
        .open({ signal: place.signal })
        .catch((error: unknown) => notices.fail(error)),
    );
</script>

<Title text={words.choose} />
{#if profiles.length > 0}
  <p>
    {api.reason ? explain(api.reason, preferences.language) : words.chooseText}
  </p>
  <ul>
    {#each profiles as profile (profile.membership)}
      <li>
        <Button onclick={() => act(api, profile)}>
          <bdi>@{profile.account.acct}</bdi>
          <span>
            {#if profile.account.display_name}
              <bdi>{profile.account.display_name}</bdi> ·
            {/if}
            {words.roles[profile.role]}
          </span>
        </Button>
      </li>
    {/each}
  </ul>
{:else}
  <Empty text={words.none}>
    <Button onclick={() => signOut(api)}>{shell().signOut}</Button>
  </Empty>
  <p><a href={APPEAL}>{words.decided}</a></p>
  <Offers {team} onopen={open} />
{/if}
<LeftBehind />
{#if asking.open}
  <Confirm {access} passkey={asking.open.passkey} onclose={asking.close} />
{/if}

<style>
  p,
  span {
    color: var(--quiet);
  }

  p {
    padding-block: var(--space-4);
  }

  ul {
    display: grid;
    gap: var(--space-3);
    max-inline-size: 26rem;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: grid;
    overflow-wrap: anywhere;
  }

  li > :global(button) {
    padding: var(--space-3) var(--space-4);
    text-align: start;
  }

  span {
    display: block;
    font-size: var(--text-hint);
    font-weight: 400;
  }
</style>

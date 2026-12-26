<script lang="ts">
  import { Failure, isFailure } from "../api/failure.ts";
  import type { Member } from "../api/team.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { rights } from "../words/rights.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { team as words } from "../words/team.ts";
  import { exact } from "../words/time.ts";
  import Abilities from "./Abilities.svelte";
  import { Access, Asking } from "./access.svelte.ts";
  import Change, { type About } from "./Change.svelte";
  import Confirm from "./Confirm.svelte";
  import { nearby } from "./nearby.ts";
  import Offers from "./Offers.svelte";
  import {
    ABILITIES,
    abilities,
    meaning,
    type Permission,
    PERMISSIONS,
  } from "./rights.ts";
  import { Team } from "./team.svelte.ts";

  /** Everybody sees their own rights and invitations, owners the whole team. */
  const api = getApi();
  const { signal } = getPlace();
  const asking = new Asking();
  const access = new Access(asking.ask);
  const team = new Team(api, access);
  const profile = api.mine!.account.acct;
  const mine = $derived(api.mine!);
  const can = $derived(abilities(mine));

  let ready = $state(false);
  let failure = $state.raw<Failure>();
  let about = $state.raw<About>();

  async function load() {
    failure = undefined;
    try {
      await team.read({ signal });
      ready = true;
    } catch (error) {
      if (signal.aborted) return;
      if (!(error instanceof Failure)) throw error;
      failure = error;
    }
  }
  void load();
  // Somebody can accept, or another owner can change something.
  getLive()?.follow(
    { refresh: () => team.look({ signal }), steady: true },
    signal,
  );

  /** Say what went wrong unless nobody sees this page any more. */
  function fail(error: unknown) {
    if (signal.aborted) return;
    if (isFailure(error, "missing")) notices.show(words().vanished);
    else notices.fail(error, { profile });
  }

  const open = ({ currentTarget }: MouseEvent) =>
    void nearby(currentTarget as Element, () =>
      team.open({ signal }).catch(fail),
    );

  /** A second click would find the invitation gone. */
  let withdrawing = false;
  const withdraw = ({ currentTarget }: MouseEvent, id: string) =>
    void nearby(currentTarget as Element, async () => {
      if (withdrawing) return;
      withdrawing = true;
      try {
        await team.withdraw(id, { signal });
        notices.show(words().withdrawn);
      } catch (error) {
        fail(error);
      } finally {
        withdrawing = false;
      }
      await team.look({ signal }).catch(() => {});
    });

  /**
   * Members without a name are told apart by their number. It follows the age of
   * the membership, so it stays when a role changes.
   */
  function nameOf(member: Member): string {
    if (member.current) return words().you;
    if (member.invited_as) return `@${member.invited_as.username}`;
    const nameless = team
      .roster!.members.filter((one) => !one.invited_as)
      .map(({ membership }) => Number(membership))
      .toSorted((one, other) => one - other);
    return words().nameless(nameless.indexOf(Number(member.membership)) + 1);
  }

  function exceptions(member: Member): string {
    return PERMISSIONS.filter((one) => one in member.exceptions)
      .map((one: Permission) => {
        const { may, mayNot } = words();
        const what = meaning(one, member).abilities.map(
          (ability) => rights().can[ability],
        );
        return `${member.exceptions[one] ? may : mayNot} ${what.join("; ")}`;
      })
      .join(". ");
  }
  const allowed = (permission: string) =>
    team.me?.permissions.includes(permission);
</script>

<Title text={words().title} />
<p>{words().about(profile)}</p>

<div class="group">
  <h2 tabindex="-1">{words().yourRole(signingIn().roles[mine.role])}</h2>
  <p>{words().roles[mine.role]}</p>
  <details>
    <summary>{words().can}</summary>
    <div id="can"><Abilities abilities={can} /></div>
    {#if can.length < ABILITIES.length}
      <h3>{words().cannot}</h3>
      <div id="cannot">
        <Abilities abilities={ABILITIES.filter((one) => !can.includes(one))} />
      </div>
    {/if}
  </details>
  <Button onclick={() => (about = { kind: "leave" })}>{words().leave}</Button>
</div>

{#if failure}
  <Empty text={explain(failure, preferences.language)}>
    <Button onclick={load}>{shell().retry}</Button>
  </Empty>
{:else if !ready}
  <Loading />
{:else}
  <Offers {team} onopen={open} />

  {#if team.owns}
    <div class="group">
      <h2 tabindex="-1">{words().members}</h2>
      {#if team.roster}
        <ul>
          {#each team.roster.members as member (member.membership)}
            <li>
              <div>
                <bdi>{nameOf(member)}</bdi>
                <span>{signingIn().roles[member.role]}</span>
                {#if !member.active}<span>{words().disabled}</span>{/if}
                {#if !member.current && !member.invited_as}
                  <span>{words().namelessHint}</span>
                {/if}
                {#if Object.keys(member.exceptions).length}
                  <span>{words().exceptions}: {exceptions(member)}</span>
                {/if}
              </div>
              {#if !member.current}
                <Button
                  aria-label={words().changeOf(nameOf(member))}
                  onclick={() =>
                    (about = {
                      kind: "member",
                      membership: member.membership,
                      name: nameOf(member),
                    })}
                >
                  {words().change}
                </Button>
              {/if}
            </li>
          {/each}
        </ul>
        {#if team.roster.members.length === 1}<p>{words().alone}</p>{/if}
        {#if team.roster.more}<p>{words().more}</p>{/if}
      {:else}
        <p>{words().seeText}</p>
        <Button onclick={open}>{words().see}</Button>
      {/if}
    </div>

    {#if team.roster}
      <div class="group">
        <h2 tabindex="-1">{words().invitations}</h2>
        {#if team.invitations.length}
          <ul>
            {#each team.invitations as { id, username, role, expires_at } (id)}
              {const person = $derived(username ? `@${username}` : "")}
              <li>
                <div>
                  <bdi>{person}</bdi>
                  <span>
                    {words().open(
                      signingIn().roles[role],
                      exact(expires_at, preferences.language),
                    )}
                  </span>
                </div>
                {#if allowed("invite")}
                  <Button
                    aria-label={words().withdrawOf(person)}
                    onclick={(event) => withdraw(event, id)}
                  >
                    {words().withdraw}
                  </Button>
                {/if}
              </li>
            {/each}
          </ul>
        {:else}
          <p>{words().noInvitations}</p>
        {/if}
        {#if allowed("invite")}
          <Button onclick={() => (about = { kind: "invite" })}>
            {words().invite}
          </Button>
        {:else}
          <p>{words().noInvite}</p>
        {/if}
      </div>
    {/if}
  {/if}
{/if}

{#if about}
  <Change {team} {about} onclose={() => (about = undefined)} />
{/if}
{#if asking.open}
  <Confirm {access} passkey={asking.open.passkey} onclose={asking.close} />
{/if}

<style>
  p {
    max-inline-size: var(--measure);
    color: var(--quiet);
  }

  .group {
    display: grid;
    gap: var(--space-4);
    justify-items: start;
    padding-block: var(--space-6);
  }

  .group:not(:first-of-type) {
    border-block-start: 1px solid var(--rule);
  }

  h2 {
    font-size: var(--text-title);
    line-height: 1.3;
  }

  h3 {
    margin-block: var(--space-4) var(--space-2);
    font-size: var(--text-body);
  }

  summary {
    align-content: center;
    min-block-size: 2.75rem;
    color: var(--pine);
    font-weight: 600;
  }

  ul {
    justify-self: stretch;
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2) var(--space-3);
    align-items: center;
    padding-block: var(--space-3);
    border-block-end: 1px solid var(--rule);
    overflow-wrap: anywhere;
  }

  li > div {
    display: grid;
    flex: 1;
    min-inline-size: min(12rem, 100%);
  }

  bdi {
    font-weight: 600;
  }

  span {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

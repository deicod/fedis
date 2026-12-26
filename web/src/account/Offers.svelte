<script lang="ts">
  import { tick } from "svelte";
  import type { Offer } from "../api/team.ts";
  import { isFailure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { team as words } from "../words/team.ts";
  import { exact } from "../words/time.ts";
  import Abilities from "./Abilities.svelte";
  import { nearby } from "./nearby.ts";
  import { abilities } from "./rights.ts";
  import type { Team } from "./team.svelte.ts";

  /** The invitations of the person, whichever profile they act for */
  interface Props {
    team: Team;
    /** Ask for a login and read everything. */
    onopen: (event: MouseEvent) => void;
  }
  let { team, onopen }: Props = $props();
  const { signal } = getPlace();
  /** A second click would find the invitation used. */
  let accepting = $state(false);

  async function accept(offer: Offer) {
    if (accepting) return;
    accepting = true;
    try {
      await team.accept(offer, { signal });
      // Somebody without a profile acts for this one at once.
      await tick();
      notices.show(words().accepted(offer.username));
    } catch (error) {
      if (signal.aborted) return;
      if (isFailure(error, "missing")) notices.show(words().ended);
      else notices.fail(error);
    } finally {
      accepting = false;
    }
    await team.read({ signal }).catch(() => {});
  }
</script>

<div class="group">
  <h2 tabindex="-1">{words().offers}</h2>
  {#if !team.offers}
    <p>{words().signInText}</p>
    <Button onclick={onopen}>{words().signIn}</Button>
  {:else if team.offers.length}
    <ul>
      {#each team.offers as offer (offer.id)}
        <li>
          <div>
            <bdi>@{offer.username}</bdi>
            <span>
              {words().offer(
                signingIn().roles[offer.role],
                exact(offer.expires_at, preferences.language),
              )}
            </span>
          </div>
          <Button
            aria-label={words().acceptOf(offer.username)}
            aria-disabled={accepting}
            onclick={({ currentTarget }) =>
              void nearby(currentTarget, () => accept(offer))}
          >
            {words().accept}
          </Button>
          <details>
            <summary>{words().offerCan}</summary>
            <Abilities abilities={abilities(offer)} />
          </details>
        </li>
      {/each}
    </ul>
    <p>{words().ignore}</p>
  {:else}
    <p>{words().noOffers}</p>
  {/if}
</div>

<style>
  .group {
    display: grid;
    gap: var(--space-4);
    justify-items: start;
    padding-block: var(--space-6);
    border-block-start: 1px solid var(--rule);
  }

  h2 {
    font-size: var(--text-title);
    line-height: 1.3;
  }

  p {
    max-inline-size: var(--measure);
    color: var(--quiet);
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

  details {
    inline-size: 100%;
  }

  summary {
    align-content: center;
    min-block-size: 2.75rem;
    color: var(--pine);
    font-weight: 600;
  }
</style>

<script lang="ts">
  import type { Effect, Rights } from "../api/team.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { team as words } from "../words/team.ts";
  import Abilities from "./Abilities.svelte";
  import { abilities, compare } from "./rights.ts";

  /** What a change does, before and after it, as Fedis has answered */
  interface Props {
    effect: Effect;
    /** The heading for a member, or for somebody who is no member yet */
    name: (membership: string | null) => string;
  }
  let { effect, name }: Props = $props();
  const role = (rights: Rights | null) =>
    rights ? signingIn().roles[rights.role] : words().out;
</script>

{#each effect.changes as { membership, before, after } (membership)}
  {const difference = $derived(compare(before, after))}
  <h3><bdi>{name(membership)}</bdi></h3>
  {#if before?.role !== after?.role}
    <p>{words().before(role(before))}<br />{words().after(role(after))}</p>
  {/if}
  {#if !before && after}
    <h4>{words().gets}</h4>
    <Abilities abilities={abilities(after)} />
  {:else}
    {#if difference.gone.length}
      <h4>{words().gone}</h4>
      <Abilities abilities={difference.gone} />
    {/if}
    {#if difference.added.length}
      <h4>{words().added}</h4>
      <Abilities abilities={difference.added} />
    {/if}
    {#if !difference.gone.length && !difference.added.length}
      <p>{words().same}</p>
    {/if}
  {/if}
{:else}
  <p>{words().same}</p>
{/each}
{#if effect.opens_private_messages}
  <p class="warning">{words().private}</p>
{/if}

<style>
  h3,
  h4 {
    margin: 0;
    font-size: var(--text-body);
  }

  h4 {
    font-weight: 600;
  }

  p {
    color: var(--quiet);
  }

  .warning {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
    color: var(--ink);
  }
</style>

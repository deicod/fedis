<script lang="ts">
  import type { Poll } from "../api/entities.ts";
  import Icon from "../parts/Icon.svelte";
  import { now } from "../shell/clock.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { words } from "../words/post.ts";
  import { when } from "../words/time.ts";

  let { poll }: { poll: Poll } = $props();
  const { language } = $derived(preferences);
  const { multiple, options, votes_count, voters_count } = $derived(poll);
  const hidden = $derived(options.some((one) => one.votes_count === null));
  /** People can choose several answers. Then the shares exceed 100%. */
  const all = $derived((multiple && voters_count) || votes_count);
  const share = (votes: number | null) => (all ? (votes ?? 0) / all : 0);
  const percent = $derived(
    new Intl.NumberFormat(language, { style: "percent" }),
  );
</script>

<div role="group" aria-label={words().poll}>
  <ul>
    {#each options as { title, votes_count }, index (index)}
      <li>
        <bdi>{title}</bdi>
        {#if !hidden}<strong>{percent.format(share(votes_count))}</strong>{/if}
        {#if poll.own_votes?.includes(index)}
          <span class="own"><Icon name="check" />{words().yourVote}</span>
        {/if}
        {#if !hidden}
          <span class="bar">
            <span style:inline-size="{share(votes_count) * 100}%"></span>
          </span>
        {/if}
      </li>
    {/each}
  </ul>
  <p>
    {multiple && voters_count !== null
      ? words().voters(voters_count)
      : words().votes(votes_count)}
    ·
    {poll.expired
      ? words().pollEnded
      : words().pollEnds(when(poll.expires_at, now(), language))}
  </p>
  {#if hidden}<p>{words().pollHidden}</p>{/if}
</div>

<style>
  div,
  ul {
    display: grid;
    gap: var(--space-3);
    max-inline-size: var(--measure);
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: var(--space-1) var(--space-3);
  }

  bdi {
    overflow-wrap: anywhere;
  }

  .own,
  .bar {
    overflow: hidden;
    background: var(--rule);
    border-radius: 2px;
    forced-color-adjust: none;
  }

  .bar span {
    display: block;
    block-size: 4px;
    background: var(--pine);
  }

  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

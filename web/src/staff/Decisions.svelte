<script lang="ts">
  import type { Snippet } from "svelte";
  import type { Decision } from "../api/cases.ts";
  import Button from "../parts/Button.svelte";
  import { postAddress } from "../read/links.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { caseAddress } from "../shell/staff.ts";
  import { cases as texts } from "../words/cases.ts";
  import { judging } from "../words/judging.ts";
  import { day } from "../words/time.ts";

  /** Decisions about one profile, newest first */
  interface Props {
    decisions: Decision[];
    /** How many are on screen at once, next to those that still hold */
    first?: number;
    /** The case on this page */
    here?: string;
    /** The reported posts of that case */
    posts?: string[];
    /** The handle of the profile leads to posts that somebody can still read. */
    acct?: string;
    /** Whether the case of a decision can't be opened any more */
    gone?: (report: string) => boolean;
    /** What somebody can do about one of them */
    action?: Snippet<[Decision]>;
  }
  let {
    decisions,
    first = Infinity,
    here,
    posts = [],
    acct,
    gone = () => false,
    action,
  }: Props = $props();
  const words = $derived(texts());

  let all = $state(false);
  const some = $derived(
    all
      ? decisions
      : decisions.filter((one, at) => at < first || one.lifted_at === null),
  );
  let list = $state<HTMLElement>();

  /** Which of the reported posts it is about, counted from 1 */
  const place = ({ status_id }: Decision) => posts.indexOf(status_id ?? "") + 1;
  const date = (time: string) => day(time, preferences.language);

  function open() {
    // The button leaves, and the first new entry takes its place.
    const at = some.length;
    all = true;
    requestAnimationFrame(() => {
      const next = list?.children[at];
      if (next instanceof HTMLElement) next.focus();
    });
  }
</script>

<ul bind:this={list}>
  {#each some as one (one.id)}
    <li tabindex="-1">
      <p>{words.past[one.type]}</p>
      <p class="facts">
        {#if place(one)}<span>{words.at(place(one))}</span>{/if}
        <span>{date(one.created_at)}</span>
        <span>{one.decided_by_self ? words.byYou : words.byColleague}</span>
        {#if one.lifted_at}
          <span>{words.lifted(date(one.lifted_at))}</span>
        {/if}
        {#if here && one.report_id === here}<span>{words.here}</span>{/if}
      </p>
      {#if one.text}<p class="note" dir="auto">{one.text}</p>{/if}
      {#if acct && one.status_id && (one.type !== "delete" || one.lifted_at)}
        <a href={postAddress(acct, one.status_id)}>
          {judging().openPost}
        </a>
      {/if}
      {#if one.report_id && one.report_id !== here}
        {#if gone(one.report_id)}
          <p class="facts">{judging().caseGone}</p>
        {:else}
          <a href={caseAddress(one.report_id)}>{words.elsewhere}</a>
        {/if}
      {/if}
      {#if action}<div class="action">{@render action(one)}</div>{/if}
    </li>
  {/each}
</ul>
{#if some.length < decisions.length}
  <div>
    <Button onclick={open}>{words.all(decisions.length)}</Button>
  </div>
{/if}

<style>
  ul {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--rule);
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  /* Whatever a colleague has written stays inside of its line. */
  .note {
    max-inline-size: var(--measure);
    overflow: clip;
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
    white-space: pre-wrap;
  }

  .action {
    margin-block-start: var(--space-2);
  }

  a {
    display: grid;
    inline-size: fit-content;
    align-items: center;
    min-block-size: 2.75rem;
  }
</style>

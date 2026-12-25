<script lang="ts">
  import { tick } from "svelte";
  import type { Post } from "../api/entities.ts";
  import { Failure } from "../api/failure.ts";
  import { post as load } from "../api/reading.ts";
  import { vote as send } from "../api/writing.ts";
  import Button from "../parts/Button.svelte";
  import Icon from "../parts/Icon.svelte";
  import { now } from "../shell/clock.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { words } from "../words/post.ts";
  import { when } from "../words/time.ts";

  interface Props {
    post: Post;
    /** Nobody votes in a post that is part of another one. */
    part: boolean;
  }
  let { post, part }: Props = $props();
  const uid = $props.id();
  const api = getApi();
  const { store, session } = api;
  const { language } = $derived(preferences);

  /** The end is looked for this early, and all who wait ask within a while. */
  const SOON = 60_000;
  const WHILE = 3000;

  const poll = $derived(post.poll!);
  const { multiple, options, votes_count, voters_count } = $derived(poll);
  const hidden = $derived(options.some((one) => one.votes_count === null));
  /** People can choose several answers. Then the shares exceed 100%. */
  const all = $derived((multiple && voters_count) || votes_count);
  const share = (votes: number | null) => (all ? (votes ?? 0) / all : 0);
  const percent = $derived(
    new Intl.NumberFormat(language, { style: "percent" }),
  );

  const me = session?.acting?.account;
  /** As in Mastodon nobody votes in an own poll. */
  const open = $derived(
    !!me && !part && post.account !== me.id && !poll.expired && !poll.voted,
  );
  const allowed = $derived(api.allows("manage_interactions"));
  /** The server that counts the votes, if it is another one */
  const elsewhere = $derived(store.account(post.account)?.acct.split("@")[1]);

  /** What somebody has chosen. An edit can bring other answers. */
  let picked = $state.raw<{ poll: string; choices: number[] }>();
  const chosen = $derived(picked?.poll === poll.id ? picked.choices : []);
  let missing = $state(false);
  let voting = $state(false);
  let place: HTMLElement;

  // Fedis decides when the poll has ended and only then tells hidden votes. Only
  // the clock and a new end count here. Another answer must not ask again.
  const id = $derived(post.id);
  const { expires_at, expired } = $derived(poll);
  $effect(() => {
    const rest = Date.parse(expires_at) - now();
    if (expired || rest > SOON) return;
    const timer = setTimeout(
      () => load(api, id).catch(() => {}),
      Math.max(rest, 0) + Math.random() * WHILE,
    );
    return () => clearTimeout(timer);
  });
  const end = $derived(Math.max(Date.parse(expires_at), now()));

  function pick(at: number, on: boolean) {
    const others = multiple ? chosen.filter((one) => one !== at) : [];
    const choices = on ? [...others, at].sort((a, b) => a - b) : others;
    picked = { poll: poll.id, choices };
    missing = false;
  }

  async function vote() {
    if (voting) return;
    if (!chosen.length) {
      missing = true;
      place.querySelector("input")?.focus();
      return;
    }
    voting = true;
    const [post, asked, choices] = [id, poll.id, chosen];
    try {
      await send(api, post, asked, choices);
      notices.show(words().voted);
    } catch (reason) {
      // The post tells what counts now, also after a lost answer.
      // Another profile that acts by now must not ask for it.
      if (api.store === store) await load(api, post).catch(() => {});
      explainRefusal(reason, post, asked, choices);
    }
    voting = false;
    await tick();
    // The button that had the focus is gone. Whoever has read on stays there.
    if (document.activeElement === document.body) {
      place?.focus({ preventScroll: true });
    }
  }

  function explainRefusal(
    reason: unknown,
    id: string,
    asked: string,
    choices: number[],
  ) {
    const found = store.post(id);
    const profile = me!.acct;
    if (!found) notices.fail(reason, { profile });
    else if (found.poll?.id !== asked) notices.show(words().pollChanged);
    else if (found.poll.voted) {
      const same = String(found.poll.own_votes) === String(choices);
      notices.show(same ? words().voted : words().alreadyVoted(profile));
    } else if (found.poll.expired) notices.show(words().pollOver);
    else notices.fail(reason, { profile });
  }
</script>

<div
  class="poll"
  role="group"
  aria-label={words().poll}
  tabindex="-1"
  bind:this={place}
>
  <ul inert={voting}>
    {#each options as { title, votes_count }, at (at)}
      <li>
        {#if open && allowed}
          <label>
            <input
              type={multiple ? "checkbox" : "radio"}
              name={uid}
              checked={chosen.includes(at)}
              aria-describedby="{uid}-{at} {uid}-missing"
              onchange={(event) => pick(at, event.currentTarget.checked)}
            />
            <bdi>{title}</bdi>
          </label>
        {:else}
          <bdi>{title}</bdi>
        {/if}
        {#if !hidden}
          <strong id="{uid}-{at}">{percent.format(share(votes_count))}</strong>
        {/if}
        {#if poll.own_votes?.includes(at)}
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
  {#if open && allowed}
    {#if missing}
      <p id="{uid}-missing" class="error" role="alert">{words().noChoice}</p>
    {/if}
    <div class="vote">
      <Button
        aria-disabled={voting}
        aria-describedby="{uid}-final"
        onclick={vote}
      >
        {words().vote}
      </Button>
      <p id="{uid}-final">
        {multiple ? words().several : ""}
        {words().voteFinal}
      </p>
    </div>
  {:else if open}
    <p>{explain(new Failure("denied"), language, { profile: me!.acct })}</p>
  {/if}
  <p>
    {multiple && voters_count !== null
      ? words().voters(voters_count)
      : words().votes(votes_count)}
    ·
    {poll.expired
      ? words().pollEnded
      : words().pollEnds(when(new Date(end).toISOString(), now(), language))}
  </p>
  {#if hidden}<p>{words().pollHidden}</p>{/if}
  {#if elsewhere && poll.voted && !poll.expired}
    <p>{words().pollLags(elsewhere)}</p>
  {/if}
</div>

<style>
  .poll,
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
    align-items: center;
    gap: var(--space-1) var(--space-3);
  }

  label {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    align-items: center;
    gap: var(--space-3);
    min-block-size: 2.75rem;
  }

  input {
    inline-size: 1.5rem;
    block-size: 1.5rem;
    margin: 0;
    accent-color: var(--pine);
  }

  bdi {
    overflow-wrap: anywhere;
  }

  .own {
    --icon: 1.25rem;
    display: flex;
    grid-column: 1 / -1;
    align-items: center;
    gap: var(--space-1);
    font-size: var(--text-hint);
  }

  .bar {
    grid-column: 1 / -1;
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

  .vote {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-2) var(--space-3);
  }

  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .error {
    color: var(--clay);
  }
</style>

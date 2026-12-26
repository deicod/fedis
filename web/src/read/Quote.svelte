<script lang="ts">
  import { tick } from "svelte";
  import type { Decision, Post as Entity } from "../api/entities.ts";
  import { isFailure } from "../api/failure.ts";
  import { post as load } from "../api/reading.ts";
  import { decide as send } from "../api/writing.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { words } from "../words/post.ts";
  import Post from "./Post.svelte";

  interface Props {
    /** The post that quotes another one */
    post: Entity;
    /** Offer to take back an approval as well. */
    chosen: boolean;
  }
  const OUTCOMES = {
    approve: "accepted",
    deny: "rejected",
    revoke: "revoked",
  } as const satisfies Record<Decision, string>;
  let { post, chosen }: Props = $props();
  const api = getApi();
  const { store, session } = api;

  const quote = $derived(post.quote!);
  const target = $derived(
    quote.quoted_status !== null && store.post(quote.quoted_status)
      ? quote.quoted_status
      : undefined,
  );
  /** Fedis names only decisions that this member can make now. */
  const open = $derived(quote.decisions ?? []);
  const own = $derived(post.account === session?.acting?.account.id);
  /** The reader has muted the author and may look anyway. */
  const folded = $derived(quote.state === "muted_account" && !!target);
  let opened = $state(false);
  let asking = $state<"deny" | "revoke">();
  let deciding = $state(false);
  let place: HTMLElement;

  async function decide(decision: Decision) {
    if (deciding) return;
    deciding = true;
    const { id } = post;
    let failure: unknown;
    try {
      await send(api, id, decision);
      notices.show(words().decided[decision]);
    } catch (reason) {
      failure = reason;
    }
    // The post tells what counts now, also if somebody else was faster.
    await load(api, id).catch(() => {});
    if (failure && isFailure(failure, "missing") && store.post(id)) {
      notices.show(words().alreadyDecided);
    } else if (failure && store.post(id)?.quote?.state === OUTCOMES[decision]) {
      // Only the answer got lost.
      notices.show(words().decided[decision]);
    } else if (failure) {
      notices.fail(failure, { profile: session?.acting?.account.acct ?? "" });
    }
    deciding = false;
    await tick();
    // The button that had the focus is gone.
    if (document.activeElement === document.body) place?.focus();
  }
</script>

<div class="quote" tabindex="-1" bind:this={place}>
  {#if folded}
    <p class="hint">
      {words().mutedQuote(store.account(store.post(target!)!.account)!.acct)}
    </p>
    <Button aria-expanded={opened} onclick={() => (opened = !opened)}>
      {opened ? words().hidePost : words().showPost}
    </Button>
  {/if}
  {#if target && (opened || !folded)}
    <Post id={target} part="quote" />
  {:else if !folded}
    <p class={["hint", { pending: quote.state === "pending" }]}>
      {words().quotes[
        quote.state === "accepted" ||
        quote.state === "unauthorized" ||
        quote.state === "muted_account"
          ? "unavailable"
          : quote.state
      ]}
    </p>
  {/if}
</div>
{#if open.includes("approve")}
  <p class="hint pending">
    {words().wantsToQuote(store.account(post.account)!.acct)}
  </p>
  <div class="decisions">
    <Button main aria-disabled={deciding} onclick={() => decide("approve")}>
      {words().approve}
    </Button>
    <Button aria-disabled={deciding} onclick={() => (asking = "deny")}>
      {words().deny}
    </Button>
  </div>
{:else if chosen && !own && open.includes("revoke")}
  <div class="decisions">
    <Button aria-disabled={deciding} onclick={() => (asking = "revoke")}>
      {words().revoke}
    </Button>
  </div>
{/if}
{#if asking}
  {const decision = $derived(asking)}
  <Ask
    title={words().ask[decision]}
    text={words().final[decision]}
    yes={words()[decision]}
    onyes={() => decide(decision)}
    onclose={() => (asking = undefined)}
  />
{/if}

<style>
  .quote {
    display: grid;
    /* A long word or an image must not widen the page. */
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-2);
    padding-inline-start: var(--space-4);
    border-inline-start: 3px solid var(--rule);
  }

  .quote > :global(button) {
    justify-self: start;
  }

  .hint {
    color: var(--quiet);
    font-size: var(--text-hint);
    overflow-wrap: anywhere;
  }

  .pending {
    color: var(--resin);
  }

  .decisions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }
</style>

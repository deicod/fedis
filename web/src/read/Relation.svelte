<script lang="ts">
  import type { Account } from "../api/entities.ts";
  import { relationships } from "../api/reading.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Icon from "../parts/Icon.svelte";
  import Loading from "../parts/Loading.svelte";
  import Menu from "../parts/Menu.svelte";
  import { keepFocus } from "../shell/moving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive, getReport } from "../shell/places.svelte.ts";
  import { judging } from "../shell/staff.ts";
  import { judging as staff } from "../words/judging.ts";
  import { lists } from "../words/lists.ts";
  import { relating as words } from "../words/relating.ts";
  import Mute from "./Mute.svelte";
  import OnLists from "./OnLists.svelte";
  import { Relating, until } from "./relating.ts";

  /**
   * What somebody and the acting profile are to each other and what the profile
   * can do about it. A post has only the menu.
   */
  interface Props {
    account: Account;
    post?: string;
    /** The ID of the heading that names this person */
    describedby?: string;
  }
  let { account, post, describedby }: Props = $props();
  const api = getApi();
  const { store } = api;
  const relating = new Relating(api, getLive());
  const report = getReport();

  interface Step {
    text: string;
    right: "manage_follows" | "manage_blocks" | "submit_reports";
    run: () => unknown;
  }
  const relation = $derived(store.relationship(account.id));
  const busy = $derived(store.changing(account.id));
  /** Only these end something that no undo brings back. */
  let asking = $state<"unfollow" | "remove" | "block" | "mute" | "lists">();
  const question = $derived(
    asking && asking !== "mute" && asking !== "lists"
      ? { step: asking, ...words().question[asking] }
      : undefined,
  );
  let open = $state(false);
  let menu: HTMLElement;

  const facts = $derived.by(() => {
    if (!relation) return [];
    const { following, followed_by, requested, requested_by } = relation;
    const both = following && followed_by;
    return [
      relation.blocking && words().blocked,
      both && words().mutual,
      following && !both && words().following,
      requested && words().requested,
      followed_by && !both && words().followed,
      requested_by && words().asks,
      relation.notifying && words().alerted,
      relation.muting && words().muted(until(relation.muting_expires_at)),
    ].filter((fact) => fact !== false);
  });

  /** The one step that stands in front of the menu */
  const first = $derived.by((): (Step & { said: string }) | undefined => {
    const { acct, locked } = account;
    const texts = words();
    const step = (
      name: "follow" | "ask" | "unfollow" | "withdraw" | "unblock",
    ) => ({ text: texts[name], said: texts.menu[name](acct) });
    if (relation?.blocking) {
      const run = () => relating.unblock(account);
      return { ...step("unblock"), right: "manage_blocks", run };
    }
    // Following somebody despite a block fails like for a missing profile.
    if (!relation || relation.blocked_by) return undefined;
    const right = "manage_follows";
    if (relation.requested) {
      return {
        ...step("withdraw"),
        ...{ right, run: () => relating.unfollow(account) },
      };
    }
    if (relation.following) {
      const run = () =>
        locked ? (asking = "unfollow") : relating.unfollow(account);
      return { ...step("unfollow"), right, run };
    }
    const run = () => relating.follow(account);
    return { ...step(locked ? "ask" : "follow"), right, run };
  });

  /** Everything else, in the menu */
  const others = $derived.by((): Step[] => {
    if (!relation) return [];
    const { menu } = words();
    const { acct } = account;
    const { following, requested, notifying, muting } = relation;
    const steps: (Step | false)[] = [
      !!post && !!first && { ...first, text: first.said },
      (following || requested) && {
        text: notifying ? menu.quiet : menu.alert,
        right: "manage_follows",
        run: () => relating.alert(account, !notifying),
      },
      following && {
        text: lists().menu,
        right: "manage_follows",
        run: () => (asking = "lists"),
      },
      relation.followed_by && {
        text: menu.remove(acct),
        right: "manage_follows",
        run: () => (asking = "remove"),
      },
      muting
        ? (!!post || relation.blocking) && {
            text: menu.unmute(acct),
            right: "manage_blocks",
            run: () => relating.unmute(account),
          }
        : {
            text: menu.mute(acct),
            right: "manage_blocks",
            run: () => (asking = "mute"),
          },
      !relation.blocking && {
        text: menu.block(acct),
        right: "manage_blocks",
        run: () => (asking = "block"),
      },
      // Fedis hides both from each other after a block, and so the reported posts.
      !relation.blocking &&
        !relation.blocked_by && {
          text: menu.report(acct),
          right: "submit_reports",
          run: () => report?.(account, post),
        },
    ];
    return steps.filter((step) => step !== false);
  });

  /** The page may know nothing about the author of a post, or something old. */
  async function look() {
    try {
      await relationships(api, [account.id]);
    } catch (reason) {
      if (!store.relationship(account.id)) notices.fail(reason);
    }
  }
  $effect(() => {
    if (open) void look();
  });

  function press({ right, run }: Step, button: Element) {
    const reason = relating.refusal(right);
    if (reason) notices.show(reason);
    else if (!busy) void go(run, button);
  }

  /** Whatever had the focus can leave at once or with the answer. */
  async function go(run: () => unknown, button: Element = menu) {
    const refocus = keepFocus(button);
    const done = run();
    await refocus();
    await done;
    await refocus();
  }

  let answering = $state(false);
  async function answer(decision: "authorize" | "reject", button: Element) {
    if (answering) return;
    answering = true;
    await go(() => relating.answer(account, decision), button);
    answering = false;
  }
</script>

{#snippet action(step: Step, main: boolean)}
  {const reason = $derived(relating.refusal(step.right))}
  <Button
    {main}
    aria-disabled={busy || !!reason}
    aria-describedby={describedby}
    title={reason}
    onclick={({ currentTarget }) => press(step, currentTarget)}
  >
    {step.text}
  </Button>
{/snippet}

{#snippet more()}
  <div bind:this={menu}>
    <Menu label={words().more} bind:open>
      {#snippet trigger()}
        <span class={post ? "action" : "more"}>
          <Icon name="dots" /><span>{words().more}</span>
        </span>
      {/snippet}
      <!-- A list has hundreds of these. Only the open one has a content. -->
      {#if open}
        {#each others as step (step.text)}
          {const reason = $derived(relating.refusal(step.right))}
          <button
            type="button"
            aria-disabled={busy || !!reason}
            title={reason}
            onclick={() => press(step, menu)}
          >
            {step.text}
          </button>
        {:else}
          <Loading />
        {/each}
        {const address = $derived(judging(api, account.id))}
        {#if address}<a href={address}>{staff().open}</a>{/if}
      {/if}
    </Menu>
  </div>
{/snippet}

{#if post}
  {@render more()}
{:else if relation}
  <div class="relation">
    {#each facts as fact (fact)}<p>{fact}</p>{/each}
    <div class="steps">
      {#if relation.requested_by && !relating.refusal("manage_follows")}
        <Button
          main
          aria-disabled={answering}
          aria-describedby={describedby}
          onclick={({ currentTarget }) => answer("authorize", currentTarget)}
        >
          {words().approve}
        </Button>
        <Button
          aria-disabled={answering}
          aria-describedby={describedby}
          onclick={({ currentTarget }) => answer("reject", currentTarget)}
        >
          {words().reject}
        </Button>
      {/if}
      {#if first}
        {@render action(
          first,
          !relation.following &&
            !relation.requested &&
            !relation.requested_by &&
            !relation.blocking,
        )}
      {/if}
      {#if relation.muting && !relation.blocking}
        {@render action(
          {
            text: words().unmute,
            right: "manage_blocks",
            run: () => relating.unmute(account),
          },
          false,
        )}
      {/if}
      {@render more()}
    </div>
  </div>
{/if}
{#if asking === "mute"}
  <Mute
    name={account.acct}
    onyes={(seconds) => go(() => relating.mute(account, seconds))}
    onclose={() => (asking = undefined)}
  />
{:else if asking === "lists"}
  <OnLists {account} onclose={() => (asking = undefined)} />
{:else if question}
  {const { step, title, text, yes } = $derived(question)}
  <Ask
    title={title(account.acct)}
    text={text(account.acct)}
    {yes}
    onyes={() => go(() => relating[step](account))}
    onclose={() => (asking = undefined)}
  />
{/if}

<style>
  .relation {
    display: grid;
    gap: var(--space-2);
  }

  .steps {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
    align-items: center;
  }

  /* Like the buttons next to it */
  .more {
    --icon: 1.25rem;
    display: flex;
    gap: var(--space-2);
    align-items: center;
    min-block-size: 2.75rem;
    padding: var(--space-2) var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-control);
    color: var(--pine);
    font-weight: 600;
  }

  button {
    overflow-wrap: anywhere;
  }

  [aria-disabled="true"] {
    opacity: 0.5;
  }
</style>

<script lang="ts">
  import type { Attachment } from "svelte/attachments";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Parts from "../parts/Parts.svelte";
  import Empty from "../parts/Empty.svelte";
  import { entries } from "../shell/entries.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { inbox as words } from "../words/inbox.ts";
  import { shell } from "../words/shell.ts";
  import Entry from "./Entry.svelte";
  import { Inbox } from "./inbox.svelte.ts";
  import Posts from "./Posts.svelte";

  const api = getApi();
  const place = getPlace();
  const profile = api.session!.acting!.account.acct;
  const parts = { all: entries.inbox, mentions: `${entries.inbox}/mentions` };
  const mentions = place.address.startsWith(parts.mentions);
  const inbox = new Inbox(api, getLive(), place.signal, mentions);

  let shown: HTMLElement[] = [];
  /**
   * The marker covers everything below an entry. Somebody who looks only at
   * mentions has not seen the rest, so that page leaves it alone. In a hidden
   * tab nobody has seen anything yet.
   */
  function report() {
    if (!document.hidden) inbox.see(shown.map(({ dataset }) => dataset["at"]!));
  }
  const watcher = new IntersectionObserver((changes) => {
    for (const { isIntersecting, target } of changes) {
      shown = shown.filter((row) => row !== target);
      if (isIntersecting) shown.push(target as HTMLElement);
    }
    report();
  });
  const watch: Attachment<HTMLElement> = (row) => {
    if (mentions) return undefined;
    watcher.observe(row);
    return () => {
      watcher.unobserve(row);
      shown = shown.filter((one) => one !== row);
    };
  };

  let asking = $state(false);
  async function clear() {
    try {
      await inbox.clear();
    } catch (error) {
      return notices.fail(error);
    }
    notices.show(words().cleared);
    if (!place.signal.aborted) place.keeper?.restart?.();
  }
</script>

<svelte:document onvisibilitychange={report} />

<Posts
  first={inbox.first}
  kind={inbox}
  live="notified"
  news={(count, more) => words().fresh(count, more)}
  onrestart={inbox.renew}
>
  <Title text={shell().inbox} />
  <!-- The offer of new entries needs the space next to the title. -->
  <div>
    <Parts
      label={words().parts}
      links={[
        { href: parts.all, text: words().all, current: !mentions },
        { href: parts.mentions, text: words().mentions, current: mentions },
      ]}
    />
    {#if !mentions}
      <Button onclick={() => (asking = true)}>{words().clear}</Button>
    {/if}
  </div>
  {#snippet row(id: string)}
    {const alert = $derived(inbox.get(id))}
    {#if alert}<Entry {inbox} {alert} {watch} />{/if}
  {/snippet}
  {#snippet empty()}
    <Empty text={mentions ? words().noMentions : words().none} />
  {/snippet}
  {#snippet end()}<p class="end">{words().end}</p>{/snippet}
</Posts>
{#if asking}
  <Ask
    title={words().ask}
    text={words().final(profile)}
    yes={words().clear}
    onyes={clear}
    onclose={() => (asking = false)}
  />
{/if}

<style>
  div {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
    align-items: center;
    justify-content: space-between;
    margin-block-start: var(--space-3);
  }

  .end {
    padding-block: var(--space-4);
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

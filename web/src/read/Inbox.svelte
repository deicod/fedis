<script lang="ts">
  import type { Attachment } from "svelte/attachments";
  import { isFailure } from "../api/failure.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Parts from "../parts/Parts.svelte";
  import Empty from "../parts/Empty.svelte";
  import { act } from "../shell/acting.ts";
  import { entries } from "../shell/entries.ts";
  import { recall } from "../shell/memory.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { alerts } from "../words/alerts.ts";
  import { inbox as words } from "../words/inbox.ts";
  import { requests as asking } from "../words/requests.ts";
  import { shell } from "../words/shell.ts";
  import Entry from "./Entry.svelte";
  import { Inbox } from "./inbox.svelte.ts";
  import Posts from "./Posts.svelte";
  import Request from "./Request.svelte";
  import { Requests } from "./requests.svelte.ts";
  import Waiting from "./Waiting.svelte";

  const api = getApi();
  const place = getPlace();
  const profile = api.session!.acting!.account.acct;
  const parts = {
    all: entries.inbox,
    mentions: `${entries.inbox}/mentions`,
    requests: `${entries.inbox}/requests`,
  };
  const mentions = place.address.startsWith(parts.mentions);
  /** Only on the page about them. The others show the latest at the top. */
  const requests = place.address.startsWith(parts.requests)
    ? new Requests(api)
    : undefined;
  const inbox = requests
    ? undefined
    : new Inbox(api, getLive(), place.signal, mentions);

  /** Somebody has tapped an alert. The way back leads to the old place instead. */
  const query = new URLSearchParams(place.address.split("?")[1]);
  const told = recall().position ? null : query.get("alert");
  const meant = query.get("profile") ?? api.session!.acting!.membership;
  /** Whom that alert is for, if somebody acts for another profile */
  const other = api.session!.profiles.find(
    ({ membership }) =>
      membership === meant && membership !== api.mine?.membership,
  );
  let target = $state<string>();
  if (told && !other) {
    inbox?.find(told).then(
      (entry) => (target = entry),
      (error) => {
        if (isFailure(error, "missing")) notices.show(alerts().gone);
      },
    );
  }

  let shown: HTMLElement[] = [];
  /**
   * The marker covers everything below an entry. Somebody who looks only at
   * mentions has not seen the rest, so that page leaves it alone. In a hidden
   * tab nobody has seen anything yet.
   */
  function report() {
    if (!document.hidden)
      inbox?.see(shown.map(({ dataset }) => dataset["at"]!));
  }
  const watcher = new IntersectionObserver((changes) => {
    for (const { isIntersecting, target } of changes) {
      shown = shown.filter((row) => row !== target);
      if (isIntersecting) shown.push(target as HTMLElement);
    }
    report();
  });
  const watch: Attachment<HTMLElement> = (row) => {
    if (row.dataset["at"] === target) row.focus();
    if (mentions) return undefined;
    watcher.observe(row);
    return () => {
      watcher.unobserve(row);
      shown = shown.filter((one) => one !== row);
    };
  };

  let clearing = $state(false);
  /** Whoever waits goes as well, so the list of them begins again. */
  let cleared = $state(0);
  async function clear() {
    try {
      await inbox!.clear();
    } catch (error) {
      return notices.fail(error);
    }
    cleared++;
    notices.show(words().cleared);
    if (!place.signal.aborted) place.keeper?.restart?.();
  }
</script>

<svelte:document onvisibilitychange={report} />

{#snippet head()}
  <Title text={shell().inbox} />
  <!-- The offer of new entries needs the space next to the title. -->
  <div>
    <Parts
      label={words().parts}
      links={(["all", "mentions", "requests"] as const).map((part) => ({
        href: parts[part],
        text: words()[part],
        current: place.address.split("?")[0] === parts[part],
      }))}
    />
    {#if !mentions && !requests}
      <Button onclick={() => (clearing = true)}>{words().clear}</Button>
    {/if}
  </div>
{/snippet}

{#if requests}
  <Posts
    first={requests.first}
    kind={requests}
    news={(count, more) => asking().fresh(count, more)}
  >
    {@render head()}
    <p class="about">{asking().about(profile)}</p>
    <a class="policy" href="/settings/notifications">{asking().policy}</a>
    {#snippet row(id: string)}
      {const request = $derived(requests.get(id))}
      {#if request}<Request {requests} {request} />{/if}
    {/snippet}
    {#snippet empty()}<Empty text={asking().none} />{/snippet}
    {#snippet end()}<p class="end">{asking().end}</p>{/snippet}
  </Posts>
{:else if inbox}
  <Posts
    first={inbox.first}
    kind={inbox}
    live="notified"
    news={(count, more) => words().fresh(count, more)}
    onrestart={inbox.renew}
  >
    {@render head()}
    {#if told && other}
      <div>
        <p>{alerts().elsewhere(other.account.acct)}</p>
        <Button main onclick={() => act(api, other)}>
          {alerts().actFor(other.account.acct)}
        </Button>
      </div>
    {/if}
    {#key cleared}<Waiting href={parts.requests} />{/key}
    {#snippet row(id: string)}
      {const alert = $derived(inbox.get(id))}
      {#if alert}<Entry {inbox} {alert} {watch} />{/if}
    {/snippet}
    {#snippet empty()}
      <Empty text={mentions ? words().noMentions : words().none} />
    {/snippet}
    {#snippet end()}<p class="end">{words().end}</p>{/snippet}
  </Posts>
{/if}
{#if clearing}
  <Ask
    title={words().ask}
    text={words().final(profile)}
    yes={words().clear}
    onyes={clear}
    onclose={() => (clearing = false)}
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

  .about {
    max-inline-size: var(--measure);
    margin-block-start: var(--space-4);
  }

  .policy {
    display: grid;
    align-items: center;
    justify-self: start;
    inline-size: fit-content;
    min-block-size: 2.75rem;
  }

  .about,
  .end {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

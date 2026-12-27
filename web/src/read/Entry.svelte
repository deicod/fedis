<script lang="ts">
  import type { Attachment } from "svelte/attachments";
  import { type Alert, answer } from "../api/alerts.ts";
  import type { AlertType } from "../api/entities.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import Avatar from "../parts/Avatar.svelte";
  import Button from "../parts/Button.svelte";
  import Icon, { type IconName } from "../parts/Icon.svelte";
  import { now } from "../shell/clock.ts";
  import { APPEAL } from "../shell/entries.ts";
  import { keepFocus } from "../shell/moving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { caseAddress, PEOPLE } from "../shell/staff.ts";
  import { explain } from "../words/failures.ts";
  import { inbox as words } from "../words/inbox.ts";
  import { relating } from "../words/relating.ts";
  import { exact, when } from "../words/time.ts";
  import { excerpt } from "./content.ts";
  import type { Inbox } from "./inbox.svelte.ts";
  import { nameOf, personAddress, postAddress } from "./links.ts";
  import Post from "./Post.svelte";

  interface Props {
    inbox: Inbox;
    alert: Alert;
    /** Tells the inbox when somebody can see this entry */
    watch: Attachment<HTMLElement>;
  }
  let { inbox, alert, watch }: Props = $props();
  const uid = $props.id();
  const api = getApi();
  const live = getLive();
  const { store, session } = api;
  const me = session!.acting!.account;

  const ICONS: Record<AlertType, IconName> = {
    follow: "you",
    follow_request: "you",
    mention: "reply",
    status: "write",
    quote: "quote",
    reblog: "boost",
    favourite: "like",
    moderation_warning: "moderation",
    "admin.report": "moderation",
    "admin.sign_up": "you",
  };

  const post = $derived(alert.post ? store.post(alert.post) : undefined);
  const warning = $derived(alert.type === "moderation_warning");
  const report = $derived(alert.type === "admin.report");
  const people = $derived(
    report ? [] : alert.people.flatMap((person) => store.account(person) ?? []),
  );
  const rest = $derived(report ? 0 : alert.count - people.length);
  /** Only the own post can be told by its first words. */
  const own = $derived(alert.type === "favourite" || alert.type === "reblog");
  const did = $derived.by(() => {
    const { did } = words();
    const { type, count } = alert;
    switch (type) {
      case "follow":
      case "favourite":
      case "reblog":
      case "admin.sign_up":
        return did[type](count === 1);
      case "mention":
        if (post?.visibility === "direct") return did.direct;
        return post?.in_reply_to_account_id === me.id ? did.reply : did.mention;
      case "quote":
        return ["pending", "rejected"].includes(post?.quote?.state ?? "")
          ? did.quoteRequest
          : did.quote;
      case "moderation_warning":
        return words().warned[alert.warning ?? ""] ?? words().decided;
      default:
        return did[type];
    }
  });
  const denied = $derived(
    alert.type === "follow_request" && !api.allows("manage_follows")
      ? explain(new Failure("denied"), preferences.language, {
          profile: me.acct,
        })
      : undefined,
  );

  async function dismiss(button: Element) {
    const refocus = keepFocus(button);
    try {
      const done = inbox.dismiss(alert);
      await refocus();
      await done;
    } catch (reason) {
      notices.fail(reason);
    }
  }

  let answering = $state(false);
  async function decide(
    button: Element,
    decision: "authorize" | "reject",
    said: (name: string) => string,
  ) {
    if (answering) return;
    answering = true;
    const refocus = keepFocus(button);
    const { key } = alert;
    const { acct } = people[0]!;
    try {
      await answer(api, alert.people[0]!, decision, alert);
      inbox.settle(key);
      live?.related();
      notices.show(said(acct));
    } catch (reason) {
      if (isFailure(reason, "missing")) {
        inbox.settle(key);
        notices.show(words().answered(acct));
      } else {
        notices.fail(reason, { profile: me.acct });
      }
    }
    answering = false;
    await refocus();
  }
</script>

<article aria-labelledby={uid} tabindex="-1" data-at={alert.id} {@attach watch}>
  <header>
    <span class="kind">
      {#if post || warning || people.length !== 1}
        <Icon
          name={post?.visibility === "direct" ? "direct" : ICONS[alert.type]}
        />
      {:else}
        <Avatar src={people[0]!.avatar_static} />
      {/if}
    </span>
    <div>
      <h2 id={uid}>
        <!-- The own profile is the sender of a decision about it. -->
        {#each warning ? [] : people as person, n (person.id)}
          {n ? (rest ? ", " : ` ${words().and} `) : ""}<a
            href={personAddress(person.acct)}
            data-open={post ? undefined : ""}
          >
            <bdi class="name">{nameOf(person)}</bdi>
            <!-- The post right below begins with the whole handle. -->
            {#if !post || own}<span class="handle">@{person.acct}</span>{/if}
          </a>{/each}
        {#if rest}{words().and} {words().others(rest)}{/if}
        {did}
      </h2>
      {#if inbox.fresh(alert.id)}<strong>{words().new}</strong>{/if}
      {#if !post || own}
        <p>
          <time
            datetime={alert.at}
            title={exact(alert.at, preferences.language)}
          >
            {when(alert.at, now(), preferences.language)}
          </time>
        </p>
      {/if}
    </div>
    <button
      type="button"
      class="dismiss"
      aria-label={words().dismiss}
      aria-describedby={uid}
      title={words().dismiss}
      onclick={({ currentTarget }) => dismiss(currentTarget)}
    >
      <Icon name="close" />
    </button>
  </header>
  {#if post && own}
    <a class="own" data-open href={postAddress(me.acct, post.id)}>
      <bdi lang={post.language || undefined}>
        {post.spoiler_text ||
          excerpt(post.content) ||
          post.media_attachments[0]?.description ||
          words().wordless}
      </bdi>
    </a>
  {:else if post}
    <Post id={post.id} within />
  {:else if warning}
    <a class="decision" data-open href={APPEAL}>{words().read}</a>
  {:else if report && alert.report}
    <a class="decision" data-open href={caseAddress(alert.report)}>
      {words().openCase}
    </a>
  {:else if alert.type === "admin.sign_up"}
    <a class="decision" data-open href={PEOPLE}>{words().openPeople}</a>
  {:else if alert.type === "follow_request"}
    {#if denied}
      <p class="denied">{denied}</p>
    {:else}
      <div class="decisions">
        <Button
          main
          aria-disabled={answering}
          aria-describedby={uid}
          onclick={({ currentTarget }) =>
            decide(currentTarget, "authorize", relating().approved)}
        >
          {relating().approve}
        </Button>
        <Button
          aria-disabled={answering}
          aria-describedby={uid}
          onclick={({ currentTarget }) =>
            decide(currentTarget, "reject", relating().rejected)}
        >
          {relating().reject}
        </Button>
      </div>
    {/if}
  {/if}
</article>

<style>
  article {
    display: grid;
    /* A long word must not widen the page. */
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  header {
    display: grid;
    grid-template-columns: 2.75rem minmax(0, 1fr) 2.75rem;
    gap: var(--space-3);
  }

  .kind {
    display: grid;
    place-items: start center;
    color: var(--quiet);
  }

  h2 {
    display: inline;
    margin: 0;
    font-size: inherit;
    font-weight: inherit;
    overflow-wrap: anywhere;
  }

  h2 a {
    color: inherit;
    text-decoration: none;
  }

  a:hover {
    text-decoration: underline;
  }

  .name {
    display: inline-block;
    max-inline-size: 100%;
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
    vertical-align: bottom;
    white-space: nowrap;
  }

  .handle {
    unicode-bidi: isolate;
  }

  .handle,
  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  strong {
    margin-inline-start: var(--space-1);
    color: var(--pine);
    font-size: var(--text-hint);
  }

  .dismiss {
    display: grid;
    place-items: center;
    align-self: start;
    inline-size: 2.75rem;
    block-size: 2.75rem;
    margin-block-start: calc(-1 * var(--space-2));
    padding: 0;
    background: none;
    border: 0;
    border-radius: var(--round-control);
    color: var(--quiet);
  }

  /* The rest stands below the sentence. A whole post needs the width. */
  .own,
  .decision,
  .decisions,
  .denied {
    margin-inline-start: calc(2.75rem + var(--space-3));
  }

  .own {
    display: -webkit-box;
    overflow: hidden;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    max-inline-size: var(--measure);
    color: var(--quiet);
    overflow-wrap: anywhere;
    text-decoration: none;
  }

  .decision {
    display: grid;
    align-items: center;
    justify-self: start;
    min-block-size: 2.75rem;
  }

  .decisions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }
</style>

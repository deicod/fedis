<script lang="ts">
  import type { Snippet } from "svelte";
  import type { Account, Post } from "../api/entities.ts";
  import { audiences } from "../api/writing.ts";
  import Avatar from "../parts/Avatar.svelte";
  import Button from "../parts/Button.svelte";
  import Icon from "../parts/Icon.svelte";
  import { now } from "../shell/clock.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { words } from "../words/post.ts";
  import { exact, when } from "../words/time.ts";
  import Content from "./Content.svelte";
  import {
    nameOf,
    personAddress,
    postAddress,
    quoteAddress,
    replyAddress,
  } from "./links.ts";
  import Media from "./Media.svelte";
  import More from "./More.svelte";
  import Poll from "./Poll.svelte";
  import Preview from "./Preview.svelte";
  import Quote from "./Quote.svelte";
  import Reactions from "./Reactions.svelte";
  import Relation from "./Relation.svelte";
  import Versions from "./Versions.svelte";

  interface Props {
    /** A post or a boost in the store. Without it nothing appears. */
    id: string;
    /** Its part in another post or in the composer. Nobody can choose it there. */
    part?: "quote" | "answered" | "quoting";
    /** It stands below the heading of an entry in the inbox. */
    within?: boolean;
    /** Ends the one post somebody has opened. It also shows the exact time. */
    details?: Snippet<[Post]>;
  }
  let { id, part, within = false, details }: Props = $props();
  const uid = $props.id();
  const api = getApi();
  const { store, session } = api;

  const found = $derived(store.post(id));
  const booster = $derived(found?.reblog && store.account(found.account));
  const post = $derived(found?.reblog ? store.post(found.reblog) : found);
  const author = $derived(post && store.account(post.account));
  const own = $derived(post?.account === session?.acting?.account.id);

  const restricted = $derived(
    post?.visibility === "private" || post?.visibility === "direct",
  );
  /** Fedis reports posts for followers and for chosen people as `private`. */
  const audience = $derived(
    post?.visibility !== "private"
      ? words()[post?.visibility ?? "public"]
      : own
        ? words().followers
        : words().limited,
  );
  const quote = $derived(
    part === "quote" || part === "quoting" ? undefined : post?.quote,
  );
  const showConversation = $derived(!part && !details);
  /** A post takes the focus as a whole. A part belongs to something else. */
  const name = $derived(
    part
      ? { "aria-label": words()[part === "answered" ? part : "quote"] }
      : { "aria-labelledby": uid, tabindex: -1 },
  );
  /** Whoever may edit a post may delete it as well. */
  const changeable = $derived(
    own && !!post && audiences(api, "edit").includes(post.visibility),
  );
  let open = $state(false);
  /** The earlier versions are on screen. */
  let comparing = $state(false);
</script>

{#snippet person(account: Account)}
  <bdi class="name">{nameOf(account)}</bdi>
  <span class="handle">@{account.acct}</span>
{/snippet}

{#if post && author}
  <article class={{ restricted }} {...name}>
    {#if booster}
      <p class="boost">
        <Icon name="boost" />
        <span>
          <a href={personAddress(booster.acct)}>{@render person(booster)}</a>
          {words().boosted}
        </span>
      </p>
    {/if}
    <header>
      <svelte:element this={within || part === "quote" ? "h3" : "h2"} id={uid}>
        <a href={personAddress(author.acct)}>
          <span class="avatar"><Avatar src={author.avatar_static} /></span>
          {@render person(author)}
        </a>
      </svelte:element>
      <p class="facts">
        <a
          class={{ "open-conversation": showConversation }}
          href={postAddress(author.acct, post.id)}
        >
          <time datetime={post.created_at}>
            {details
              ? exact(post.created_at, preferences.language)
              : when(post.created_at, now(), preferences.language)}
          </time>
          {#if showConversation}<span>{words().openConversation}</span>{/if}
        </a>
        <span class="audience"><Icon name={post.visibility} />{audience}</span>
        <!-- The opened post says when, next to its earlier versions. -->
        {#if post.edited_at && !details}
          {#if part}
            <span>{words().changed}</span>
          {:else}
            <button type="button" onclick={() => (comparing = true)}>
              {words().changed}
            </button>
          {/if}
        {/if}
        {#if post.visibility === "direct"}
          {#each post.mentions as { id, acct } (id)}
            <a class="handle" href={personAddress(acct)}>@{acct}</a>
          {/each}
        {/if}
      </p>
    </header>

    {#if post.spoiler_text}
      <p class="warning">{post.spoiler_text}</p>
      <Button aria-expanded={open} onclick={() => (open = !open)}>
        {open ? words().hidePost : words().showPost}
      </Button>
    {/if}
    {#if open || !post.spoiler_text}
      <Content {post} linkText />
      {#if post.poll}<Poll {post} part={!!part} />{/if}
      {#if post.media_attachments.length}
        <!-- Whoever opened the warning has already decided. -->
        <Media
          files={post.media_attachments}
          {restricted}
          sensitive={post.sensitive && !post.spoiler_text}
          {own}
        />
      {:else if post.card && !quote}
        <Preview card={post.card} />
      {/if}
      {#if quote}
        <Quote {post} chosen={!!details} />
      {/if}
    {/if}
    {@render details?.(post)}
    {#if !part && session?.acting}
      <footer>
        <a class="action" data-key="r" href={replyAddress(post.id)}>
          <Icon name="reply" /><span>{words().reply}</span>
        </a>
        {#if post.quote_approval.current_user !== "denied"}
          <a class="action" data-key="q" href={quoteAddress(post.id)}>
            <Icon name="quote" /><span>{words().quoteThis}</span>
          </a>
        {/if}
        <Reactions {post} />
        {#if changeable}
          <More {post} chosen={!!details} />
        {:else if !own}
          <Relation account={author} post={post.id} />
        {/if}
      </footer>
    {/if}
    {#if comparing}
      <Versions {post} onclose={() => (comparing = false)} />
    {/if}
  </article>
{/if}

<style>
  article {
    display: grid;
    /* A long word or an image must not widen the page. */
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  article > :global(button) {
    justify-self: start;
  }

  .restricted {
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
  }

  header {
    position: relative;
    min-block-size: 2.75rem;
    padding-inline-start: 3.5rem;
  }

  h2,
  h3 {
    margin: 0;
    font-size: inherit;
    font-weight: inherit;
  }

  header a,
  .boost a {
    color: inherit;
    text-decoration: none;
  }

  a:hover {
    text-decoration: underline;
  }

  .avatar {
    position: absolute;
    inset: 0 auto auto 0;
  }

  .avatar:dir(rtl) {
    inset: 0 0 auto auto;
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

  /* Never shorten a handle. Its end names the server. */
  .handle {
    overflow-wrap: anywhere;
    unicode-bidi: isolate;
  }

  .handle,
  .facts,
  .boost {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .facts,
  .boost,
  .audience {
    --icon: 1.25rem;
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
    align-items: center;
  }

  .boost {
    flex-wrap: nowrap;
    gap: var(--space-2);
  }

  .boost span {
    min-inline-size: 0;
  }

  .audience {
    gap: var(--space-1);
  }

  .open-conversation {
    display: inline-flex;
    flex-wrap: wrap;
    gap: 0 var(--space-2);
    align-items: center;
    min-block-size: 2rem;
  }

  .open-conversation span {
    color: var(--pine);
    text-decoration: underline;
  }

  .restricted > header .audience {
    color: var(--heather);
  }

  /* Easy to hit without making the line higher */
  .facts button {
    min-inline-size: 2.75rem;
    margin-block: -0.75rem;
    padding: 0.75rem 0;
    background: none;
    border: 0;
    color: inherit;
    font: inherit;
    text-decoration: underline;
  }

  .warning {
    max-inline-size: var(--measure);
    color: var(--resin);
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }

  footer {
    container-type: inline-size;
    display: flex;
    flex-wrap: wrap;
    margin: calc(-1 * var(--space-2));
  }

  footer :global(.action) {
    --icon: 1.25rem;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    box-sizing: border-box;
    min-inline-size: 2.75rem;
    min-block-size: 2.75rem;
    padding-inline: var(--space-2);
    color: var(--quiet);
    font-size: var(--text-hint);
    text-decoration: none;
  }

  /* All of them fit into one line on a phone. The words remain for a reader. */
  @container (width < 34rem) {
    footer :global(.action) {
      justify-content: center;
      padding-inline: 0;
    }

    footer :global(.action > span) {
      position: absolute;
      inline-size: 1px;
      overflow: hidden;
      clip-path: inset(50%);
      white-space: nowrap;
    }
  }
</style>

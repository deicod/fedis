<script lang="ts">
  import type { Snippet } from "svelte";
  import type { Evidence } from "../api/cases.ts";
  import type { Status } from "../api/entities.ts";
  import Button from "../parts/Button.svelte";
  import Icon from "../parts/Icon.svelte";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Content from "../read/Content.svelte";
  import { postAddress, visible } from "../read/links.ts";
  import Media from "../read/Media.svelte";
  import Preview from "../read/Preview.svelte";
  import { cases } from "../words/cases.ts";
  import { words as postWords } from "../words/post.ts";
  import { exact } from "../words/time.ts";

  /**
   * One reported post. It does not come from the store, because staff see posts
   * that the profile they act for has blocked. Nobody can answer it here.
   */
  interface Props {
    /** Its position in the report */
    at: number;
    /** The heading for another post that was kept with the selected one */
    title?: string;
    /** The post as everybody can read it now */
    status?: Status | undefined;
    /** What Fedis has kept of it. Somebody has opened that here. */
    kept?: Evidence | undefined;
    children?: Snippet;
  }
  let { at, title, status, kept, children }: Props = $props();
  const uid = $props.id();
  const words = $derived(cases());

  /** A boost has no text of its own. */
  const post = $derived(status?.reblog ?? status);
  const quoted = $derived(post?.quote?.quoted_status);
  const old = $derived(kept?.evidence);
  const audience = $derived(
    old?.audience ??
      (post?.visibility === "private" ? "limited" : post?.visibility),
  );
  /** The names of files. Those of another server are only known by these. */
  const files = $derived([
    ...(kept?.media.map(({ description }) => description) ?? []),
    ...(old?.documents?.map(({ name }) => name) ?? []),
  ]);
  const plain = (content: string) => ({
    ...{ content, language: null, mentions: [], tags: [] },
  });
  let open = $state(false);
</script>

<article tabindex="-1" aria-labelledby={uid}>
  <h3 id={uid}>
    {#if status && post}
      <a href={postAddress(status.account.acct, status.id)}>
        <time datetime={status.created_at}>
          {exact(status.created_at, preferences.language)}
        </time>
      </a>
    {:else}
      {title ?? words.hidden(at)}
    {/if}
  </h3>
  {#if audience}
    <p class="audience">
      <Icon
        name={audience === "followers" || audience === "limited"
          ? "private"
          : audience}
      />{postWords()[audience]}
    </p>
  {/if}
  {#if old}
    <p class="hint">{words.kept}</p>
    {#if old.boost_of_id !== null}<p class="hint">{words.boost}</p>{/if}
    {#if old.warning}
      <p class="warning" dir="auto">{old.warning}</p>
    {/if}
    {#if old.content}
      <Content post={plain(old.content)} />
    {:else if old.boost_of_id === null}
      <p class="hint">{words.noText}</p>
    {/if}
    {@render answers(old.poll ?? [])}
    {#if files.length}
      <ul>
        {#each files as name, index (index)}
          <li>
            <span dir="auto">{name && visible(name) ? name : words.file}</span>
          </li>
        {/each}
      </ul>
      <p class="hint">{words.files}</p>
    {/if}
  {:else if status && post}
    {#if status.reblog}
      <p class="hint">{words.boosted(status.reblog.account.acct)}</p>
    {/if}
    {#if post.spoiler_text}
      <p class="warning" dir="auto">{post.spoiler_text}</p>
      <Button aria-expanded={open} onclick={() => (open = !open)}>
        {open ? postWords().hidePost : postWords().showPost}
      </Button>
    {/if}
    {#if open || !post.spoiler_text}
      <Content {post} />
      {@render answers(post.poll?.options.map(({ title }) => title) ?? [])}
      {#if post.media_attachments.length}
        <Media
          files={post.media_attachments}
          restricted={false}
          sensitive={post.sensitive && !post.spoiler_text}
          own={false}
        />
      {:else if post.card && !quoted}
        <Preview card={post.card} />
      {/if}
      {#if quoted}
        <blockquote>
          <p class="hint">{words.quoted(quoted.account.acct)}</p>
          <Content post={quoted} />
        </blockquote>
      {/if}
    {/if}
  {/if}
  {@render children?.()}
</article>

{#snippet answers(options: string[])}
  {#if options.length}
    <p class="hint">{postWords().poll}</p>
    <ul>
      {#each options as option, index (index)}<li>
          <span dir="auto">{option}</span>
        </li>{/each}
    </ul>
  {/if}
{/snippet}

<style>
  article {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
    overflow-wrap: anywhere;
  }

  article > :global(button) {
    justify-self: start;
  }

  h3 {
    font-size: inherit;
    line-height: inherit;
  }

  h3 a {
    display: inline-grid;
    align-items: center;
    min-block-size: 2.75rem;
  }

  .audience {
    --icon: 1.25rem;
    display: flex;
    gap: var(--space-1);
    align-items: center;
  }

  .audience,
  .hint {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .warning {
    font-weight: 600;
  }

  ul {
    margin: 0;
    padding-inline-start: var(--space-6);
  }

  blockquote {
    margin: 0;
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--rule);
  }
</style>

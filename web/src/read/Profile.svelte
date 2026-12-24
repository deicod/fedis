<script lang="ts">
  import type { Account } from "../api/entities.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { latest } from "../api/latest.ts";
  import {
    lookup,
    profile,
    profilePosts,
    relationships,
  } from "../api/reading.ts";
  import Avatar from "../parts/Avatar.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Icon from "../parts/Icon.svelte";
  import { entries } from "../shell/entries.ts";
  import { scroller } from "../shell/moving.ts";
  import {
    getApi,
    getLive,
    getPlace,
    getSignIn,
  } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { profile as words } from "../words/profile.ts";
  import { shell } from "../words/shell.ts";
  import Content from "./Content.svelte";
  import type { First } from "./feed.svelte.ts";
  import { nameOf, web } from "./links.ts";
  import Posts from "./Posts.svelte";

  const api = getApi();
  const { store } = api;
  const reader = api.session?.acting?.account.id;
  const place = getPlace();
  const signIn = getSignIn();
  const { signal } = place;
  const name = place.params["name"]!;

  /** What each part adds to the address of the profile */
  const PARTS = { posts: "", replies: "/with_replies", media: "/media" };
  const parts = Object.keys(PARTS) as (keyof typeof PARTS)[];
  const [path = ""] = place.address.split("?");
  const part = parts.findLast((part) => path.endsWith(PARTS[part]))!;
  const base = path.slice(0, path.length - PARTS[part].length);

  /** Somebody known from a post is there at once. */
  let id = $state(store.person(name));
  let gone = $state(false);
  /** Everything Fedis can say has arrived. */
  let complete = $state(false);
  let failure = $state.raw<unknown>();
  /** A header image that did not load */
  let broken = $state<string>();

  const account = $derived(gone || !id ? undefined : store.account(id));
  const relation = $derived(
    id && id !== reader ? store.relationship(id) : undefined,
  );
  /** The server of a remote person */
  const host = $derived(account?.acct.split("@")[1]);
  const original = $derived(host ? web(account!.url) : undefined);
  const counts = $derived(
    (
      [
        ["posts", account?.statuses_count],
        ["following", account?.following_count],
        ["followers", account?.followers_count],
      ] as const
    ).flatMap(([name, count]) =>
      count === undefined ? [] : [words().counts[name](count)],
    ),
  );
  const facts = $derived.by(() => {
    if (!relation) return [];
    const { following, followed_by, requested, requested_by } = relation;
    const both = following && followed_by;
    return [
      both && words().mutual,
      following && !both && words().following,
      requested && words().requested,
      followed_by && !both && words().followed,
      requested_by && words().asks,
    ].filter((fact) => fact !== false);
  });

  store.hold(() => ({ people: id ? [id] : [] }), signal);

  let finding: Promise<string> | undefined;
  /** Only the server knows who has the handle and whether we may see them. */
  const find = () =>
    (finding ??= lookup(api, name, { signal }).then(
      (found) => {
        id = found;
        void learn();
        return found;
      },
      (error) => {
        finding = undefined;
        gone = isFailure(error, "missing");
        throw error;
      },
    ));

  const reading = latest();
  /** Read what the lookup leaves out. Fedis may ask the person's own server. */
  async function read() {
    const current = reading();
    const options = { signal };
    try {
      await Promise.all([
        profile(api, id!, options),
        reader && id !== reader && relationships(api, [id!], options),
      ]);
      complete = true;
      if (current()) gone = false;
    } catch (error) {
      if (isFailure(error, "missing") && current()) gone = true;
      throw error;
    }
  }
  async function learn() {
    failure = undefined;
    try {
      await read();
    } catch (error) {
      failure = error;
    }
  }
  getLive()?.follow(
    {
      async refresh(gap) {
        if (complete) await read();
        else if (gap && failure) await learn();
      },
    },
    signal,
  );

  const first: First = async (api, options) =>
    profilePosts(api, await find(), part, options);
  // The posts say if this fails.
  find().catch(() => {});

  let nav = $state<HTMLElement>();
  $effect(() => {
    place.parts = nav;
    if (!nav || place.turned === undefined) return;
    // Another part begins where the last one stood, with the same link.
    scroller(nav).scrollTop += nav.getBoundingClientRect().top - place.turned;
    place.start = nav.querySelector<HTMLElement>("[aria-current]") ?? undefined;
    place.turned = undefined;
  });

  /** Fedis sends the text of a profile as HTML, but without links. */
  const text = (content: string) => ({
    content,
    language: null,
    mentions: [],
    tags: [],
  });
</script>

{#snippet about(account: Account)}
  <p class="handle">@{account.acct}</p>
  {#each facts as fact (fact)}<p>{fact}</p>{/each}
  {#if account.locked}
    <p class="hint"><Icon name="private" />{words().locked}</p>
  {/if}
  {#if account.limited}<p class="limited">{words().limited}</p>{/if}
  {#if account.note}<Content post={text(account.note)} />{/if}
  {#if account.fields.length}
    <dl>
      {#each account.fields as { name, value }, n (n)}
        <div>
          <dt><Content post={text(name)} /></dt>
          <dd><Content post={text(value)} bare /></dd>
        </div>
      {/each}
    </dl>
  {/if}
  {#if counts.length}
    <ul>
      {#each counts as count (count)}<li>{count}</li>{/each}
    </ul>
  {/if}
  {#if failure}
    <Empty
      text={explain(
        failure instanceof Failure ? failure : new Failure("unreachable"),
        preferences.language,
      )}
    >
      <Button onclick={learn}>{shell().retry}</Button>
    </Empty>
  {:else if host && complete && !counts.length}
    <p class="hint">{words().incomplete(host)}</p>
  {/if}
  {@render elsewhere()}
{/snippet}

{#snippet elsewhere()}
  {#if original}
    <a class="original" href={original.href}>
      {words().original(original.host)}
    </a>
  {/if}
{/snippet}

<Posts {first} {empty} {missing} end={host ? end : undefined}>
  <header>
    {#if account?.header_static}
      <div class="banner">
        {#if account.header_static !== broken}
          <img
            src={account.header_static}
            alt=""
            onerror={() => (broken = account?.header_static)}
          />
        {/if}
      </div>
    {/if}
    <span class="avatar"><Avatar src={account?.avatar_static ?? ""} /></span>
    <Title text="@{account?.acct ?? name}">
      <bdi>{account ? nameOf(account) : `@${name}`}</bdi>
    </Title>
    {#if account}{@render about(account)}{/if}
  </header>
  {#if !gone}
    <nav bind:this={nav} aria-label={words().parts}>
      {#each parts as one (one)}
        <a
          href={base + PARTS[one]}
          aria-current={one === part ? "page" : undefined}
        >
          {words()[one]}
        </a>
      {/each}
    </nav>
  {/if}
</Posts>

{#snippet empty()}
  <Empty text={part === "media" ? words().noMedia : words().noPosts} />
  {#if host}<p class="hint">{words().partial}</p>{/if}
{/snippet}

{#snippet end()}
  <div class="end">
    <p class="hint">{words().partial}</p>
    {@render elsewhere()}
  </div>
{/snippet}

{#snippet missing()}
  <Empty
    text={explain(new Failure("missing"), preferences.language, {
      about: "profile",
    })}
  >
    {#if signIn}
      <Button main onclick={signIn}>{shell().signIn}</Button>
    {:else}
      <a href="{entries.search}?{new URLSearchParams({ q: `@${name}` })}">
        {words().search} <bdi>@{name}</bdi>
      </a>
    {/if}
  </Empty>
{/snippet}

<style>
  header,
  .end {
    display: grid;
    /* A long word must not widen the page. */
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    justify-items: start;
  }

  header {
    padding-block-end: var(--space-4);
    overflow-wrap: anywhere;
  }

  header > :global(*) {
    max-inline-size: var(--measure);
  }

  .banner,
  dl {
    inline-size: 100%;
    max-inline-size: none;
  }

  .banner {
    block-size: 8rem;
    overflow: hidden;
    background: var(--rule);
    border-radius: var(--round-frame);
  }

  .banner img {
    display: block;
    inline-size: 100%;
    block-size: 100%;
    object-fit: cover;
  }

  .avatar {
    --avatar: 5rem;
    background: var(--page);
    border-radius: var(--round-control);
  }

  .banner + .avatar {
    position: relative;
    margin-block-start: calc(-1 * var(--space-12));
    margin-inline-start: var(--space-3);
    box-shadow: 0 0 0 3px var(--page);
  }

  /* Stacked marks must not reach the lines around the name. */
  bdi {
    display: block;
    overflow: clip;
  }

  .handle {
    margin-block-start: calc(-1 * var(--space-2));
    unicode-bidi: isolate;
  }

  .handle,
  .hint,
  ul {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .hint {
    --icon: 1.25rem;
    display: flex;
    gap: var(--space-1);
    align-items: center;
  }

  .limited {
    color: var(--clay);
  }

  dl,
  dd,
  ul {
    margin: 0;
    padding: 0;
  }

  dl > div {
    padding-block: var(--space-2);
    border-block-start: 1px solid var(--rule);
  }

  dl > div:last-child {
    border-block-end: 1px solid var(--rule);
  }

  dt {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  ul {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-4);
    list-style: none;
  }

  .original {
    padding-block: var(--space-2);
  }

  nav {
    display: flex;
    flex-wrap: wrap;
    border-block-end: 1px solid var(--rule);
  }

  nav a {
    display: grid;
    place-items: center;
    min-inline-size: 2.75rem;
    min-block-size: 2.75rem;
    padding-inline: var(--space-4);
    border-block-end: 3px solid transparent;
    text-decoration: none;
  }

  nav a:hover {
    text-decoration: underline;
  }

  nav a[aria-current] {
    border-color: currentcolor;
    color: var(--ink);
    font-weight: 600;
  }

  .end {
    padding-block: var(--space-4);
  }
</style>

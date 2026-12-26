<script lang="ts">
  import { Failure } from "../api/failure.ts";
  import { peoplePage, relationships } from "../api/reading.ts";
  import Avatar from "../parts/Avatar.svelte";
  import Empty from "../parts/Empty.svelte";
  import Parts from "../parts/Parts.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { people as words } from "../words/people.ts";
  import type { Kind } from "./feed.svelte.ts";
  import { nameOf, personAddress } from "./links.ts";
  import Posts from "./Posts.svelte";
  import Relation from "./Relation.svelte";

  const api = getApi();
  const { store } = api;
  const place = getPlace();
  const me = api.session!.acting!.account;

  const own = `/api/v1/accounts/${me.id}`;
  /** The address of each list, where its people come from and who may read it */
  const LISTS = {
    followers: {
      href: `${personAddress(me.acct)}/followers`,
      path: `${own}/followers`,
      right: "manage_follows",
    },
    following: {
      href: `${personAddress(me.acct)}/following`,
      path: `${own}/following`,
      right: "manage_follows",
    },
    requests: {
      href: "/follow_requests",
      path: "/api/v1/follow_requests",
      right: "manage_follows",
    },
    muted: { href: "/mutes", path: "/api/v1/mutes", right: "manage_blocks" },
    blocked: {
      href: "/blocks",
      path: "/api/v1/blocks",
      right: "manage_blocks",
    },
  };
  type List = keyof typeof LISTS;
  const all = Object.keys(LISTS) as List[];

  const [address = ""] = place.address.split("?");
  const ending = (path: string) => path.slice(path.lastIndexOf("/"));
  const list = all.find((one) => ending(LISTS[one].href) === ending(address))!;
  /** Whose followers the address names. Fedis tells only the profile itself. */
  const other = [me.acct.toLowerCase(), undefined].includes(
    place.params["name"]?.toLowerCase(),
  )
    ? undefined
    : place.params["name"];
  /** Somebody can ask or follow at any time. The rest happens here. */
  const live =
    list === "followers" || list === "requests" ? "notified" : undefined;

  const kind: Kind = {
    page: peoplePage,
    existing: ({ store }, ids) => ids.filter((id) => store.account(id)),
    keep: (people) => ({ people }),
    review: relationships,
  };
</script>

{#snippet head()}
  <Title text={words().title[list]} />
  <Parts
    label={words().parts}
    links={all.map((one) => ({
      href: LISTS[one].href,
      text: words().link[one],
      current: one === list && !other,
    }))}
  />
{/snippet}

{#if other}
  {@render head()}
  <Empty text={words().hidden(other)} />
{:else if !api.allows(LISTS[list].right)}
  {@render head()}
  <Empty
    text={explain(new Failure("denied"), preferences.language, {
      profile: me.acct,
    })}
  />
{:else}
  <!-- Whoever leaves the list by a command here can return to the same place. -->
  <Posts
    first={(api, options) =>
      peoplePage(api, `${LISTS[list].path}?limit=40`, options)}
    {kind}
    {live}
    news={(count, more) => words().fresh(count, more)}
    fixed
  >
    {@render head()}
    {#snippet row(id: string)}
      {const account = $derived(store.account(id))}
      {#if account}
        <article aria-labelledby="person-{id}" tabindex="-1">
          <h2 id="person-{id}">
            <a data-open href={personAddress(account.acct)}>
              <Avatar src={account.avatar_static} />
              <span>
                <bdi>{nameOf(account)}</bdi>
                <span class="handle">@{account.acct}</span>
              </span>
            </a>
          </h2>
          <Relation {account} describedby="person-{id}" />
        </article>
      {/if}
    {/snippet}
    {#snippet empty()}<Empty text={words().none[list](me.acct)} />{/snippet}
    {#snippet end()}<p class="end">{words().end}</p>{/snippet}
  </Posts>
{/if}

<style>
  article {
    display: grid;
    /* A long word must not widen the page. */
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-2);
  }

  h2 {
    margin: 0;
    font-size: inherit;
    font-weight: inherit;
  }

  a {
    display: grid;
    grid-template-columns: 2.75rem minmax(0, 1fr);
    gap: var(--space-3);
    align-items: center;
    min-block-size: 2.75rem;
    color: inherit;
    text-decoration: none;
  }

  a:hover {
    text-decoration: underline;
  }

  bdi {
    display: block;
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  /* Never shorten a handle. Its end names the server. */
  .handle {
    overflow-wrap: anywhere;
    unicode-bidi: isolate;
  }

  .handle,
  .end {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  article > :global(.relation) {
    margin-inline-start: calc(2.75rem + var(--space-3));
  }

  .end {
    padding-block: var(--space-4);
  }
</style>

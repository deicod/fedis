<script lang="ts">
  import { type Kind, KINDS, LONGEST, results } from "../api/finding.ts";
  import { isFailure } from "../api/failure.ts";
  import { relationships } from "../api/reading.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Parts from "../parts/Parts.svelte";
  import { getApi, getPlace, getSignIn } from "../shell/places.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { publicPosts } from "../words/public.ts";
  import { search as words } from "../words/search.ts";
  import { shell } from "../words/shell.ts";
  import { type First, type Kind as List, POSTS } from "./feed.svelte.ts";
  import { LOCAL, PUBLIC, resultsAddress } from "./links.ts";
  import Posts from "./Posts.svelte";
  import Result from "./Result.svelte";
  import Results from "./Results.svelte";
  import { target } from "./target.ts";

  const api = getApi();
  const place = getPlace();
  const signIn = getSignIn();
  const { searchParams } = new URL(place.address, location.origin);
  const q = (searchParams.get("q") ?? "").trim();
  const only = KINDS.find((kind) => kind === searchParams.get("type"));
  const long = new TextEncoder().encode(q).length > LONGEST;

  let text = $state(q);
  let input = $state<HTMLInputElement>();
  /** Fedis did not understand the operators. */
  let refused = $state(false);
  // Whoever asks for the empty page wants to write.
  $effect(() => {
    if (!q) place.start = input;
  });

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const next = text.trim();
    if (!next) return input?.focus();
    const aim = target(next, location);
    // Whatever has a name of its own opens, also from the page of one kind.
    location.assign(
      aim && "page" in aim
        ? aim.page
        : resultsAddress(next, aim ? undefined : only),
    );
  }

  const LISTS: Record<Kind, Omit<List, "page">> = {
    accounts: {
      existing: ({ store }, ids) => ids.filter((id) => store.account(id)),
      keep: (people) => ({ people }),
      ...(api.session?.acting && { review: relationships }),
    },
    hashtags: { existing: (_, ids) => ids, keep: () => ({}) },
    statuses: POSTS,
  };
  function list(kind: Kind): { first: First; kind: List } {
    const { page, first } = results(kind, q);
    return {
      kind: { ...LISTS[kind], page },
      async first(api, options) {
        try {
          return await first(api, options);
        } catch (error) {
          if (!isFailure(error, "refused")) throw error;
          refused = true;
          return {
            ids: [],
            partial: false,
            older: undefined,
            newer: undefined,
          };
        }
      },
    };
  }
</script>

{#snippet head()}
  <Title text={q ? words().title(q.slice(0, 80)) : shell().search}>
    {shell().search}
  </Title>
  <form role="search" onsubmit={submit}>
    <Field label={words().label}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          bind:this={input}
          bind:value={text}
          type="search"
          name="q"
          maxlength={LONGEST}
          autocapitalize="none"
          autocomplete="off"
          spellcheck="false"
          enterkeyhint="search"
        />
      {/snippet}
    </Field>
    <Button main type="submit">{words().submit}</Button>
  </form>
  {#if !q}{@render around()}{/if}
  {#if !q || !text.trim()}{@render operators()}{/if}
  {#if q && !long}
    <Parts
      label={words().parts}
      links={[undefined, ...KINDS].map((kind) => ({
        href: resultsAddress(q, kind),
        text: words()[kind ?? "everything"],
        current: kind === only,
      }))}
    />
  {/if}
{/snippet}

{#snippet operators()}
  <!-- Visitors cannot search posts, so none of these would do anything. -->
  {#if !signIn}
    <section>
      <h2>{words().narrow}</h2>
      <dl>
        {#each words().operators as [example, meaning] (example)}
          <div>
            <dt><code>{example}</code></dt>
            <dd>{meaning}</dd>
          </div>
        {/each}
      </dl>
      <p>{words().combine}</p>
    </section>
  {/if}
{/snippet}

{#snippet around()}
  <section>
    <h2>{publicPosts().look}</h2>
    <ul>
      <li><a href={LOCAL}>{publicPosts().localText}</a></li>
      <li><a href={PUBLIC}>{publicPosts().knownText}</a></li>
    </ul>
  </section>
{/snippet}

{#snippet door()}
  {#if signIn}
    <Empty text={words().visitor}>
      <Button onclick={signIn}>{shell().signIn}</Button>
    </Empty>
  {/if}
{/snippet}

{#if q && only && !long}
  <!-- Results keep their place, whatever happens to them meanwhile. -->
  <Posts {...list(only)} fixed>
    {@render head()}
    {#snippet row(id: string)}<Result kind={only} {id} />{/snippet}
    {#snippet empty()}
      {#if signIn && only === "statuses"}
        {@render door()}
      {:else}
        <Empty text={refused ? words().refused : words().none(q)} />
        {@render door()}
      {/if}
    {/snippet}
    {#snippet end()}
      {#if signIn}
        {@render door()}
      {:else}
        <p class="end">{words().end}</p>
      {/if}
    {/snippet}
  </Posts>
{:else}
  {@render head()}
  {#if long}<Empty text={words().long} />{:else if q}<Results {q} />{/if}
  {@render door()}
{/if}

<style>
  form {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: var(--space-2);
    align-items: end;
    margin-block: var(--space-4);
  }

  h2 {
    font-size: 1.125rem;
  }

  dl {
    margin: 0;
  }

  ul {
    margin: 0 0 var(--space-4);
    padding: 0;
    list-style: none;
  }

  li a {
    display: flex;
    align-items: center;
    min-block-size: 2.75rem;
  }

  dl > div {
    padding-block: var(--space-2);
    border-block-end: 1px solid var(--rule);
  }

  dt {
    overflow-wrap: anywhere;
  }

  dd {
    margin: 0;
  }

  dd,
  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  p {
    max-inline-size: var(--measure);
    padding-block: var(--space-4);
  }
</style>

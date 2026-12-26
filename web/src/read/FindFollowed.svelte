<script lang="ts">
  import type { Snippet } from "svelte";
  import type { Account } from "../api/entities.ts";
  import { Failure } from "../api/failure.ts";
  import { latest } from "../api/latest.ts";
  import { followedPeople } from "../api/lists.ts";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { lists as words } from "../words/lists.ts";

  /** Find people whom the acting profile follows, while somebody types. */
  interface Props {
    /** Learn what the rows need to know about these people. */
    prepare: (people: Account[]) => Promise<unknown>;
    row: Snippet<[Account]>;
  }
  let { prepare, row }: Props = $props();
  const api = getApi();
  const { signal } = getPlace();
  /** Wait until somebody has stopped typing. */
  const PAUSE = 300;

  let text = $state("");
  let found = $state.raw<Account[]>();
  let failure = $state<string>();
  const asking = latest();

  $effect(() => {
    const q = text.trim().replace(/^@/, "");
    if (!q) {
      asking()();
      found = failure = undefined;
      return;
    }
    const timer = setTimeout(async () => {
      const current = asking();
      try {
        const people = await followedPeople(api, q, { signal });
        await prepare(people);
        if (!current()) return;
        found = people;
        failure = undefined;
      } catch (error) {
        if (error instanceof DOMException || !current()) return;
        found = undefined;
        failure = explain(
          error instanceof Failure ? error : new Failure("unreachable"),
          preferences.language,
        );
      }
    }, PAUSE);
    return () => clearTimeout(timer);
  });
</script>

<section>
  <Field label={words().find} hint={words().findHint}>
    {#snippet control(attributes)}
      <input
        {...attributes}
        bind:value={text}
        type="search"
        maxlength="100"
        autocapitalize="none"
        autocomplete="off"
        spellcheck="false"
      />
    {/snippet}
  </Field>
  <div role="status">
    {#if failure}<Empty text={failure} />
    {:else if found && !found.length}<Empty text={words().nobodyFound} />{/if}
  </div>
  {#if found?.length}
    <ul>
      {#each found as person (person.id)}<li>{@render row(person)}</li>{/each}
    </ul>
  {/if}
</section>

<style>
  section {
    padding-block-end: var(--space-4);
    border-block-end: 1px solid var(--rule);
  }

  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }

  li {
    padding-block-start: var(--space-4);
  }
</style>

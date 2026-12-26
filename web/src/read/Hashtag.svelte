<script lang="ts">
  import type { Tag } from "../api/entities.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { followHashtag, hashtag } from "../api/finding.ts";
  import { hashtagPosts } from "../api/reading.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { hashtags as words } from "../words/search.ts";
  import Posts from "./Posts.svelte";

  const api = getApi();
  const live = getLive();
  const place = getPlace();
  const { signal } = place;
  const name = place.params["tag"]!;
  const profile = api.session?.acting?.account.acct;

  let tag = $state.raw<Tag>();
  let invalid = $state(false);
  /** What somebody has just chosen. Fedis has not answered yet. */
  let wish = $state<boolean>();
  const following = $derived(wish ?? tag?.following);
  const refusal = $derived(
    profile && !api.allows("manage_follows")
      ? explain(new Failure("denied"), preferences.language, { profile })
      : undefined,
  );

  async function read() {
    const before = tag;
    try {
      const now = await hashtag(api, name, { signal });
      // Somebody has decided meanwhile, so this answer can be older.
      if (wish === undefined && tag === before) tag = now;
    } catch (error) {
      invalid = isFailure(error, "missing");
    }
  }
  void read();
  live?.follow(
    {
      // A colleague can follow it as well, and the first answer can fail.
      async refresh(gap) {
        if (gap || (!tag && !invalid)) await read();
      },
    },
    signal,
  );

  async function follow(on: boolean) {
    if (refusal) return notices.show(refusal);
    if (wish !== undefined) return;
    wish = on;
    try {
      tag = await followHashtag(api, name, on);
      const text = words()[on ? "followed" : "unfollowed"](tag.name);
      notices.show(text, () => void follow(!on));
      // Home gains or loses these posts.
      live?.related();
    } catch (error) {
      notices.fail(error, profile ? { profile } : {});
      // An answer can get lost after the change.
      tag = await hashtag(api, name).catch(() => tag);
    } finally {
      wish = undefined;
    }
  }
</script>

<Posts first={hashtagPosts(name)}>
  <header>
    <Title text="#{tag?.name ?? name}" />
    {#if !invalid}<p>{words().about}</p>{/if}
    {#if profile && following !== undefined}
      <Button
        main={!following}
        aria-disabled={wish !== undefined || !!refusal}
        title={refusal}
        onclick={() => follow(!following)}
      >
        {words()[following ? "unfollow" : "follow"]}
      </Button>
    {/if}
  </header>
  {#snippet empty()}
    <Empty text={invalid ? words().invalid : words().none(tag?.name ?? name)} />
  {/snippet}
</Posts>

<style>
  header {
    display: grid;
    /* A long word must not widen the page. */
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    justify-items: start;
    padding-block-end: var(--space-4);
    border-block-end: 1px solid var(--rule);
    overflow-wrap: anywhere;
  }

  p {
    max-inline-size: var(--measure);
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

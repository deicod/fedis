<script lang="ts">
  import { knownPosts, localPosts } from "../api/reading.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Parts from "../parts/Parts.svelte";
  import { getPlace } from "../shell/places.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { publicPosts as words } from "../words/public.ts";
  import { LOCAL, PUBLIC } from "./links.ts";
  import Posts from "./Posts.svelte";

  /** Everybody can read these. Nothing announces new ones, so somebody asks. */
  const place = getPlace();
  const local = place.address.startsWith(LOCAL);
  let busy = $state(false);

  async function refresh() {
    if (busy) return;
    busy = true;
    try {
      await place.keeper?.restart?.();
    } finally {
      busy = false;
    }
  }
</script>

<Posts first={local ? localPosts : knownPosts}>
  <header>
    <Title text={words().title} />
    <Parts
      label={words().parts}
      links={[
        { href: LOCAL, text: words().local, current: local },
        { href: PUBLIC, text: words().known, current: !local },
      ]}
    />
    <p>{local ? words().localText : words().knownText}</p>
    <Button aria-disabled={busy} onclick={refresh}>{words().refresh}</Button>
  </header>
  {#snippet empty()}<Empty text={words().none} />{/snippet}
</Posts>

<style>
  header {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    justify-items: start;
    padding-block-end: var(--space-4);
    border-block-end: 1px solid var(--rule);
  }

  header > :global(nav) {
    justify-self: stretch;
  }

  p {
    max-inline-size: var(--measure);
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

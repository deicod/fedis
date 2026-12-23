<script lang="ts">
  import type { Card } from "../api/entities.ts";
  import { visible, web } from "./links.ts";

  let { card }: { card: Card } = $props();
  const url = $derived(web(card.url));
  let pictured = $state(true);
</script>

{#if url}
  <a href={url.href}>
    {#if card.image && pictured}
      <img
        src={card.image}
        alt=""
        loading="lazy"
        decoding="async"
        onerror={() => (pictured = false)}
      />
    {/if}
    <span>
      <small>{url.host}</small>
      {#if visible(card.title)}<strong><bdi>{card.title}</bdi></strong>{/if}
    </span>
  </a>
{/if}

<style>
  a {
    display: flex;
    gap: var(--space-3);
    align-items: center;
    min-block-size: 2.75rem;
    text-decoration: none;
  }

  a:hover strong {
    text-decoration: underline;
  }

  img {
    flex: none;
    inline-size: 6rem;
    aspect-ratio: 4 / 3;
    object-fit: cover;
    background: var(--rule);
    border-radius: var(--round-control);
  }

  span {
    display: grid;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }

  small {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  strong {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    overflow: hidden;
  }
</style>

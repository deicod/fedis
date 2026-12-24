<script lang="ts">
  import Icon from "./Icon.svelte";

  /** The name of the person stands next to it. */
  let { src }: { src: string } = $props();
  let failed = $state<string>();
</script>

<span>
  {#if src && src !== failed}
    <img
      {src}
      alt=""
      loading="lazy"
      decoding="async"
      onerror={() => (failed = src)}
    />
  {:else}
    <Icon name="you" />
  {/if}
</span>

<style>
  span {
    display: grid;
    place-items: center;
    inline-size: var(--avatar, 2.75rem);
    block-size: var(--avatar, 2.75rem);
    overflow: hidden;
    background: var(--rule);
    border-radius: var(--round-control);
    color: var(--quiet);
  }

  img {
    inline-size: 100%;
    block-size: 100%;
    object-fit: cover;
  }
</style>

<script lang="ts">
  import Avatar from "../parts/Avatar.svelte";

  /** The images at the top of a profile. Their parent sets them below each other. */
  let { avatar, header }: { avatar: string; header: string } = $props();
  /** A header image that did not load */
  let broken = $state<string>();
</script>

{#if header}
  <div class="banner">
    {#if header !== broken}
      <img src={header} alt="" onerror={() => (broken = header)} />
    {/if}
  </div>
{/if}
<span class="avatar"><Avatar src={avatar} /></span>

<style>
  .banner {
    inline-size: 100%;
    max-inline-size: none;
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
</style>

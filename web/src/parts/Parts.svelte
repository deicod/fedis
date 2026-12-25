<script lang="ts">
  interface Props {
    label: string;
    /** Each part is a page of its own. */
    links: { href: string; text: string; current: boolean }[];
    element?: HTMLElement | undefined;
  }
  let { label, links, element = $bindable() }: Props = $props();
</script>

<nav bind:this={element} aria-label={label}>
  {#each links as { href, text, current } (href)}
    <a {href} aria-current={current ? "page" : undefined}>{text}</a>
  {/each}
</nav>

<style>
  nav {
    display: flex;
    flex-wrap: wrap;
    border-block-end: 1px solid var(--rule);
  }

  a {
    display: grid;
    place-items: center;
    min-inline-size: 2.75rem;
    min-block-size: 2.75rem;
    padding-inline: var(--space-4);
    border-block-end: 3px solid transparent;
    text-decoration: none;
  }

  a:hover {
    text-decoration: underline;
  }

  a[aria-current] {
    border-color: currentcolor;
    color: var(--ink);
    font-weight: 600;
  }
</style>

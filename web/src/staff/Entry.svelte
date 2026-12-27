<script lang="ts">
  /** A case or an appeal in the queue */
  interface Props {
    /** Its own in the whole queue */
    id: string;
    href: string;
    name: string;
    open: boolean;
    reason: string;
    /** What somebody has written, untrusted plain text */
    text: string;
    facts: string[];
    signals?: string[];
  }
  let {
    id,
    href,
    name,
    open,
    reason,
    text,
    facts,
    signals = [],
  }: Props = $props();
  const uid = $props.id();
</script>

<li data-id={id} class={{ open }}>
  <article
    tabindex="-1"
    aria-labelledby="{uid}-name"
    aria-describedby="{uid}-reason"
  >
    <h2 id="{uid}-name">
      <a {href} data-open aria-current={open ? "true" : undefined}>
        <bdi>{name}</bdi>
      </a>
    </h2>
    <p id="{uid}-reason" class="reason" dir="auto">{reason}</p>
    {#if text}<p class="comment" dir="auto">{text}</p>{/if}
    <p class="facts">
      {#each facts as fact (fact)}<span>{fact}</span>{/each}
    </p>
    {#each signals as signal (signal)}<p class="signal">{signal}</p>{/each}
  </article>
</li>

<style>
  li {
    border-block-end: 1px solid var(--rule);
  }

  article {
    position: relative;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-1);
    padding: var(--space-4) var(--space-3);
  }

  .open > article {
    background: var(--sheet);
    border-inline-start: 3px solid var(--pine);
    padding-inline-start: calc(var(--space-3) - 3px);
  }

  h2 {
    font-size: inherit;
    line-height: inherit;
    overflow-wrap: anywhere;
  }

  h2 a {
    color: inherit;
    text-decoration: none;
  }

  /* The whole case is a target for a finger. */
  h2 a::after {
    position: absolute;
    inset: 0;
    content: "";
  }

  article:hover h2 a {
    text-decoration: underline;
  }

  .reason,
  .comment {
    display: -webkit-box;
    overflow: hidden;
    overflow-wrap: anywhere;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    unicode-bidi: plaintext;
  }

  .comment,
  .facts {
    color: var(--quiet);
  }

  .facts,
  .signal {
    font-size: var(--text-hint);
  }

  .facts {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
  }

  .signal {
    padding-inline-start: var(--space-2);
    border-inline-start: 3px solid var(--resin);
  }
</style>

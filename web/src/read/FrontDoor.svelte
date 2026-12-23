<script lang="ts">
  import license from "../parts/typeface/OFL.txt?url";
  import Title from "../shell/Title.svelte";
  import { frontDoor } from "../words/front-door.ts";
  import { shell } from "../words/shell.ts";

  const words = $derived(frontDoor());
</script>

<div class="door">
  <Title text="Fedis" />
  <p>{words.promise}</p>

  <section>
    <h2>{words.public}</h2>
    <p>{words.publicText}</p>
  </section>
  <section class="closed">
    <h2>{words.followers}</h2>
    <p>{words.followersText}</p>
  </section>

  <p class="hint">{shell().unfinishedText}</p>
  <p class="hint"><a href={license}>{words.license}</a></p>
</div>

<style>
  .door {
    --title: var(--text-door);
    display: grid;
    gap: var(--space-4);
  }

  h2 {
    font-size: inherit;
  }

  p {
    max-width: var(--measure);
  }

  section {
    padding: var(--space-4) 0;
    border-bottom: 1px solid var(--rule);
  }

  .closed {
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
  }

  .closed h2 {
    color: var(--heather);
  }

  .hint {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

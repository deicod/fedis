<script lang="ts">
  import license from "../parts/typeface/OFL.txt?url";
</script>

<main>
  <h1>Fedis</h1>
  <p>Every post shows who can read it.</p>

  <section>
    <h2>Public</h2>
    <p>Anyone can read this, with or without an account.</p>
  </section>
  <section class="closed">
    <h2>Followers</h2>
    <p>Only the author's followers can read this.</p>
  </section>

  <p class="hint">
    This web client is still being built. Until it is ready, use Elk or Mastodon
    for Android with this server.
  </p>
  <p class="hint"><a href={license}>License of the typeface</a></p>
</main>

<style>
  main {
    display: grid;
    gap: var(--space-4);
    max-width: 38rem;
    padding: var(--space-8) var(--space-4);
  }

  h1 {
    font-size: var(--text-door);
    line-height: 1.2;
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

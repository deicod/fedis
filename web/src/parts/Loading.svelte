<script lang="ts">
  import { shell } from "../words/shell.ts";
</script>

<p role="status">{shell().loading}</p>

<style>
  p {
    padding-block: var(--space-4);
    color: var(--quiet);
    /* Most pages arrive sooner. */
    animation: appear 0s 300ms backwards;
  }

  @keyframes appear {
    from {
      visibility: hidden;
    }
  }
</style>

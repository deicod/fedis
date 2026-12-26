<script lang="ts">
  import Button from "../parts/Button.svelte";
  import { access as words } from "../words/access.ts";

  /** Puts a text into the clipboard, only when somebody asks for it. */
  interface Props {
    text: string;
    /** What to say then. A secret should not stay there. */
    done?: string;
  }
  let { text, done = words().copied }: Props = $props();
  let said = $state("");

  async function copy() {
    try {
      await navigator.clipboard.writeText(text);
      said = done;
    } catch {
      said = words().copyFailed;
    }
  }
</script>

<Button onclick={copy}>{words().copy}</Button>
<p role="status">{said}</p>

<style>
  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  p:empty {
    display: none;
  }
</style>

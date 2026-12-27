<script lang="ts">
  import type { Snippet } from "svelte";
  import { shell } from "../words/shell.ts";
  import Button from "./Button.svelte";
  import Dialog from "./Dialog.svelte";

  /** A question before something is lost. Closing it changes nothing. */
  interface Props {
    title: string;
    /** What happens then */
    text?: string;
    /** The same in several paragraphs */
    children?: Snippet;
    yes: string;
    /** How to say no */
    no?: string;
    onyes: () => void;
    onclose: () => void;
  }
  let {
    title,
    text,
    children,
    yes,
    no = shell().cancel,
    onyes,
    onclose,
  }: Props = $props();

  let done = false;
  /** Chromium reports the end late. By then the same question can be open again. */
  function finish() {
    if (done) return;
    done = true;
    onclose();
  }
  /** Closing it properly returns the focus. */
  function close({ currentTarget }: MouseEvent) {
    (currentTarget as Element).closest("dialog")!.close();
    finish();
  }
</script>

<Dialog {title} onclose={finish}>
  {#if children}{@render children()}{:else}<p>{text}</p>{/if}
  <div>
    <Button onclick={close}>{no}</Button>
    <Button
      main
      onclick={(event) => {
        onyes();
        close(event);
      }}
    >
      {yes}
    </Button>
  </div>
</Dialog>

<style>
  div {
    display: flex;
    flex-wrap: wrap;
    justify-content: end;
    gap: var(--space-3);
    margin-block-start: var(--space-6);
  }
</style>

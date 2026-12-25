<script lang="ts">
  import { shell } from "../words/shell.ts";
  import Button from "./Button.svelte";
  import Dialog from "./Dialog.svelte";

  /** A question before something is lost. Closing it changes nothing. */
  interface Props {
    title: string;
    /** What happens then */
    text: string;
    yes: string;
    /** How to say no */
    no?: string;
    onyes: () => void;
    onclose: () => void;
  }
  let {
    title,
    text,
    yes,
    no = shell().cancel,
    onyes,
    onclose,
  }: Props = $props();

  /** Closing it properly returns the focus. */
  const close = ({ currentTarget }: MouseEvent) =>
    (currentTarget as Element).closest("dialog")!.close();
</script>

<Dialog {title} {onclose}>
  <p>{text}</p>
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

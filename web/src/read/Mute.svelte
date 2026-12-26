<script lang="ts">
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Field from "../parts/Field.svelte";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { relating } from "../words/relating.ts";
  import { shell } from "../words/shell.ts";
  import { span } from "../words/time.ts";

  /** Says what a mute does and asks how long it lasts. */
  interface Props {
    name: string;
    /** Zero stands for a mute without an end. */
    onyes: (seconds: number) => void;
    onclose: () => void;
  }
  let { name, onyes, onclose }: Props = $props();
  const words = $derived(relating().mute);

  const HOUR = 60 * 60;
  const CHOICES = [HOUR, 24 * HOUR, 7 * 24 * HOUR, 30 * 24 * HOUR];
  let seconds = $state(0);

  /** Closing it properly returns the focus. */
  const close = ({ currentTarget }: MouseEvent) =>
    (currentTarget as Element).closest("dialog")!.close();
</script>

<Dialog title={words.title(name)} {onclose}>
  <p>{words.text(name)}</p>
  <Field label={words.duration}>
    {#snippet control(attributes)}
      <select {...attributes} bind:value={seconds}>
        <option value={0}>{words.forever}</option>
        {#each CHOICES as choice (choice)}
          <option value={choice}>{span(choice, preferences.language)}</option>
        {/each}
      </select>
    {/snippet}
  </Field>
  <div>
    <Button onclick={close}>{shell().cancel}</Button>
    <Button
      main
      onclick={(event) => {
        onyes(seconds);
        close(event);
      }}
    >
      {words.yes}
    </Button>
  </div>
</Dialog>

<style>
  p {
    margin-block-end: var(--space-4);
  }

  div {
    display: flex;
    flex-wrap: wrap;
    justify-content: end;
    gap: var(--space-3);
    margin-block-start: var(--space-6);
  }
</style>

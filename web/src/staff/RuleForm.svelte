<script lang="ts">
  import { Failure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getPlace } from "../shell/places.svelte.ts";
  import { shell } from "../words/shell.ts";
  import { writing } from "../words/writing.ts";
  import { excess } from "./instance.svelte.ts";
  import { blank } from "../write/length.ts";

  /** The words of one rule. A failure keeps them. */
  interface Props {
    label: string;
    text: string;
    /** What the button does */
    yes: string;
    /** What a colleague has done to this rule meanwhile */
    said?: string | undefined;
    busy: boolean;
    say: (failure: Failure, draft?: boolean) => string;
    onsave: () => Promise<void>;
    /** Give up the text. Without it the form always stays. */
    onclose?: () => void;
  }
  let {
    label,
    text = $bindable(),
    yes,
    said,
    busy,
    say,
    onsave,
    onclose,
  }: Props = $props();
  const { signal } = getPlace();
  let form: HTMLFormElement;
  let failure = $state.raw<Failure>();
  const over = $derived(excess(text));
  const idle = $derived(busy || blank(text));

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (idle) return;
    failure = undefined;
    // The last result says nothing about this attempt.
    notices.close();
    if (over) return form.querySelector("textarea")!.focus();
    try {
      await onsave();
    } catch (error) {
      if (error instanceof DOMException) return;
      if (!(error instanceof Failure)) throw error;
      if (signal.aborted) return void notices.show(say(error));
      failure = error;
    }
  }
</script>

<form bind:this={form} onsubmit={submit} novalidate>
  <Field {label} error={over ? writing().tooLong(over) : undefined}>
    {#snippet control(attributes)}
      <textarea {...attributes} rows="2" dir="auto" bind:value={text}
      ></textarea>
    {/snippet}
  </Field>
  {#if failure}
    <p role="alert">{say(failure, true)}</p>
  {:else if said}
    <p role="alert">{said}</p>
  {/if}
  <div>
    <Button main={!!onclose} type="submit" aria-disabled={idle}>{yes}</Button>
    {#if onclose}<Button onclick={onclose}>{shell().cancel}</Button>{/if}
  </div>
</form>

<style>
  form {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  p {
    color: var(--clay);
    overflow-wrap: anywhere;
  }

  div {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  textarea {
    max-block-size: 20rem;
    resize: vertical;
    field-sizing: content;
  }
</style>

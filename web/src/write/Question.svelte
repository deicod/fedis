<script lang="ts">
  import type { PollLimits } from "../api/entities.ts";
  import Field from "../parts/Field.svelte";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { now } from "../shell/clock.ts";
  import { exact, span } from "../words/time.ts";
  import { writing } from "../words/writing.ts";
  import { scalars } from "./length.ts";
  import { durations, fields, type Question } from "./question.ts";

  interface Props {
    question: Question;
    limits: PollLimits | undefined;
    /** The language of the post */
    language: string;
    /** The answer to correct and why */
    wrong: { at?: number; text: string } | undefined;
  }
  let { question = $bindable(), limits, language, wrong }: Props = $props();
  const words = $derived(writing());

  const over = (text = "") =>
    scalars(text.trim()) - (limits?.max_characters_per_option ?? Infinity);

  function write(at: number, text: string) {
    const { choices } = question;
    // Whoever leaves a field out has written nothing there.
    question.choices = Array.from(
      { length: Math.max(choices.length, at + 1) },
      (_, index) => (index === at ? text : (choices[index] ?? "")),
    );
  }
</script>

<div class="question">
  {#each { length: fields(question.choices, limits) }, at (at)}
    {const text = $derived(question.choices[at])}
    <Field
      label={words.answer(at + 1)}
      error={wrong?.at === at
        ? wrong.text
        : over(text) > 0
          ? words.tooLong(over(text))
          : undefined}
    >
      {#snippet control(attributes)}
        <input
          {...attributes}
          type="text"
          lang={language}
          dir="auto"
          autocomplete="off"
          bind:value={() => text ?? "", (text) => write(at, text)}
        />
      {/snippet}
    </Field>
  {/each}
  <p>{words.answersHint}</p>
  <div class="rules">
    <Field label={words.several}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          type="checkbox"
          bind:checked={question.multiple}
        />
      {/snippet}
    </Field>
    <Field label={words.hideTotals}>
      {#snippet control(attributes)}
        <input {...attributes} type="checkbox" bind:checked={question.hidden} />
      {/snippet}
    </Field>
    <Field
      label={words.duration}
      error={wrong?.at === -1 ? wrong.text : undefined}
    >
      {#snippet control(attributes)}
        <select {...attributes} bind:value={question.duration}>
          {#if question.ends}
            <option value={0}>
              {Date.parse(question.ends) > now()
                ? words.keepEnd(exact(question.ends, preferences.language))
                : words.ended(exact(question.ends, preferences.language))}
            </option>
          {/if}
          {#each durations(limits) as seconds (seconds)}
            <option value={seconds}>
              {span(seconds, preferences.language)}
            </option>
          {/each}
        </select>
      {/snippet}
    </Field>
  </div>
</div>

<style>
  .question {
    display: grid;
    gap: var(--space-3);
    padding-block-start: var(--space-3);
    border-block-start: 1px solid var(--rule);
  }

  .rules {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(14rem, 100%), 1fr));
    align-items: center;
    gap: var(--space-3) var(--space-4);
  }

  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

<script lang="ts">
  import { tick } from "svelte";
  import { Failure, isFailure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import { paragraphs } from "../read/content.ts";
  import Introduction from "../read/Introduction.svelte";
  import { visible } from "../read/links.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { editor } from "../words/editor.ts";
  import { staff } from "../words/staff.ts";
  import { writing } from "../words/writing.ts";
  import { languages } from "../write/languages.ts";
  import {
    flaws as check,
    handle,
    type Instance,
    type Key,
    LIMITS,
    MOST_LANGUAGES,
  } from "./instance.svelte.ts";

  interface Props {
    instance: Instance;
    say: (failure: Failure, draft?: boolean) => string;
  }
  let { instance, say }: Props = $props();
  const { signal } = getPlace();
  const words = $derived(staff());
  const id = $props.id();
  let form: HTMLFormElement;

  type Text = keyof typeof LIMITS;
  const flaws = $derived(
    check(
      Object.fromEntries(
        (Object.keys(LIMITS) as Text[]).map((key) => [key, instance.get(key)]),
      ) as Record<Text, string>,
    ),
  );
  /** Somebody can still be about to finish the address. */
  let tried = $state(false);
  /** A handle that Fedis has refused */
  let unknown = $state<string>();
  let failure = $state.raw<Failure>();
  const idle = $derived(instance.busy || !instance.changed.length);

  function wrong(key: Key): string | undefined {
    const flaw = flaws[key];
    if (flaw === "address") return tried ? words.noAddress : undefined;
    if (flaw !== undefined) return writing().tooLong(flaw);
    return key === "contact_account" && instance.get(key) === unknown
      ? words.noProfile
      : undefined;
  }

  const listed = $derived(
    new Intl.ListFormat(preferences.language).format(
      instance.newer.map((key) => words.keys[key]),
    ),
  );

  async function point() {
    await tick();
    form?.querySelector<HTMLElement>("[aria-invalid]")?.focus();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (idle) return;
    failure = unknown = undefined;
    // The last result says nothing about this attempt.
    notices.close();
    tried = true;
    if (Object.keys(flaws).length) return point();
    const contact = instance.changed.includes("contact_account")
      ? instance.get("contact_account")
      : undefined;
    try {
      if (await instance.save()) notices.show(words.saved);
    } catch (error) {
      if (error instanceof DOMException) return;
      if (!(error instanceof Failure)) throw error;
      if (signal.aborted) return void notices.show(say(error));
      if (contact && isFailure(error, "refused")) {
        // Everything else has been checked here.
        unknown = contact;
        return point();
      }
      failure = error;
    }
  }

  /** Take over what a colleague has saved. The own version can return. */
  async function take() {
    const mine = instance.drop(instance.newer);
    notices.show(editor().taken, () => instance.restore(mine));
    await tick();
    form.querySelector<HTMLElement>("[type=submit]")?.focus();
  }

  const spoken = $derived(instance.get("languages"));
  /** One empty choice follows the others, up to the last that Fedis takes. */
  const rows = $derived([...spoken, ""].slice(0, MOST_LANGUAGES));
  const tongues = $derived(languages(preferences.language, spoken));
  const speak = (at: number, tag: string) =>
    instance.set("languages", rows.with(at, tag).filter(Boolean));
</script>

<form bind:this={form} onsubmit={submit} novalidate aria-labelledby={id}>
  <h2 {id}>{words.texts}</h2>
  <div class="both">
    <div class="inputs">
      {@render line("title", words.titleHint)}
      {@render area("description", 2)}
      {@render line("contact_email")}
      {@render line("contact_account", words.contactHint)}
      <fieldset>
        <legend>{words.fields.languages}</legend>
        {#each rows as row, at (at)}
          <Field label={words.language(at + 1)}>
            {#snippet control(attributes)}
              <select
                {...attributes}
                bind:value={() => row, (tag) => speak(at, tag)}
              >
                <option value="">{words.noLanguage}</option>
                {#each [...tongues.yours, ...tongues.others] as { tag, name } (tag)}
                  {#if tag === row || !spoken.includes(tag)}
                    <option value={tag}>{name}</option>
                  {/if}
                {/each}
              </select>
            {/snippet}
          </Field>
        {/each}
      </fieldset>
      {@render area("extended_description", 6, words.long)}
      {@render area("privacy_policy", 6, words.long)}
    </div>
    <div class="preview">
      <p>{words.preview}</p>
      <!-- It repeats the fields, and nothing in it leads anywhere. -->
      <div class="sheet" inert>
        <p class="name">
          <bdi>
            {visible(instance.get("title"))
              ? instance.get("title")
              : location.host}
          </bdi>
        </p>
        <Introduction
          description={instance.get("description")}
          email={instance.get("contact_email").trim()}
          contact={handle(instance.get("contact_account"))}
          rules={instance.rules.map(({ text }) => text)}
          more={{
            languages: spoken,
            text: {
              content: paragraphs(instance.get("extended_description")),
              updated_at: null,
            },
            policy: {
              content: paragraphs(instance.get("privacy_policy")),
              updated_at: null,
            },
          }}
        />
      </div>
    </div>
  </div>
  {#if failure}
    <p class="error" role="alert">{say(failure, true)}</p>
  {:else if instance.newer.length}
    <p class="error" role="alert">{editor().newer(listed)}</p>
  {/if}
  <div class="buttons">
    <Button main type="submit" aria-disabled={idle}>
      {instance.newer.length ? editor().saveAnyway : words.save}
    </Button>
    {#if instance.newer.length}
      <Button onclick={take}>{editor().take}</Button>
    {/if}
  </div>
</form>

{#snippet line(
  key: "title" | "contact_email" | "contact_account",
  hint?: string,
)}
  <Field label={words.fields[key]} {hint} error={wrong(key)}>
    {#snippet control(attributes)}
      <input
        {...attributes}
        autocomplete="off"
        dir="auto"
        type={key === "contact_email" ? "email" : "text"}
        bind:value={
          () => instance.get(key), (value) => instance.set(key, value)
        }
      />
    {/snippet}
  </Field>
{/snippet}

{#snippet area(
  key: "description" | "extended_description" | "privacy_policy",
  lines: number,
  hint?: string,
)}
  <Field label={words.fields[key]} {hint} error={wrong(key)}>
    {#snippet control(attributes)}
      <textarea
        {...attributes}
        class={{ tall: lines > 2 }}
        rows={lines}
        dir="auto"
        bind:value={
          () => instance.get(key), (value) => instance.set(key, value)
        }></textarea>
    {/snippet}
  </Field>
{/snippet}

<style>
  form,
  .both,
  .inputs,
  .sheet {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
    align-content: start;
  }

  form {
    padding-block: var(--space-6);
    border-block-start: 1px solid var(--rule);
  }

  .both {
    gap: var(--space-6) var(--space-12);
  }

  .both > * {
    max-inline-size: 36rem;
  }

  @container (width >= 52rem) {
    .both {
      grid-template-columns: repeat(2, minmax(0, 36rem));
    }
  }

  h2 {
    font-size: var(--text-title);
    line-height: 1.3;
  }

  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .error {
    max-inline-size: var(--measure);
    color: var(--clay);
    font-size: inherit;
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  textarea {
    max-block-size: 30rem;
    resize: vertical;
    field-sizing: content;
  }

  .tall {
    min-block-size: 9rem;
  }

  fieldset {
    display: grid;
    gap: var(--space-3);
    min-inline-size: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }

  legend {
    padding: 0;
    font-weight: 600;
  }

  .sheet {
    margin-block-start: var(--space-2);
    padding: var(--space-4);
    overflow-wrap: anywhere;
    border: 1px solid var(--rule);
    border-radius: var(--round-frame);
  }

  .name {
    color: var(--ink);
    font-size: var(--text-title);
    font-weight: 700;
    line-height: 1.3;
  }
</style>

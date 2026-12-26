<script lang="ts">
  import { tick } from "svelte";
  import type { Instance } from "../api/entities.ts";
  import { Failure } from "../api/failure.ts";
  import { instance } from "../api/reading.ts";
  import { AUDIENCES, audiences } from "../api/writing.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import About from "../read/About.svelte";
  import { nameOf } from "../read/links.ts";
  import Pictures from "../read/Pictures.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { editor as catalog } from "../words/editor.ts";
  import { explain } from "../words/failures.ts";
  import { files, refusal } from "../words/files.ts";
  import { settings } from "../words/settings.ts";
  import { shell } from "../words/shell.ts";
  import { writing } from "../words/writing.ts";
  import {
    type Obstacle,
    Refused,
    release,
    save,
    trace,
  } from "../write/convert.ts";
  import { languages } from "../write/languages.ts";
  import Crop from "./Crop.svelte";
  import {
    Editor,
    flaws as check,
    type Pair,
    type Slot,
    written,
  } from "./editor.svelte.ts";
  import Section from "./Section.svelte";

  const api = getApi();
  const { signal } = getPlace();
  const { acct: profile, username } = api.session!.acting!.account;
  /** Whoever loses this right keeps the text on screen. Saving tells why it fails. */
  const could = api.allows("edit_profile");
  const allowed = $derived(could || api.allows("edit_profile"));
  const words = $derived(catalog());
  const editor = new Editor(api);
  const SLOTS: Slot[] = ["avatar", "header"];

  let configuration = $state.raw<Instance["configuration"]>();
  let failure = $state.raw<Failure>();
  async function load() {
    failure = undefined;
    try {
      const [found] = await Promise.all([
        instance(api, { signal }),
        editor.load({ signal }),
      ]);
      configuration = found.configuration;
    } catch (error) {
      if (signal.aborted) return;
      if (!(error instanceof Failure)) throw error;
      failure = error;
    }
  }
  void load();

  /** One empty row follows the filled ones, up to the last that Fedis takes. */
  const rows = $derived.by((): Pair[] => {
    const fields = editor.get("fields");
    const filled = fields.findLastIndex((one) => written([one]).length) + 1;
    const count = Math.min(
      filled + 1,
      configuration!.accounts.max_profile_fields,
    );
    return Array.from(
      { length: count },
      (_, at) => fields[at] ?? { name: "", value: "" },
    );
  });
  const change = (at: number, part: Partial<Pair>) =>
    editor.set(
      "fields",
      rows.map((row, n) => (n === at ? { ...row, ...part } : row)),
    );

  /** Somebody can still be about to name a field. */
  let tried = $state(false);
  const flaws = $derived(
    check(
      {
        name: editor.get("name"),
        note: editor.get("note"),
        fields: editor.get("fields"),
      },
      configuration!.accounts,
    ),
  );
  const wrong = (place: string) => {
    const flaw = flaws[place];
    if (flaw === "unnamed") return tried ? words.unnamed : undefined;
    return flaw === undefined ? undefined : writing().tooLong(flaw);
  };

  /** Why this member cannot send images */
  const withheld = $derived(
    !configuration?.media_attachments
      ? refusal("storage", {})
      : api.allows("upload_media")
        ? undefined
        : explain(new Failure("denied"), preferences.language, { profile }),
  );
  const pickers: Partial<Record<Slot, HTMLInputElement>> = $state({});
  const choosers: Partial<Record<Slot, HTMLElement>> = $state({});
  let refused = $state.raw<{ slot: Slot; obstacle: Obstacle }>();
  /** A large photo takes a moment to open. */
  let opening = $state<Slot>();
  let cutting = $state.raw<{ slot: Slot; image: HTMLCanvasElement }>();

  /** Work with an image or say why this browser cannot. */
  async function attempt(slot: Slot, work: () => Promise<void>) {
    refused = undefined;
    try {
      await work();
    } catch (error) {
      if (!(error instanceof Refused)) throw error;
      refused = { slot, obstacle: error.obstacle };
    }
  }
  async function choose(slot: Slot, file: File | undefined) {
    if (!file || opening) return;
    opening = slot;
    await attempt(slot, async () => {
      const image = await trace(file, configuration!.media_attachments!);
      if (!signal.aborted) cutting = { slot, image };
    });
    opening = undefined;
  }
  const use = (slot: Slot, part: HTMLCanvasElement) =>
    attempt(slot, async () => editor.set(slot, await save(part)));
  function close() {
    const { image } = cutting!;
    cutting = undefined;
    release(image);
  }
  async function remove(slot: Slot) {
    const before = editor.get(slot);
    editor.set(slot, "");
    notices.show(words.removed, () => {
      if (typeof before === "string") editor.drop([slot]);
      else editor.set(slot, before);
    });
    // The button that had the focus is gone.
    await tick();
    choosers[slot]?.querySelector("button")?.focus();
  }

  /** Show a new file as long as it is chosen. */
  const addresses: Record<Slot, string> = $state({ avatar: "", header: "" });
  for (const slot of SLOTS) {
    $effect(() => {
      const picture = editor.loaded ? editor.get(slot) : "";
      if (typeof picture === "string") {
        addresses[slot] = picture;
        return;
      }
      const address = URL.createObjectURL(picture);
      addresses[slot] = address;
      return () => URL.revokeObjectURL(address);
    });
  }

  /** What Fedis makes of a text in a profile */
  const html = (text: string) =>
    text.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

  /** What this member has chosen before stays on offer. */
  const before = $derived(api.session?.acting?.account.source);
  const offered = $derived(
    AUDIENCES.filter(
      (one) =>
        one === before?.privacy ||
        (one !== "direct" && audiences(api).includes(one)),
    ).reverse(),
  );
  const tongues = $derived(
    languages(
      preferences.language,
      [editor.get("language"), before?.language].filter(
        (tag): tag is string => !!tag,
      ),
    ),
  );
</script>

<Title text={settings().editor} />
{#if editor.loaded && configuration}
  <div class="page">
    <Section
      {editor}
      section="profile"
      {allowed}
      check={() => {
        tried = true;
        return !Object.keys(flaws).length;
      }}
    >
      <div class="both">
        {#if allowed}{@render appearance()}{/if}
        {@render preview()}
      </div>
    </Section>
    <Section {editor} section="reach" {allowed}>
      {#each ["locked", "discoverable", "indexable"] as const as key (key)}
        <Field label={words[key]} hint={words[`${key}Hint`]}>
          {#snippet control(attributes)}
            <input
              {...attributes}
              type="checkbox"
              disabled={!allowed}
              bind:checked={() => editor.get(key), (on) => editor.set(key, on)}
            />
          {/snippet}
        </Field>
      {/each}
    </Section>
    <Section {editor} section="posts">{@render habits()}</Section>
    <Section {editor} section="home">
      <Field label={words.order} hint={words.orderHints[editor.get("order")]}>
        {#snippet control(attributes)}
          <select
            {...attributes}
            bind:value={
              () => editor.get("order"), (order) => editor.set("order", order)
            }
          >
            <option value="activity">{words.orders.activity}</option>
            <option value="original">{words.orders.original}</option>
          </select>
        {/snippet}
      </Field>
    </Section>
  </div>
{:else if failure}
  <Empty text={explain(failure, preferences.language, { profile })}>
    <Button onclick={load}>{shell().retry}</Button>
  </Empty>
{:else}
  <Loading />
{/if}
{#if cutting}
  <Crop
    {...cutting}
    onuse={(slot, part) => void use(slot, part)}
    onclose={close}
  />
{/if}

{#snippet appearance()}
  <div class="inputs">
    {#if withheld}<p>{withheld}</p>{/if}
    {#each SLOTS as slot (slot)}
      <div class="buttons" bind:this={choosers[slot]}>
        {#if !withheld}
          <input
            type="file"
            hidden
            accept="image/*"
            bind:this={pickers[slot]}
            onchange={({ currentTarget: picker }) => {
              void choose(slot, picker.files?.[0]);
              // The same file can be chosen again.
              picker.value = "";
            }}
          />
          <Button onclick={() => pickers[slot]?.click()}>
            {words[slot].choose}
          </Button>
        {/if}
        {#if editor.get(slot)}
          <Button onclick={() => remove(slot)}>{words[slot].remove}</Button>
        {/if}
      </div>
      {#if opening === slot}<p role="status">{files().preparing}</p>{/if}
      {#if refused?.slot === slot}
        <p class="error" role="alert">{refusal(refused.obstacle, {})}</p>
      {/if}
    {/each}
    <Field label={words.name} error={wrong("name")}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          autocomplete="off"
          dir="auto"
          bind:value={
            () => editor.get("name"), (name) => editor.set("name", name)
          }
        />
      {/snippet}
    </Field>
    <Field label={words.note} error={wrong("note")}>
      {#snippet control(attributes)}
        <textarea
          {...attributes}
          rows="4"
          dir="auto"
          bind:value={
            () => editor.get("note"), (note) => editor.set("note", note)
          }></textarea>
      {/snippet}
    </Field>
    <fieldset>
      <legend>{words.fields}</legend>
      <p>{words.fieldsHint}</p>
      {#each rows as row, at (at)}
        <div class="row">
          <Field label={words.field(at + 1)} error={wrong(`name${at}`)}>
            {#snippet control(attributes)}
              <input
                {...attributes}
                autocomplete="off"
                dir="auto"
                bind:value={() => row.name, (name) => change(at, { name })}
              />
            {/snippet}
          </Field>
          <Field label={words.content(at + 1)} error={wrong(`value${at}`)}>
            {#snippet control(attributes)}
              <input
                {...attributes}
                autocomplete="off"
                dir="auto"
                bind:value={() => row.value, (value) => change(at, { value })}
              />
            {/snippet}
          </Field>
        </div>
      {/each}
    </fieldset>
  </div>
{/snippet}

{#snippet preview()}
  <div class="preview">
    <p>{words.preview}</p>
    <!-- It repeats the fields, and nothing in it leads anywhere. -->
    <div class="sheet" inert>
      <Pictures {...addresses} />
      <p class="name">
        <bdi>{nameOf({ display_name: editor.get("name"), username })}</bdi>
      </p>
      <p class="handle">@{profile}</p>
      <About
        note={html(editor.get("note"))}
        fields={written(editor.get("fields")).map(({ name, value }) => ({
          name: html(name),
          value: html(value),
        }))}
      />
    </div>
  </div>
{/snippet}

{#snippet habits()}
  <p>{words.postsHint}</p>
  <Field
    label={writing().audience}
    hint={writing().readers[editor.get("privacy")]}
  >
    {#snippet control(attributes)}
      <select
        {...attributes}
        bind:value={
          () => editor.get("privacy"), (one) => editor.set("privacy", one)
        }
      >
        {#each offered as one (one)}
          <option value={one}>{writing().names[one]}</option>
        {/each}
      </select>
    {/snippet}
  </Field>
  <Field label={writing().language}>
    {#snippet control(attributes)}
      <select
        {...attributes}
        bind:value={
          () => editor.get("language"), (tag) => editor.set("language", tag)
        }
      >
        <option value="">{words.browser}</option>
        <optgroup label={writing().yours}>
          {#each tongues.yours as { tag, name } (tag)}
            <option value={tag}>{name}</option>
          {/each}
        </optgroup>
        <optgroup label={writing().others}>
          {#each tongues.others as { tag, name } (tag)}
            <option value={tag}>{name}</option>
          {/each}
        </optgroup>
      </select>
    {/snippet}
  </Field>
  <Field label={writing().quotes}>
    {#snippet control(attributes)}
      <select
        {...attributes}
        bind:value={
          () => editor.get("quotes"), (one) => editor.set("quotes", one)
        }
      >
        {#each ["public", "manual", "nobody"] as const as one (one)}
          <option value={one}>{writing().quotePolicies[one]}</option>
        {/each}
      </select>
    {/snippet}
  </Field>
{/snippet}

<style>
  .page {
    container-type: inline-size;
    max-inline-size: 72rem;
    padding-block: var(--space-4);
  }

  .both,
  .inputs,
  .sheet {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
    align-content: start;
  }

  .both {
    gap: var(--space-6) var(--space-12);
    max-inline-size: none;
  }

  .both > * {
    max-inline-size: 36rem;
  }

  /* The preview stays in view next to a long bio. */
  @container (width >= 52rem) {
    .both:has(.inputs) {
      grid-template-columns: repeat(2, minmax(0, 36rem));
    }

    .inputs + .preview {
      position: sticky;
      inset-block-start: var(--space-4);
      align-self: start;
    }
  }

  p,
  legend {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .error {
    color: var(--clay);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  textarea {
    resize: vertical;
    field-sizing: content;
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
    color: var(--ink);
    font-size: inherit;
    font-weight: 600;
  }

  .row {
    display: grid;
    grid-template-columns: minmax(0, 2fr) minmax(0, 3fr);
    gap: var(--space-3);
    align-items: start;
  }

  .sheet {
    gap: var(--space-3);
    justify-items: start;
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

  .name bdi {
    display: block;
    overflow: clip;
  }

  .handle {
    margin-block-start: calc(-1 * var(--space-2));
    unicode-bidi: isolate;
  }
</style>

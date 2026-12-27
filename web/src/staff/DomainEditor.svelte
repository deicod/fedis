<script lang="ts">
  import { onMount, untrack } from "svelte";
  import {
    addDomain,
    canonicalDomain,
    domainRule,
    editDomain,
    inspectDomain,
    LEVELS,
    liftDomain,
    type Rule,
    type Settings,
  } from "../api/domains.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import type { Desk } from "../api/staff.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import { getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { domains } from "../words/domains.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";

  interface Props {
    desk: Desk;
    rule?: Rule;
    suggested?: string | undefined;
    onclose: () => void;
    ondone: (lifted: boolean) => void;
  }
  let { desk, rule, suggested, onclose, ondone }: Props = $props();
  const { signal } = getPlace();
  const options = { signal };
  const words = $derived(domains());
  const uid = $props.id();

  function settings(r?: Rule): Settings {
    return {
      severity: r?.severity ?? "noop",
      reject_media: r?.reject_media ?? false,
      reject_reports: r?.reject_reports ?? false,
      obfuscate: r?.obfuscate ?? false,
      private_comment: r?.private_comment ?? "",
      public_comment: r?.public_comment ?? "",
    };
  }
  let known = $state.raw(untrack(() => rule));
  let domain = $state(untrack(() => rule?.domain ?? suggested ?? ""));
  let values = $state(settings(untrack(() => rule)));
  let heading: HTMLHeadingElement;
  let form: HTMLFormElement;
  let tried = $state(false);
  let busy = $state(false);
  let failure = $state.raw<Failure>();
  let question = $state.raw<
    | { type: "suspend"; host: string; settings: Settings; count: number }
    | { type: "lift"; host: string }
  >();

  const host = $derived(canonicalDomain(domain));
  const own = $derived(
    host &&
      (location.hostname === host || location.hostname.endsWith(`.${host}`)),
  );
  const hostError = $derived(
    own ? words.own : tried && !host ? words.invalid : undefined,
  );
  const long = (comment: string) => [...comment].length > 1000;
  const easing = $derived(
    known &&
      (LEVELS.indexOf(values.severity) < LEVELS.indexOf(known.severity) ||
        (known.reject_media && !values.reject_media) ||
        (known.reject_reports && !values.reject_reports)),
  );
  const say = $derived(
    failure &&
      (isFailure(failure, "missing", "denied")
        ? words.gone
        : isFailure(failure, "refused")
          ? known
            ? words.stale
            : words.duplicate
          : explain(failure, preferences.language)),
  );
  onMount(() => heading.focus());

  async function act(work: () => Promise<void>) {
    if (busy) return;
    busy = true;
    failure = undefined;
    try {
      await work();
    } catch (error) {
      if (error instanceof Failure) failure = error;
      else if (!(error instanceof DOMException)) throw error;
    } finally {
      busy = false;
    }
  }

  async function write(host: string, draft: Settings) {
    const current = known;
    await desk.run(
      (bearer) =>
        current
          ? editDomain(bearer, current, draft, options)
          : addDomain(bearer, host, draft, options),
      options,
    );
    ondone(false);
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    tried = true;
    const name = host;
    if (
      !name ||
      own ||
      long(values.private_comment) ||
      long(values.public_comment)
    ) {
      requestAnimationFrame(() =>
        form.querySelector<HTMLElement>('[aria-invalid="true"]')?.focus(),
      );
      return;
    }
    const draft = $state.snapshot(values);
    void act(async () => {
      if (draft.severity !== "suspend" || known?.severity === "suspend") {
        await write(name, draft);
        return;
      }
      const { local_follows } = await desk.run(
        (bearer) => inspectDomain(bearer, name, options, true),
        options,
      );
      if (local_follows === null) throw new Failure("denied");
      question = {
        type: "suspend",
        host: name,
        settings: draft,
        count: local_follows,
      };
    });
  }

  function confirm() {
    const pending = question;
    if (!pending) return;
    if (pending.type === "suspend") {
      void act(() => write(pending.host, pending.settings));
    } else if (known) {
      const current = known;
      void act(async () => {
        await desk.run(
          (bearer) => liftDomain(bearer, current, options),
          options,
        );
        ondone(true);
      });
    }
  }

  function reopen() {
    if (!known) return;
    const { id } = known;
    void act(async () => {
      known = await desk.run(
        (bearer) => domainRule(bearer, id, options),
        options,
      );
      values = settings(known);
      heading.focus();
    });
  }
</script>

<section aria-labelledby={uid}>
  <h3 id={uid} tabindex="-1" bind:this={heading}>
    {known ? words.edit(known.domain) : words.newRule}
  </h3>
  <form bind:this={form} onsubmit={submit} novalidate>
    <fieldset disabled={busy}>
      {#if !known}
        <Field
          label={words.domain}
          hint={host && domain.trim() !== host
            ? words.stored(host)
            : words.appearsOn}
          error={hostError}
        >
          {#snippet control(attributes)}
            <input
              {...attributes}
              bind:value={domain}
              maxlength="253"
              autocapitalize="none"
              autocomplete="off"
              spellcheck="false"
            />
          {/snippet}
        </Field>
      {:else}
        <p>{words.appearsOn}</p>
      {/if}

      <fieldset class="levels">
        <legend>{words.level}</legend>
        {#each LEVELS as level (level)}
          <label>
            <input
              type="radio"
              name={uid}
              value={level}
              bind:group={values.severity}
              aria-describedby="{uid}-{level}"
            />
            <span>{words.levels[level]}</span>
          </label>
          <p id="{uid}-{level}">{words.effects[level]}</p>
        {/each}
      </fieldset>

      <Field label={words.media}>
        {#snippet control(attributes)}
          <input
            {...attributes}
            type="checkbox"
            bind:checked={values.reject_media}
          />
        {/snippet}
      </Field>
      <Field label={words.reports}>
        {#snippet control(attributes)}
          <input
            {...attributes}
            type="checkbox"
            bind:checked={values.reject_reports}
          />
        {/snippet}
      </Field>
      <Field label={words.obfuscate} hint={words.obfuscateHint}>
        {#snippet control(attributes)}
          <input
            {...attributes}
            type="checkbox"
            bind:checked={values.obfuscate}
          />
        {/snippet}
      </Field>

      <Field
        label={words.private}
        hint={words.commentHint}
        error={long(values.private_comment) ? words.tooLong : undefined}
      >
        {#snippet control(attributes)}
          <textarea
            {...attributes}
            bind:value={values.private_comment}
            rows="2"
            dir="auto"></textarea>
        {/snippet}
      </Field>
      <Field
        label={words.public}
        hint={words.commentHint}
        error={long(values.public_comment) ? words.tooLong : undefined}
      >
        {#snippet control(attributes)}
          <textarea
            {...attributes}
            bind:value={values.public_comment}
            rows="2"
            dir="auto"></textarea>
        {/snippet}
      </Field>
    </fieldset>
    {#if easing}<p>{words.loss}</p>{/if}
    {#if say}<p role="alert">{say}</p>{/if}
    <div class="actions">
      <Button main type="submit" disabled={busy}>
        {known ? words.changes : words.save}
      </Button>
      <Button onclick={onclose} disabled={busy}>{shell().cancel}</Button>
      {#if known}
        {const current = $derived(known)}
        <Button
          onclick={() => (question = { type: "lift", host: current.domain })}
          disabled={busy}
        >
          {words.lift}
        </Button>
        {#if isFailure(failure, "refused")}
          <Button onclick={reopen} disabled={busy}>{words.reopen}</Button>
        {/if}
      {/if}
    </div>
  </form>
</section>

{#if question}
  {const pending = $derived(question)}
  <Ask
    title={pending.type === "lift"
      ? words.liftTitle(pending.host)
      : words.suspendTitle(pending.host)}
    yes={pending.type === "lift" ? words.lift : words.levels.suspend}
    onyes={confirm}
    onclose={() => (question = undefined)}
  >
    {#if pending.type === "suspend"}
      <p>{words.effects.suspend}</p>
      <p>{words.impact(pending.count)}</p>
    {:else}
      <p>{words.loss}</p>
    {/if}
  </Ask>
{/if}

<style>
  section {
    margin-block: var(--space-4);
    padding: var(--space-4);
    border: 1px solid var(--rule);
    border-radius: var(--round-control);
    overflow-wrap: anywhere;
  }

  form,
  fieldset {
    display: grid;
    min-inline-size: 0;
    gap: var(--space-3);
    padding: 0;
    border: 0;
  }

  form {
    margin-block-start: var(--space-3);
  }

  legend {
    padding: 0;
    font-weight: 600;
  }

  .levels {
    gap: var(--space-1);
  }

  label {
    display: flex;
    gap: var(--space-2);
    align-items: center;
    min-block-size: 2rem;
  }

  label input {
    inline-size: 1.25rem;
    block-size: 1.25rem;
    margin: 0;
    accent-color: var(--pine);
  }

  .levels p {
    margin-block-end: var(--space-2);
    color: var(--quiet);
  }

  textarea {
    resize: vertical;
  }

  p[role="alert"] {
    color: var(--clay);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }
</style>

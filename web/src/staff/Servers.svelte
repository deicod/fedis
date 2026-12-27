<script lang="ts">
  import { tick, untrack } from "svelte";
  import {
    canonicalDomain,
    domainRule,
    domainRules,
    inspectDomain,
    rulePage,
    type Inspection,
    type Rule,
  } from "../api/domains.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { passOf } from "../api/pass.svelte.ts";
  import type { Desk } from "../api/staff.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { domains } from "../words/domains.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";
  import DomainEditor from "./DomainEditor.svelte";

  let { desk }: { desk: Desk } = $props();
  const { signal } = getPlace();
  const { store } = getApi();
  const pass = passOf(store);
  const words = $derived(domains());
  const uid = $props.id();

  let search = $state("");
  let selected = $state<string>();
  let invalid = $state(false);
  let input: HTMLInputElement;
  let rows = $state.raw<Rule[]>();
  let older = $state<string>();
  let policy = $state.raw<Inspection>();
  let denied = $state<string>();
  let busy = $state(false);
  let locked = $state(false);
  let failure = $state.raw<Failure>();
  let opening = $state(false);
  let openFailure = $state.raw<Failure>();
  let editor = $state.raw<{ rule?: Rule; suggested?: string }>();
  let caller: HTMLElement | null;
  let add: HTMLElement;
  let pending: AbortController | undefined;

  const strongest = $derived(policy?.rules[0]);
  const media = $derived(
    policy?.rules
      .filter((rule) => rule.reject_media)
      .map((rule) => rule.domain)
      .join(", "),
  );
  const reports = $derived(
    policy?.rules
      .filter((rule) => rule.reject_reports)
      .map((rule) => rule.domain)
      .join(", "),
  );

  async function load(append: boolean, quiet: boolean) {
    pending?.abort();
    const request = new AbortController();
    pending = request;
    const options = { signal: AbortSignal.any([signal, request.signal]) };
    const name = selected;
    const page = append && older ? older : rulePage(name);
    busy = true;
    failure = undefined;
    try {
      const { found, inspection } = await desk.run(
        async (bearer) => {
          const found = await domainRules(bearer, page, options);
          const inspection =
            !append && name
              ? await inspectDomain(bearer, name, options).catch(
                  (error: unknown) => {
                    if (!isFailure(error, "missing")) throw error;
                  },
                )
              : undefined;
          return { found, inspection };
        },
        { ...options, quiet },
      );
      if (pending !== request) return;
      rows = append ? [...(rows ?? []), ...found.rows] : found.rows;
      older = found.older;
      if (!append) {
        policy = inspection || undefined;
        denied = inspection ? undefined : name;
      }
      locked = false;
    } catch (error) {
      if (signal.aborted || pending !== request) return;
      if (error instanceof Failure) failure = error;
      else if (error instanceof DOMException) locked = true;
      else throw error;
    } finally {
      if (pending === request) {
        pending = undefined;
        busy = false;
      }
    }
  }
  void load(false, true);

  $effect(() => {
    if (locked && !rows && pass.bearer) untrack(() => void load(false, true));
  });

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const host = canonicalDomain(search);
    invalid = !!search.trim() && !host;
    if (invalid) {
      input.focus();
      return;
    }
    selected = host;
    void load(false, false);
  }

  function clear() {
    search = "";
    selected = undefined;
    invalid = false;
    input.focus();
    void load(false, false);
  }

  function edit(event: MouseEvent, id?: string) {
    if (editor || opening) return;
    caller = event.currentTarget as HTMLElement;
    openFailure = undefined;
    if (!id) {
      editor = selected ? { suggested: selected } : {};
      return;
    }
    opening = true;
    void desk
      .run((bearer) => domainRule(bearer, id, { signal }), { signal })
      .then((rule) => {
        editor = { rule };
      })
      .catch((error: unknown) => {
        if (error instanceof Failure) openFailure = error;
        else if (!(error instanceof DOMException)) throw error;
      })
      .finally(() => {
        opening = false;
      });
  }

  async function close(lifted = false) {
    editor = undefined;
    await tick();
    (caller?.isConnected && !lifted
      ? caller
      : add.querySelector("button")
    )?.focus();
  }

  function done(lifted: boolean) {
    void close(lifted);
    notices.show(lifted ? words.lifted : words.saved);
    void load(false, true);
  }

  const say = (error: Failure) =>
    isFailure(error, "denied", "missing")
      ? staff().denied
      : explain(error, preferences.language);
</script>

<section aria-labelledby={uid}>
  <h2 id={uid}>{words.title}</h2>
  <form role="search" onsubmit={submit}>
    <Field
      label={words.search}
      hint={words.hint}
      error={invalid ? words.invalid : undefined}
    >
      {#snippet control(attributes)}
        <input
          {...attributes}
          type="search"
          bind:this={input}
          bind:value={search}
          maxlength="253"
          autocapitalize="none"
          autocomplete="off"
          spellcheck="false"
          enterkeyhint="search"
        />
      {/snippet}
    </Field>
    <div class="actions">
      <Button type="submit">{words.searchButton}</Button>
      {#if selected || search}
        <Button onclick={clear}>{words.clear}</Button>
      {/if}
    </div>
  </form>

  {#if policy && policy.domain === selected}
    <section class="preview" aria-labelledby="{uid}-preview">
      <h3 id="{uid}-preview">{words.inspect(policy.domain)}</h3>
      {#if strongest}
        <p>
          <strong>{words.levels[strongest.severity]}</strong> · {words.strongest(
            strongest.domain,
          )}
        </p>
        {#if media}<p>{words.mediaFrom(media)}</p>{/if}
        {#if reports}<p>{words.reportsFrom(reports)}</p>{/if}
        {#if !rows?.some(({ id }) => id === strongest.id)}
          <Button
            aria-disabled={!!editor || opening}
            onclick={(event) => edit(event, strongest.id)}
          >
            {words.edit(strongest.domain)}
          </Button>
        {/if}
      {:else}
        <p>{words.noMatch}</p>
      {/if}
      {#if !policy.complete}<p>{words.scoped}</p>{/if}
    </section>
  {:else if denied && denied === selected}
    <p role="status">{words.hidden}</p>
  {/if}

  <div class="actions" bind:this={add}>
    <Button
      aria-disabled={!!editor || opening}
      onclick={(event) => edit(event)}
    >
      {words.newRule}
    </Button>
  </div>
  {#if editor}
    <DomainEditor
      {desk}
      onclose={() => void close()}
      ondone={done}
      {...editor}
    />
  {/if}
  {#if openFailure}<p role="alert">{say(openFailure)}</p>{/if}

  {#if rows?.length}
    <ul>
      {#each rows as rule (rule.id)}
        <li>
          <div>
            <h3>{rule.domain}</h3>
            <p class="level">
              <span>{words.levels[rule.severity]}</span>
              {#if rule.reject_media}<span>{words.media}</span>{/if}
              {#if rule.reject_reports}<span>{words.reports}</span>{/if}
            </p>
          </div>
          <Button
            aria-disabled={!!editor || opening}
            onclick={(event) => edit(event, rule.id)}
          >
            {words.edit(rule.domain)}
          </Button>
        </li>
      {/each}
    </ul>
  {:else if rows}
    <p class="quiet" role="status">{words.none}</p>
  {/if}
  {#if failure}
    <Empty text={say(failure)}>
      <Button onclick={() => void load(false, false)}>{shell().retry}</Button>
    </Empty>
  {:else if locked}
    <Empty text={staff().locked}>
      <Button main onclick={() => void load(false, false)}>
        {staff().confirm}
      </Button>
    </Empty>
  {:else if busy}
    <Loading />
  {:else if older}
    <Button onclick={() => void load(true, false)}>{words.more}</Button>
  {/if}
</section>

<style>
  section,
  form {
    display: grid;
    gap: var(--space-3);
    overflow-wrap: anywhere;
  }

  section {
    padding-block: var(--space-4);
  }

  .preview {
    display: block;
    padding: var(--space-3);
    background: var(--sheet);
    border: 1px solid var(--rule);
    border-radius: var(--round-control);
  }

  .preview p {
    margin-block: var(--space-2);
  }

  ul {
    margin: 0;
    padding: 0;
    border-block-start: 1px solid var(--rule);
    list-style: none;
  }

  li {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2) var(--space-4);
    justify-content: space-between;
    align-items: center;
    padding-block: var(--space-3);
    border-block-end: 1px solid var(--rule);
  }

  h3 {
    font-size: inherit;
  }

  .level,
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-2);
  }

  .level span + span {
    padding-inline-start: var(--space-2);
    border-inline-start: 1px solid var(--edge);
  }

  .quiet,
  .level {
    color: var(--quiet);
  }
</style>

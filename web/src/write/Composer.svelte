<script lang="ts">
  import { onMount, tick } from "svelte";
  import type { Instance } from "../api/entities.ts";
  import { Failure } from "../api/failure.ts";
  import { instance } from "../api/reading.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Icon from "../parts/Icon.svelte";
  import Menu from "../parts/Menu.svelte";
  import { postAddress } from "../read/links.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { writing } from "../words/writing.ts";
  import {
    type Audience,
    AUDIENCES,
    audiences,
    getDraft,
  } from "./draft.svelte.ts";
  import { languages } from "./languages.ts";
  import { blank, remaining, scalars } from "./length.ts";

  /** The rest of the text is counted from here on. */
  const SHORT = 500;
  /** A screen reader hears only when one of these is reached. */
  const STEPS = [20, 100, SHORT];

  const id = $props.id();
  const api = getApi();
  const place = getPlace();
  const draft = getDraft(api);
  const { account } = api.session!.acting!;
  const words = $derived(writing());

  /** From the widest to the narrowest */
  const offered = $derived(audiences(api).reverse());
  const audience = $derived(offered.find((one) => one === draft.audience));
  const tongues = $derived(
    languages(
      preferences.language,
      [draft.language, account.source.language].filter((tag) => tag !== null),
    ),
  );

  let limits = $state.raw<Instance["configuration"]["statuses"]>();
  onMount(() => {
    // Without the limits only Fedis counts.
    instance(api, { signal: place.signal }).then(
      ({ configuration }) => (limits = configuration.statuses),
      () => {},
    );
  });
  const left = $derived(limits ? remaining(draft.text, limits) : Infinity);
  const step = $derived(STEPS.find((count) => left < count));

  /** Who can read the text now that its audience is wider */
  let wider = $state<Audience>();
  type Part = "audience" | "warning" | "text";
  /** What to correct before Fedis is asked */
  let wrong = $state<{ part: Part; text: string }>();
  let error = $state<string>();
  /** The post that Fedis has made from an earlier version */
  let earlier = $state<string>();
  let asking = $state(false);
  let button: HTMLElement;
  const parts: Partial<Record<Part, HTMLElement>> = {};

  $effect(() => draft.save());

  function address(next: Audience) {
    const rank = (one: Audience) => AUDIENCES.indexOf(one);
    wider =
      audience && !blank(draft.text) && rank(next) > rank(audience)
        ? next
        : undefined;
    draft.audience = next;
    if (wrong?.part === "audience") wrong = undefined;
  }

  async function warn() {
    draft.warned = !draft.warned;
    if (wrong?.part === "warning") wrong = undefined;
    await tick();
    if (draft.warned) parts.warning?.focus();
  }

  function check(): typeof wrong {
    if (!audience) return { part: "audience", text: words.noAudience };
    if (draft.warned) {
      if (blank(draft.warning)) {
        return { part: "warning", text: words.noWarning };
      }
      const over =
        scalars(draft.warning) - (limits?.max_spoiler_characters ?? Infinity);
      if (over > 0) return { part: "warning", text: words.tooLong(over) };
    }
    if (blank(draft.text)) return { part: "text", text: words.noText };
    if (left < 0) return { part: "text", text: words.tooLong(-left) };
    return undefined;
  }

  async function post() {
    if (draft.sending) return;
    error = earlier = undefined;
    wrong = check();
    if (wrong || !audience) {
      await tick();
      parts[wrong!.part]?.focus();
      return;
    }
    // The fields rest until Fedis has answered. The button keeps the focus.
    button.focus();
    /** Whoever has gone on reading in the meantime stays there. */
    const left = () =>
      place.signal.aborted ||
      location.pathname + location.search !== place.address;
    try {
      const published = await draft.publish(audience);
      const page = postAddress(account.acct, published.id);
      if (published.earlier) {
        earlier = page;
        if (left()) notices.show(writing().earlier);
      } else {
        wider = undefined;
        if (!left()) location.replace(page);
        notices.show(writing().posted[published.audience]);
      }
    } catch (reason) {
      const situation = { profile: account.acct, draft: true };
      if (reason instanceof Failure) {
        error = explain(reason, preferences.language, situation);
      }
      // Another profile cancels the request before this page is gone.
      if (left() || !error) notices.fail(reason, situation);
    }
  }

  async function discard() {
    draft.clear();
    wrong = wider = error = earlier = undefined;
    await tick();
    parts.text?.focus();
  }
</script>

{#snippet problem(part: Part)}
  {#if wrong?.part === part}
    <p id="{id}-{part}-error" class="error" role="alert">{wrong.text}</p>
  {/if}
{/snippet}

<Title text={shell().write} />
{#if offered.length}
  <div
    class={["letter", { closed: audience === "private" }]}
    aria-busy={draft.sending}
  >
    <div
      class="fields"
      inert={draft.sending}
      oninput={() => (wrong = undefined)}
    >
      <div class="head" id="{id}-head">
        <span>{words.from} <bdi>@{account.acct}</bdi></span>
        <span
          class="to"
          {@attach (node) => {
            parts.audience = node.querySelector("button")!;
          }}
        >
          <Menu label={words.audience}>
            {#snippet trigger()}
              <span class={["trigger", { limited: audience === "private" }]}>
                {#if audience}<Icon name={audience} />{/if}
                {audience ? words.to[audience] : words.choose}
                <Icon name="more" />
              </span>
            {/snippet}
            {#each offered as one (one)}
              <button
                type="button"
                aria-current={one === audience ? "true" : undefined}
                onclick={() => address(one)}
              >
                <Icon name={one} />
                <span class="choice">
                  <strong>{words.names[one]}</strong>
                  <span>{words.readers[one]}</span>
                </span>
              </button>
            {/each}
          </Menu>
        </span>
      </div>
      {@render problem("audience")}
      <p class="wider" role="status">{wider ? words.wider[wider] : ""}</p>

      {#if draft.warned}
        <Field
          label={words.warning}
          hint={words.warningHint}
          error={wrong?.part === "warning" ? wrong.text : undefined}
        >
          {#snippet control(attributes)}
            <input
              {...attributes}
              lang={draft.language}
              dir="auto"
              autocomplete="off"
              bind:value={draft.warning}
              {@attach (node) => {
                parts.warning = node;
              }}
            />
          {/snippet}
        </Field>
      {/if}
      <textarea
        aria-label={words.text}
        placeholder={words.prompt}
        aria-describedby="{id}-head {id}-text-error {id}-left"
        aria-invalid={wrong?.part === "text" ? true : undefined}
        aria-keyshortcuts="Control+Enter Meta+Enter"
        lang={draft.language}
        dir="auto"
        rows="5"
        bind:value={draft.text}
        onkeydown={(event) => {
          if (event.key !== "Enter" || event.isComposing || event.repeat)
            return;
          if (event.ctrlKey || event.metaKey) void post();
        }}
        {@attach (node) => {
          parts.text = place.start = node;
        }}></textarea>
      {@render problem("text")}
      <p id="{id}-left" class={{ left: true, error: left < 0 }}>
        {#if left < 0}
          {words.over(-left)}
        {:else if left < SHORT}
          {words.left(left)}
        {/if}
      </p>
      <p class="unseen" role="status">
        {#if left < 0}{words.over(-left)}{:else if step}{words.fewer(step)}{/if}
      </p>

      <div class="options">
        <Button aria-expanded={draft.warned} onclick={warn}>
          {draft.warned ? words.removeWarning : words.addWarning}
        </Button>
        <Field label={words.sensitive}>
          {#snippet control(attributes)}
            <input
              {...attributes}
              type="checkbox"
              bind:checked={draft.sensitive}
            />
          {/snippet}
        </Field>
        <Field label={words.language}>
          {#snippet control(attributes)}
            <select {...attributes} bind:value={draft.language}>
              <optgroup label={words.yours}>
                {#each tongues.yours as { tag, name } (tag)}
                  <option value={tag}>{name}</option>
                {/each}
              </optgroup>
              <optgroup label={words.others}>
                {#each tongues.others as { tag, name } (tag)}
                  <option value={tag}>{name}</option>
                {/each}
              </optgroup>
            </select>
          {/snippet}
        </Field>
        {#if audience !== "private"}
          <Field label={words.quotes}>
            {#snippet control(attributes)}
              <select {...attributes} bind:value={draft.quotes}>
                <option value="public">{words.quotePolicies.public}</option>
                <option value="manual">{words.quotePolicies.manual}</option>
                <option value="nobody">{words.quotePolicies.nobody}</option>
              </select>
            {/snippet}
          </Field>
        {/if}
      </div>
    </div>

    {#if error}<p class="error" role="alert">{error}</p>{/if}
    {#if earlier}
      <p class="unsure" role="alert">
        {words.earlier}
        <a href={earlier}>{words.showEarlier}</a>
      </p>
    {:else if draft.sent && !draft.sending}
      <p class="unsure" role="status">{words.unsure}</p>
    {/if}
    <div class="end">
      {#if !draft.empty && !draft.sending}
        <Button onclick={() => (asking = true)}>{words.discard}</Button>
      {/if}
      <span
        {@attach (node) => {
          button = node.querySelector("button")!;
        }}
      >
        <Button main aria-disabled={draft.sending} onclick={post}>
          {#if draft.sending}
            {words.posting}
          {:else}
            {audience ? words.post[audience] : words.postUndecided}
          {/if}
        </Button>
      </span>
    </div>
  </div>
{:else}
  <Empty
    text={explain(new Failure("denied"), preferences.language, {
      profile: account.acct,
    })}
  />
{/if}
{#if asking}
  <Ask
    title={`${words.discard}?`}
    text={words.discardText}
    yes={words.discard}
    no={words.keep}
    onyes={discard}
    onclose={() => (asking = false)}
  />
{/if}

<style>
  /* Public writing sits open on the page. */
  .letter {
    display: grid;
    gap: var(--space-4);
    margin-block-start: var(--space-4);
    padding-block: var(--space-4);
    border-block: 1px solid var(--edge);
  }

  /* A frame closes around everything for a limited audience. */
  .closed {
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
  }

  .fields {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  .head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0 var(--space-4);
    overflow-wrap: anywhere;
  }

  .head bdi {
    font-weight: 600;
  }

  .trigger {
    --icon: 1.25rem;
    display: flex;
    align-items: center;
    gap: var(--space-2);
    min-block-size: 2.75rem;
    color: var(--pine);
    font-weight: 600;
  }

  .limited {
    color: var(--heather);
  }

  .choice {
    max-inline-size: 18rem;
    margin-inline-start: var(--space-3);

    span {
      display: block;
      color: var(--quiet);
      font-size: var(--text-hint);
    }
  }

  [aria-current] strong {
    text-decoration: underline;
  }

  textarea {
    inline-size: 100%;
    max-block-size: 60dvh;
    padding: var(--space-2) 0;
    background: none;
    border: 0;
    border-radius: var(--space-1);
    resize: vertical;
    /* Grows with the text. Other browsers offer the corner. */
    field-sizing: content;
    min-block-size: 9rem;

    &::placeholder {
      color: var(--quiet);
      opacity: 1;
    }
  }

  p {
    font-size: var(--text-hint);
  }

  .wider,
  .unsure {
    color: var(--resin);
  }

  .left {
    color: var(--quiet);
  }

  .left:empty {
    display: none;
  }

  /* It stays in place, so that a screen reader notices its text. */
  .wider:empty {
    margin-block-start: calc(-1 * var(--space-3));
  }

  .error {
    color: var(--clay);
  }

  .unseen {
    position: absolute;
    clip-path: inset(50%);
  }

  .options {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(14rem, 100%), 1fr));
    align-items: center;
    gap: var(--space-3) var(--space-4);
    padding-block-start: var(--space-3);
    border-block-start: 1px solid var(--rule);
  }

  .options > :global(button) {
    justify-self: start;
  }

  .end {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: end;
    gap: var(--space-3);
  }
</style>

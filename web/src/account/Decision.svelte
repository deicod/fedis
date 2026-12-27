<script lang="ts">
  import { tick } from "svelte";
  import type { Notice } from "../api/appealing.ts";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { postAddress } from "../read/links.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { appealing as texts } from "../words/appealing.ts";
  import { exact } from "../words/time.ts";
  import { type Appealing, LONGEST } from "./appealing.svelte.ts";
  import { Attempt } from "./attempt.svelte.ts";

  /** One decision with everything that its owner may know, and the only appeal */
  interface Props {
    appealing: Appealing;
    notice: Notice;
    /** The notice is about to leave the page. Say why. */
    onlost: (reason: string) => void;
  }
  let { appealing, notice, onlost }: Props = $props();
  const uid = $props.id();
  const words = $derived(texts());
  const { id } = $derived(notice);

  let form = $state<HTMLFormElement>();
  let standing = $state<HTMLElement>();
  let open = $state(false);
  /** What is wrong with the text */
  let wrong = $state("");
  /** Why Fedis has not taken the appeal */
  let refusal = $state("");
  const attempt = new Attempt(() => form);

  const date = (time: string) => exact(time, preferences.language);
  /** The number of a post begins with its time. */
  const written = $derived(
    notice.status_id &&
      date(new Date(Number(BigInt(notice.status_id) >> 16n)).toISOString()),
  );
  const offered = $derived(notice.can_appeal);
  const writing = $derived(
    offered && (open || appealing.drafts.get(id) !== undefined),
  );

  async function begin() {
    open = true;
    refusal = "";
    await tick();
    form?.querySelector("textarea")?.focus();
  }

  async function end() {
    if (attempt.running) return;
    attempt.cancel();
    open = false;
    wrong = "";
    appealing.drafts.delete(id);
    await tick();
    standing?.focus();
  }

  async function send() {
    if (attempt.running || appealing.expired) return;
    const text = appealing.drafts.get(id) ?? "";
    wrong = !text.trim()
      ? words.empty
      : [...text].length > LONGEST
        ? words.long
        : "";
    refusal = "";
    if (wrong) {
      await tick();
      return form?.querySelector("textarea")?.focus();
    }
    await attempt.run(
      async (options) => {
        const outcome = await appealing.appeal(id, text, options);
        if (outcome === "gone") return onlost(words.refused.gone);
        if (outcome !== "sent") refusal = words.refused[outcome];
        if (outcome === "expired" || outcome === "unconfirmed") return;
        open = false;
        appealing.drafts.delete(id);
        await tick();
        standing?.focus();
      },
      { denied: words.refused.unconfirmed },
    );
  }
</script>

<article aria-labelledby={uid}>
  <h3 id={uid} tabindex="-1">
    <bdi>{words.names[notice.action](notice.username)}</bdi>
  </h3>
  <p class="quiet">
    <time datetime={notice.created_at}>{date(notice.created_at)}</time>
  </p>
  {#if written}
    <p>
      {words.post(written)}
      {#if notice.action !== "delete" || notice.lifted_at}
        <a href={postAddress(notice.username, notice.status_id!)}>
          {words.open}
        </a>
      {/if}
    </p>
  {/if}
  {#if notice.rules.length}
    <p>{words.rules}</p>
    <ul>
      {#each notice.rules as rule (rule.id)}<li>
          <bdi>{rule.description}</bdi>
        </li>{/each}
    </ul>
  {:else}
    <p>{words.reasons[notice.reason]}</p>
  {/if}
  <p>{words.effects[notice.action]}</p>
  <p>{words.deadline(date(notice.deadline))}</p>

  <!-- An answer can arrive while somebody reads. -->
  <div class="state" role="status" tabindex="-1" bind:this={standing}>
    {#if refusal && !writing}<p class="problem">{refusal}</p>{/if}
    {#if notice.approved !== null}
      <p>{notice.approved ? words.approved : words.rejected}</p>
    {:else if notice.submitted_at}
      <p>{words.waiting(notice.message !== null)}</p>
    {/if}
    {#if notice.lifted_at}
      <p>{words.lifted(date(notice.lifted_at))}</p>
    {/if}
    {#if !offered && !notice.submitted_at}
      <p>{words.closed}</p>
    {/if}
  </div>
  {#if notice.message !== null}
    <p id="{uid}-text" class="quiet">{words.yours}</p>
    <blockquote dir="auto" aria-labelledby="{uid}-text">
      {notice.message}
    </blockquote>
  {/if}

  {#if writing}
    <form
      bind:this={form}
      aria-labelledby={uid}
      onsubmit={(event) => {
        event.preventDefault();
        void send();
      }}
    >
      <Field
        label={words.why}
        hint={notice.action === "disable"
          ? words.once
          : `${words.once} ${words.shared}`}
        error={wrong || undefined}
      >
        {#snippet control(attributes)}
          <textarea
            {...attributes}
            rows="4"
            maxlength={LONGEST * 2}
            dir="auto"
            readonly={attempt.running}
            bind:value={
              () => appealing.drafts.get(id) ?? "",
              (text) => {
                appealing.drafts.set(id, text);
                wrong = "";
              }
            }></textarea>
        {/snippet}
      </Field>
      {#if attempt.problem || refusal}
        <p class="problem" role="alert">{attempt.problem?.text ?? refusal}</p>
      {/if}
      <div class="buttons">
        <Button
          main
          type="submit"
          aria-disabled={attempt.running || appealing.expired}
        >
          {words.send}
        </Button>
        <Button aria-disabled={attempt.running} onclick={end}>
          {words.cancel}
        </Button>
      </div>
      {#if attempt.running}<Loading />{/if}
    </form>
  {:else if offered}
    <div class="buttons">
      <Button aria-describedby={uid} onclick={begin}>{words.appeal}</Button>
    </div>
  {/if}
</article>

<style>
  article,
  form,
  .state {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  article {
    padding-block: var(--space-4);
    border-block-end: 1px solid var(--rule);
  }

  h3 {
    margin: 0;
    font-size: inherit;
    overflow-wrap: anywhere;
  }

  p,
  ul {
    max-inline-size: var(--measure);
    margin: 0;
  }

  ul {
    padding-inline-start: var(--space-4);
    overflow-wrap: anywhere;
  }

  .state {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
  }

  .quiet {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .problem {
    color: var(--clay);
  }

  blockquote {
    max-inline-size: var(--measure);
    margin: 0;
    padding: var(--space-3) var(--space-4);
    overflow: clip;
    background: var(--sheet);
    border: 1px solid var(--rule);
    border-radius: var(--round-control);
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }

  textarea {
    max-block-size: 20rem;
    resize: vertical;
    field-sizing: content;
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }
</style>

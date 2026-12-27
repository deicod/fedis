<script lang="ts">
  import { onDestroy, tick, untrack } from "svelte";
  import type { Account, Post } from "../api/entities.ts";
  import type { Failure } from "../api/failure.ts";
  import { CATEGORIES, MOST } from "../api/reporting.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Field from "../parts/Field.svelte";
  import Icon from "../parts/Icon.svelte";
  import Loading from "../parts/Loading.svelte";
  import { keepFocus } from "../shell/moving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getLive } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { words as postWords } from "../words/post.ts";
  import { relating as relatingWords } from "../words/relating.ts";
  import { reporting } from "../words/reporting.ts";
  import { shell } from "../words/shell.ts";
  import { exact } from "../words/time.ts";
  import { writing } from "../words/writing.ts";
  import { excerpt } from "./content.ts";
  import Mute from "./Mute.svelte";
  import { Relating } from "./relating.ts";
  import { reportOf } from "./report.svelte.ts";

  /** Says what will be sent and to whom, sends it and offers a mute or a block. */
  interface Props {
    account: Account;
    /** The post that somebody wants to report */
    post?: string | undefined;
    /** Ends with the acting profile */
    leave: AbortSignal;
    onclose: () => void;
  }
  let { account, post, leave, onclose }: Props = $props();
  const api = getApi();
  const { store } = api;
  const relating = new Relating(api, getLive());
  const profile = api.session!.acting!.account.acct;
  const words = $derived(reporting());

  const uid = $props.id();
  /** One report for as long as the dialog is open */
  const report = untrack(() => reportOf(api, account, leave));
  const { person, host } = report;
  untrack(() => post && report.begin(post));
  if (!report.offered) void report.readRules();

  const busy = $derived(report.waiting.has("report"));
  /** Somebody has tried to send it. Before that nothing is wrong. */
  let tried = $state(false);
  const problem = $derived(tried ? report.problem : undefined);
  let form = $state<HTMLFormElement>();
  let result = $state<HTMLElement>();

  /** The post that led here can be gone by the time the dialog closes. */
  const refocus = keepFocus(document.activeElement ?? document.body);
  let step = $state<"report" | "mute" | "block">("report");
  let next: "mute" | "block" | undefined;
  let left = false;
  onDestroy(() => (left = true));

  const say = (failure: Failure) =>
    failure.kind === "unreachable"
      ? words.unsure
      : explain(failure, preferences.language, { profile, about: "profile" });
  /** Why the last attempt has not arrived */
  const refusal = $derived.by(() => {
    const failure = report.failures.get("report");
    return report.changed ? words.changed : failure && say(failure);
  });

  const offers = $derived.by(() => {
    if (relating.refusal("manage_blocks")) return [];
    const relation = store.relationship(person.id);
    return [
      !relation?.muting && ("mute" as const),
      !relation?.blocking && ("block" as const),
    ].filter((offer) => offer !== false);
  });

  const shut = (within: EventTarget | null) =>
    (within as Element).closest("dialog")!.close();

  function closed() {
    if (next) step = next;
    else finish();
  }
  function finish() {
    onclose();
    void refocus();
  }

  async function send(event: SubmitEvent) {
    event.preventDefault();
    if (busy) return;
    tried = true;
    if (report.problem) {
      await tick();
      return form
        ?.querySelector<HTMLElement>(
          "fieldset[aria-describedby] input, textarea[aria-invalid]",
        )
        ?.focus();
    }
    // The last result says nothing about this attempt.
    notices.close();
    await report.send();
    await tick();
    if (leave.aborted) return;
    if (!left) return result?.focus();
    // Nobody looks at the dialog any more, but the answer still counts.
    if (report.sent) notices.show(words.received);
    else if (refusal) notices.show(refusal);
  }

  const audience = ({ visibility }: Post) =>
    postWords()[visibility === "private" ? "limited" : visibility];
  /** Everything about a post that no line of text can show */
  const more = ({ poll, media_attachments: files }: Post) =>
    [poll && words.poll, files.length && words.files(files.length)]
      .filter(Boolean)
      .join(", ");
</script>

{#snippet row(post: Post)}
  <label class="post">
    <input
      type="checkbox"
      disabled={report.full && !report.has(post.id)}
      bind:checked={
        () => report.has(post.id), (on) => report.choose(post.id, on)
      }
    />
    <span>
      <small
        class={{
          restricted:
            post.visibility === "private" || post.visibility === "direct",
        }}
      >
        {exact(post.created_at, preferences.language)}
        <span><Icon name={post.visibility} />{audience(post)}</span>
      </small>
      {#if post.spoiler_text}<strong dir="auto">
          {post.spoiler_text}
        </strong>{/if}
      <span class="text" dir="auto">{excerpt(post.content)}</span>
      {#if more(post)}<small>{more(post)}</small>{/if}
    </span>
  </label>
{/snippet}

{#snippet error(text: string, id?: string)}
  <p {id} class="error" role="alert">{text}</p>
{/snippet}

{#if step === "report"}
  <Dialog
    title={report.sent ? words.sent : words.title(person.acct)}
    onclose={closed}
  >
    {#if report.sent}
      <div class="sent">
        <p tabindex="-1" bind:this={result}>
          {words.received}
          {#if host && report.sent.forwarded !== undefined}
            {words[report.sent.forwarded ? "forwarded" : "notForwarded"](host)}
          {/if}
        </p>
        {#if offers.length}<p>{words.now(person.acct)}</p>{/if}
        <div class="buttons">
          {#each offers as offer (offer)}
            <Button
              onclick={({ currentTarget }) => {
                next = offer;
                shut(currentTarget);
              }}
            >
              {relatingWords().menu[offer](person.acct)}
            </Button>
          {/each}
          <Button main onclick={({ currentTarget }) => shut(currentTarget)}>
            {words.done}
          </Button>
        </div>
      </div>
    {:else}
      <form bind:this={form} onsubmit={send} novalidate>
        <!-- What is on its way must not change below it. -->
        <div inert={busy}>
          <p class="hint">{words.about(person.acct)}</p>
          <fieldset
            aria-describedby={problem === "reason"
              ? `${uid}-problem`
              : undefined}
          >
            <legend>{words.reason}</legend>
            {#if problem === "reason"}{@render error(
                words.noReason,
                `${uid}-problem`,
              )}{/if}
            {#each CATEGORIES as category (category)}
              {#if category !== "violation" || !report.offered || report.offered.length}
                <label>
                  <input
                    type="radio"
                    name="reason"
                    value={category}
                    bind:group={report.category}
                  />
                  {words.reasons[category]}
                </label>
              {/if}
            {/each}
          </fieldset>
          {#if report.category === "violation"}
            <fieldset
              aria-describedby={problem === "rules"
                ? `${uid}-problem`
                : undefined}
            >
              <legend>{words.rules}</legend>
              {#if problem === "rules"}{@render error(
                  words.noRule,
                  `${uid}-problem`,
                )}{/if}
              {#if report.offered}
                {#each report.offered as { id, text } (id)}
                  <label>
                    <input
                      type="checkbox"
                      disabled={report.rules.size >= MOST &&
                        !report.rules.has(id)}
                      bind:checked={
                        () => report.rules.has(id),
                        (on) => void report.rules[on ? "add" : "delete"](id)
                      }
                    />
                    <span dir="auto">{text}</span>
                  </label>
                {/each}
              {:else if report.failures.get("rules")}
                {@render error(words.rulesMissing)}
                <Button onclick={report.readRules}>{shell().retry}</Button>
              {:else}
                <Loading />
              {/if}
            </fieldset>
          {/if}
          <fieldset>
            <legend>{words.posts}</legend>
            <p class="hint">{words.postsHint}</p>
            {#if report.gone}
              <p class="error" role="status">{words.gone(report.gone)}</p>
            {/if}
            {#each report.posts as id (id)}{@render row(store.post(id)!)}{/each}
            {#if report.posts.length}
              <p class="hint" role="status">
                {words.selected(report.selected.length, MOST)}
              </p>
            {/if}
            {#if report.end}
              <p class="hint">{words.noMore(person.acct)}</p>
            {:else}
              {const failure = $derived(report.failures.get("posts"))}
              {#if failure}
                {@render error(
                  explain(failure, preferences.language, {
                    profile,
                    about: "profile",
                  }),
                )}
              {/if}
              <Button
                aria-disabled={report.waiting.has("posts")}
                onclick={report.morePosts}
              >
                {report.posts.length > 1
                  ? words.older
                  : words.choose(person.acct)}
              </Button>
            {/if}
          </fieldset>
          <Field
            label={words.comment}
            hint={words.commentHint}
            error={report.excess ? writing().tooLong(report.excess) : undefined}
          >
            {#snippet control(attributes)}
              <textarea
                {...attributes}
                rows="3"
                dir="auto"
                bind:value={report.comment}></textarea>
            {/snippet}
          </Field>
          {#if host}
            <Field label={words.forward(host)} hint={words.forwardHint(host)}>
              {#snippet control(attributes)}
                <input
                  {...attributes}
                  type="checkbox"
                  bind:checked={report.forward}
                />
              {/snippet}
            </Field>
          {/if}
        </div>
        {#if refusal}{@render error(refusal)}{/if}
        <div class="buttons">
          <Button onclick={({ currentTarget }) => shut(currentTarget)}>
            {shell().cancel}
          </Button>
          <Button main type="submit" aria-disabled={busy}>{words.send}</Button>
        </div>
      </form>
    {/if}
  </Dialog>
{:else if step === "mute"}
  <Mute
    name={person.acct}
    onyes={(seconds) => void relating.mute(account, seconds)}
    onclose={finish}
  />
{:else}
  {const { title, text, yes } = $derived(relatingWords().question.block)}
  <Ask
    title={title(person.acct)}
    text={text(person.acct)}
    {yes}
    onyes={() => void relating.block(account)}
    onclose={finish}
  />
{/if}

<style>
  form,
  form > div:first-child,
  .sent {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-6);
  }

  .sent {
    gap: var(--space-4);
  }

  fieldset {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    justify-items: start;
    min-inline-size: 0;
    margin: 0;
    padding: 0;
    border: 0;
  }

  fieldset > :global(button) {
    margin-block-start: var(--space-3);
  }

  legend {
    padding: 0;
    font-weight: 600;
  }

  label {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: var(--space-3);
    align-items: center;
    inline-size: 100%;
    min-block-size: 2.75rem;
    padding-block: var(--space-2);
    overflow-wrap: anywhere;
  }

  label > input {
    inline-size: 1.5rem;
    block-size: 1.5rem;
    margin: 0;
    accent-color: var(--pine);
  }

  .post {
    align-items: start;
    border-block-end: 1px solid var(--rule);
  }

  .post > span {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
  }

  .hint,
  small {
    max-inline-size: var(--measure);
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  small,
  small > span {
    --icon: 1.25rem;
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-3);
    align-items: center;
  }

  small > span {
    gap: var(--space-1);
  }

  .restricted > span {
    color: var(--heather);
  }

  strong {
    color: var(--resin);
    font-weight: inherit;
  }

  .text {
    display: -webkit-box;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 4;
    line-clamp: 4;
    overflow: hidden;
  }

  .error {
    max-inline-size: var(--measure);
    color: var(--clay);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    justify-content: end;
    gap: var(--space-3);
  }

  textarea {
    max-block-size: 20rem;
    resize: vertical;
    field-sizing: content;
  }
</style>

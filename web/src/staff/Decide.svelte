<script lang="ts">
  import type { Case, Evidence, Login } from "../api/cases.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import type { Desk } from "../api/staff.ts";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { excerpt } from "../read/content.ts";
  import { getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { cases as texts } from "../words/cases.ts";
  import { explain } from "../words/failures.ts";
  import { judging } from "../words/judging.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { staff } from "../words/staff.ts";
  import { writing } from "../words/writing.ts";
  import {
    aboutPosts,
    type Choice,
    type Choosing,
    free,
  } from "./choosing.svelte.ts";

  /**
   * What staff can decide, with the effect of each choice. Without a case it is
   * only about the profile.
   */
  interface Props {
    desk: Desk;
    deciding: Choosing;
    shown?: Case;
    /** The evidence that somebody has opened here */
    kept?: Record<string, Evidence>;
    /** A decision is on its way. */
    busy: boolean;
    /** The staff rights cover no decision about the profile itself. */
    barred?: boolean;
  }
  let {
    desk,
    deciding,
    shown,
    kept = {},
    busy,
    barred = false,
  }: Props = $props();
  const { signal } = getPlace();
  const words = $derived(texts());
  /** Nobody has reported anything without a case. */
  const told = $derived(shown ? words : judging());
  const uid = $props.id();

  const { choice } = $derived(deciding);
  const host = $derived(deciding.host || null);
  const offered = $derived(deciding.offers(kept));
  const posts = $derived(
    aboutPosts(choice) ? deciding.eligible(choice, kept) : [],
  );
  /** Why nobody knows for which profiles the login acts */
  let trouble = $state("");

  function choose(next: Choice) {
    deciding.choice = next;
    trouble = "";
    const only = <T,>(list: T[]) => (list.length === 1 ? list[0] : undefined);
    if (aboutPosts(next)) {
      const some = deciding.eligible(next, kept);
      for (const post of deciding.posts) {
        if (!some.includes(post)) deciding.posts.delete(post);
      }
      const one = only(some);
      if (one) deciding.posts.add(one);
    }
    if (next !== "disable" || deciding.reach) return;
    // Whoever returns after a failure tries again.
    const login = deciding.login ?? only(deciding.logins.filter(free))?.user_id;
    if (login) void pick(login);
  }
  // Nothing stays chosen that is no longer on offer.
  $effect(() => {
    if (!busy && choice !== "close" && !offered.includes(choice)) {
      choose("close");
    }
  });

  async function pick(login: string) {
    trouble = "";
    try {
      await deciding.pick(desk, login, { signal });
    } catch (error) {
      if (signal.aborted || deciding.login !== login) return;
      if (isFailure(error, "missing", "denied")) trouble = words.noReach;
      else if (error instanceof Failure) {
        trouble = explain(error, preferences.language);
      } else if (error instanceof DOMException) trouble = staff().locked;
      else throw error;
    }
  }

  /** How a post reads in one line. Only its number is known of the others. */
  function name(post: string): string {
    const at = words.at(shown!.status_ids.indexOf(post) + 1);
    const now = shown!.statuses.find(({ id }) => id === post);
    const text = now
      ? now.spoiler_text || excerpt(now.content)
      : excerpt(kept[post]?.evidence.content ?? "");
    const line = [...text].slice(0, 80).join("");
    return line ? `${at}: ${line}${line.length < text.length ? "…" : ""}` : at;
  }
  const label = (login: Login) =>
    words.loginName(signingIn().roles[login.role], login.user_id) +
    (free(login) ? "" : `, ${words.shut}`);
</script>

<div class="form" inert={busy}>
  <fieldset aria-describedby="{uid}-effect">
    <legend>{words.decision}</legend>
    {#each offered as one (one)}
      <label>
        <input
          type="radio"
          name="{uid}-decision"
          value={one}
          checked={choice === one}
          onchange={() => choose(one)}
        />
        {words.choices[one]}
      </label>
    {/each}
  </fieldset>
  {#if barred}<p class="quiet">{words.barred}</p>{/if}

  <div id="{uid}-effect" class="effect" aria-live="polite">
    {#if choice === "close"}
      <p>{shown ? words.closing : judging().choose}</p>
    {:else}
      <p>
        {choice === "none" && !shown
          ? judging().warn
          : words.effects[choice](host)}
      </p>
      <p>
        {host
          ? words.toldNobody
          : choice === "disable"
            ? told.toldPerson
            : told.toldOwners}
      </p>
      {#if deciding.repeated}<p>{words.twice}</p>{/if}
    {/if}
  </div>

  {#if posts.length}
    <fieldset>
      <legend>{words.which}</legend>
      {#each posts as post (post)}
        <label>
          <input
            type="checkbox"
            bind:checked={
              () => deciding.posts.has(post),
              (on) => void deciding.posts[on ? "add" : "delete"](post)
            }
          />
          <span dir="auto">{name(post)}</span>
        </label>
      {/each}
    </fieldset>
  {/if}

  {#if choice === "disable"}
    <fieldset>
      <legend>{words.login}</legend>
      {#each deciding.logins as login (login.user_id)}
        <label>
          <input
            type="radio"
            name="{uid}-login"
            value={login.user_id}
            disabled={!free(login)}
            checked={deciding.login === login.user_id}
            onchange={() => pick(login.user_id)}
          />
          {label(login)}
        </label>
      {/each}
    </fieldset>
    {#if deciding.reach}
      <div class="effect" aria-live="polite">
        <p>{words.reach(deciding.reach.length)}</p>
        <ul>
          {#each deciding.reach as { id, account } (id)}
            <li><bdi>@{account.acct}</bdi></li>
          {/each}
        </ul>
      </div>
    {:else if trouble}
      <p class="error" role="alert">{trouble}</p>
      <div>
        <Button onclick={() => pick(deciding.login!)}>{shell().retry}</Button>
      </div>
    {:else if deciding.login}
      <Loading />
    {/if}
  {/if}

  {#if choice !== "close"}
    <Field
      label={words.note}
      hint={words.noteHint}
      error={deciding.excess ? writing().tooLong(deciding.excess) : undefined}
    >
      {#snippet control(attributes)}
        <textarea {...attributes} rows="2" dir="auto" bind:value={deciding.note}
        ></textarea>
      {/snippet}
    </Field>
  {/if}
</div>

<style>
  .form,
  .effect {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    overflow-wrap: anywhere;
  }

  .effect {
    max-inline-size: var(--measure);
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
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
  }

  label > input {
    inline-size: 1.5rem;
    block-size: 1.5rem;
    margin: 0;
    accent-color: var(--pine);
  }

  ul {
    margin: 0;
    padding-inline-start: var(--space-6);
  }

  .quiet {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  textarea {
    max-block-size: 20rem;
    resize: vertical;
    field-sizing: content;
  }

  .error {
    color: var(--clay);
  }
</style>

<script lang="ts">
  import { type Snippet, tick } from "svelte";
  import { Failure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { editor as words } from "../words/editor.ts";
  import { explain } from "../words/failures.ts";
  import type { Editor, Key, Section } from "./editor.svelte.ts";

  /** Choices that are saved together. A failure keeps all of them. */
  interface Props {
    editor: Editor;
    section: Section;
    /** Whether the role allows to change them */
    allowed?: boolean;
    /** Whether Fedis would accept them. Otherwise their fields say why. */
    check?: () => boolean;
    children: Snippet;
  }
  let {
    editor,
    section,
    allowed = true,
    check = () => true,
    children,
  }: Props = $props();
  const place = getPlace();
  const profile = getApi().session!.acting!.account.acct;
  const id = $props.id();
  const shared = $derived(section === "profile" || section === "reach");
  const changed = $derived(editor.changed(section));
  /** Somebody can have taken back one of these since. */
  const newer = $derived(
    editor.newer.filter((key) => (changed as Key[]).includes(key)),
  );
  const idle = $derived(!!editor.busy || !changed.length);
  let failure = $state.raw<Failure>();
  let form: HTMLFormElement;

  const explained = (failure: Failure) =>
    explain(failure, preferences.language, {
      profile,
      draft: section === "profile",
    });
  const listed = $derived(
    new Intl.ListFormat(preferences.language).format(
      newer.map((key) => words().keys[key]),
    ),
  );

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (idle) return;
    failure = undefined;
    if (!check()) {
      await tick();
      form.querySelector<HTMLElement>("[aria-invalid]")?.focus();
      return;
    }
    try {
      if (await editor.save(section)) notices.show(words()[section].saved);
    } catch (error) {
      if (place.signal.aborted) notices.fail(error, { profile });
      else if (error instanceof Failure) failure = error;
      else if (!(error instanceof DOMException)) throw error;
    }
  }

  /** Take over what somebody else has saved. The own version can return. */
  async function take() {
    const mine = editor.drop(newer);
    notices.show(words().taken, () => editor.restore(mine));
    await tick();
    form.querySelector<HTMLElement>("[type=submit]")?.focus();
  }
</script>

<form bind:this={form} onsubmit={submit} novalidate aria-labelledby={id}>
  <h2 {id}>{words()[section].title}</h2>
  <p>{shared ? words().shared(profile) : words().personal}</p>
  {#if !allowed}<p>{explained(new Failure("denied"))}</p>{/if}
  {@render children()}
  {#if failure}
    <p class="error" role="alert">{explained(failure)}</p>
  {:else if newer.length}
    <p class="error" role="alert">{words().newer(listed)}</p>
    <a href="/@{profile}">{words().showNewer}</a>
  {/if}
  {#if allowed}
    <div>
      <Button main type="submit" aria-disabled={idle}>
        {newer.length ? words().saveAnyway : words()[section].save}
      </Button>
      {#if newer.length}
        <Button onclick={take}>{words().take}</Button>
      {/if}
    </div>
  {/if}
</form>

<style>
  form {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
    padding-block: var(--space-6);
    border-block-start: 1px solid var(--rule);
  }

  /* Whatever needs more says so itself. */
  form > :global(*) {
    max-inline-size: 36rem;
  }

  h2 {
    font-size: var(--text-title);
    line-height: 1.3;
  }

  h2 + p {
    margin-block-start: calc(-1 * var(--space-3));
  }

  p {
    color: var(--quiet);
  }

  .error {
    color: var(--clay);
  }

  a {
    display: grid;
    align-items: center;
    justify-self: start;
    min-block-size: 2.75rem;
  }

  div {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }
</style>

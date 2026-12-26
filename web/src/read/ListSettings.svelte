<script lang="ts">
  import {
    type List,
    LONGEST_TITLE,
    type Rule,
    RULES,
    saveList,
  } from "../api/lists.ts";
  import { Failure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Field from "../parts/Field.svelte";
  import { getApi, getLive } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { lists as words } from "../words/lists.ts";
  import { shell } from "../words/shell.ts";

  /** Create a list or change one. A failure keeps what was typed. */
  interface Props {
    list?: List | undefined;
    onsave: (list: List) => void;
    onclose: () => void;
  }
  let { list, onsave, onclose }: Props = $props();
  const api = getApi();
  const live = getLive();
  const profile = api.session!.acting!.account.acct;

  // The dialog keeps what was typed, whatever happens to the list meanwhile.
  // svelte-ignore state_referenced_locally
  const before = list;
  let title = $state(before?.title ?? "");
  let rule = $state<Rule>(before?.replies_policy ?? "list");
  let exclusive = $state(before?.exclusive ?? false);
  let untitled = $state(false);
  let failure = $state<string>();
  let busy = $state(false);
  let input = $state<HTMLInputElement>();

  const shut = (within: EventTarget | null) =>
    (within as Element).closest("dialog")!.close();

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const { currentTarget: form } = event;
    if (busy) return;
    untitled = !title.trim();
    if (untitled) return input?.focus();
    busy = true;
    failure = undefined;
    try {
      const settings = {
        title: title.trim(),
        replies_policy: rule,
        exclusive,
      };
      const saved = await saveList(api, settings, before?.id);
      shut(form);
      onsave(saved);
      // Home and the list gain or lose posts.
      live?.related();
    } catch (error) {
      if (error instanceof DOMException) return;
      failure = explain(
        error instanceof Failure ? error : new Failure("unreachable"),
        preferences.language,
        { profile },
      );
    } finally {
      busy = false;
    }
  }
</script>

<Dialog title={before ? words().changeTitle : words().create} {onclose}>
  <form onsubmit={submit} novalidate>
    <Field
      label={words().title}
      error={untitled && !title.trim() ? words().untitled : undefined}
    >
      {#snippet control(attributes)}
        <input
          {...attributes}
          bind:this={input}
          bind:value={title}
          maxlength={LONGEST_TITLE}
          autocomplete="off"
        />
      {/snippet}
    </Field>
    <Field label={words().replies}>
      {#snippet control(attributes)}
        <select {...attributes} bind:value={rule}>
          {#each RULES as one (one)}
            <option value={one}>{words().rules[one]}</option>
          {/each}
        </select>
      {/snippet}
    </Field>
    <Field label={words().exclusive} hint={words().exclusiveHint}>
      {#snippet control(attributes)}
        <input {...attributes} type="checkbox" bind:checked={exclusive} />
      {/snippet}
    </Field>
    {#if failure}<p role="alert">{failure}</p>{/if}
    <div>
      <Button onclick={({ currentTarget }) => shut(currentTarget)}>
        {shell().cancel}
      </Button>
      <Button main type="submit" aria-disabled={busy}>{words().save}</Button>
    </div>
  </form>
</Dialog>

<style>
  form {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
  }

  p {
    color: var(--clay);
  }

  div {
    display: flex;
    flex-wrap: wrap;
    justify-content: end;
    gap: var(--space-3);
  }
</style>

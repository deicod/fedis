<script lang="ts">
  import { SvelteSet } from "svelte/reactivity";
  import type { Account } from "../api/entities.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { type List, lists as readLists, putOnList } from "../api/lists.ts";
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { entries } from "../shell/entries.ts";
  import { getApi, getLive } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { lists as words } from "../words/lists.ts";
  import { shell } from "../words/shell.ts";

  /** Which lists somebody is on. Each choice counts at once. */
  interface Props {
    account: Pick<Account, "id" | "acct">;
    onclose: () => void;
  }
  let { account, onclose }: Props = $props();
  const api = getApi();
  const live = getLive();
  const profile = api.session!.acting!.account.acct;

  let all = $state.raw<List[]>();
  let failure = $state<string>();
  const on = new SvelteSet<string>();
  const busy = new SvelteSet<string>();

  const say = (error: unknown) =>
    explain(
      error instanceof Failure ? error : new Failure("unreachable"),
      preferences.language,
      { profile, about: "profile" },
    );

  async function load() {
    failure = undefined;
    try {
      const [every, theirs] = await Promise.all([
        readLists(api),
        readLists(api, account.id),
      ]);
      on.clear();
      theirs.forEach(({ id }) => on.add(id));
      all = every;
    } catch (error) {
      failure = say(error);
    }
  }
  void load();

  async function choose(list: string, box: HTMLInputElement) {
    const { checked } = box;
    // The box shows what counts until Fedis has answered.
    box.checked = on.has(list);
    if (busy.has(list)) return;
    busy.add(list);
    failure = undefined;
    try {
      await putOnList(api, list, account.id, checked);
      on[checked ? "add" : "delete"](list);
      live?.related();
    } catch (error) {
      if (error instanceof DOMException) return;
      if (isFailure(error, "missing")) {
        await load();
      } else {
        failure = isFailure(error, "refused")
          ? words().follow(account.acct)
          : say(error);
      }
    } finally {
      busy.delete(list);
    }
  }
</script>

<Dialog title={words().on(account.acct)} {onclose}>
  {#if all?.length}
    {#each all as { id, title, exclusive } (id)}
      <Field label={title} {...exclusive && { hint: words().away }}>
        {#snippet control(attributes)}
          <input
            {...attributes}
            type="checkbox"
            checked={on.has(id)}
            aria-busy={busy.has(id)}
            onchange={({ currentTarget }) => choose(id, currentTarget)}
          />
        {/snippet}
      </Field>
    {/each}
    <p>{words().unfollowing}</p>
  {:else if all}
    <Empty text={words().none}>
      <a href={entries.lists}>{words().create}</a>
    </Empty>
  {:else if !failure}
    <Loading />
  {/if}
  {#if failure}<p class="failure" role="alert">{failure}</p>{/if}
  <div>
    {#if !all && failure}
      <Button onclick={load}>{shell().retry}</Button>
    {/if}
    <Button
      main
      onclick={({ currentTarget }) => currentTarget.closest("dialog")!.close()}
    >
      {words().done}
    </Button>
  </div>
</Dialog>

<style>
  p {
    padding-block-start: var(--space-3);
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .failure {
    color: var(--clay);
  }

  div {
    display: flex;
    flex-wrap: wrap;
    justify-content: end;
    gap: var(--space-3);
    margin-block-start: var(--space-4);
  }
</style>

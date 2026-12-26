<script lang="ts">
  import { Failure } from "../api/failure.ts";
  import {
    type Action,
    ACTIONS,
    policy as read,
    type Policy,
    type Rule,
    RULES,
    setRule,
  } from "../api/requests.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { requests } from "../words/requests.ts";
  import { shell } from "../words/shell.ts";

  const api = getApi();
  const { signal } = getPlace();
  const profile = api.session!.acting!.account.acct;
  const allowed = api.allows("manage_notifications");
  const words = $derived(requests());

  let policy = $state.raw<Policy>();
  /** Chosen, but not confirmed yet */
  let chosen = $state.raw<Partial<Record<Rule, Action | undefined>>>({});
  let failure = $state.raw<Failure>();

  async function load() {
    failure = undefined;
    try {
      policy = await read(api, { signal });
    } catch (error) {
      if (signal.aborted) return;
      if (!(error instanceof Failure)) throw error;
      failure = error;
    }
  }
  void load();

  /** One change after the other, so the last choice wins. */
  let queue = Promise.resolve();
  function choose(rule: Rule, action: Action) {
    chosen = { ...chosen, [rule]: action };
    queue = queue.then(() => save(rule, action));
  }

  async function save(rule: Rule, action: Action) {
    const before = policy![rule];
    try {
      policy = await setRule(api, rule, action);
      notices.show(requests().saved, () => choose(rule, before));
    } catch (error) {
      notices.fail(error, { profile });
    }
    // Somebody can have chosen something else meanwhile.
    if (chosen[rule] === action) chosen = { ...chosen, [rule]: undefined };
  }
</script>

<Title text={words.policy} />
{#if policy}
  <div>
    <p>{words.scope(profile)}</p>
    <p class="gone">{words.gone}</p>
    {#if !allowed}
      <p>{explain(new Failure("denied"), preferences.language, { profile })}</p>
    {/if}
    {#each RULES as rule (rule)}
      <Field label={words.rules[rule]} hint={words.hints[rule] ?? ""}>
        {#snippet control(attributes)}
          <select
            {...attributes}
            disabled={!allowed}
            bind:value={
              () => chosen[rule] ?? policy![rule],
              (action) => choose(rule, action)
            }
          >
            {#each ACTIONS as action (action)}
              <option value={action}>{words.actions[action]}</option>
            {/each}
          </select>
        {/snippet}
      </Field>
    {/each}
    <p>{words.order}</p>
    <p>{words.alone}</p>
  </div>
{:else if failure}
  <Empty text={explain(failure, preferences.language, { profile })}>
    <Button onclick={load}>{shell().retry}</Button>
  </Empty>
{:else}
  <Loading />
{/if}

<style>
  div {
    display: grid;
    gap: var(--space-6);
    max-inline-size: 30rem;
    padding-block: var(--space-4);
  }

  p {
    color: var(--quiet);
  }

  .gone {
    color: var(--ink);
    font-weight: 600;
  }
</style>

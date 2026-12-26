<script lang="ts">
  import { Failure } from "../api/failure.ts";
  import { type Action, ACTIONS, type Rule, RULES } from "../api/requests.ts";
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
  import { Choices } from "./choices.svelte.ts";

  const api = getApi();
  const { signal } = getPlace();
  const profile = api.session!.acting!.account.acct;
  const allowed = $derived(api.allows("manage_notifications"));
  const words = $derived(requests());

  const choices = new Choices(api);
  let failure = $state.raw<Failure>();

  async function load() {
    failure = undefined;
    try {
      await choices.load({ signal });
    } catch (error) {
      if (signal.aborted) return;
      if (!(error instanceof Failure)) throw error;
      failure = error;
    }
  }
  void load();

  async function choose(rule: Rule, action: Action) {
    try {
      const before = await choices.choose(rule, action);
      if (before) {
        notices.show(requests().saved, () => void choose(rule, before));
      }
    } catch (error) {
      notices.fail(error, { profile });
    }
  }
</script>

<Title text={words.policy} />
{#if choices.loaded}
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
              () => choices.get(rule)!, (action) => void choose(rule, action)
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

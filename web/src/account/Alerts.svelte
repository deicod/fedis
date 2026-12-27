<script lang="ts">
  import type { AlertType } from "../api/entities.ts";
  import { Failure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { queueParts, staffPlaces } from "../shell/staff.ts";
  import Title from "../shell/Title.svelte";
  import { alerts as texts } from "../words/alerts.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { Alerts, TYPES } from "./alerts.svelte.ts";

  const api = getApi();
  const { signal } = getPlace();
  const profile = api.session!.acting!.account.acct;
  const words = $derived(texts());
  const alerts = new Alerts(api);
  const account = $derived(api.session?.acting?.account);
  const cases = $derived(queueParts(account).includes("cases"));
  const people = $derived(
    staffPlaces(account).some(({ name }) => name === "people"),
  );
  const types = $derived(
    (Object.keys(TYPES) as AlertType[]).filter(
      (type) =>
        (type !== "admin.report" || cases) &&
        (type !== "admin.sign_up" || people),
    ),
  );
  let failure = $state.raw<Failure>();

  async function load() {
    failure = undefined;
    try {
      await alerts.load({ signal });
      if (alerts.missing) return;
      const name = "notifications";
      const permission = await navigator.permissions?.query({ name });
      permission?.addEventListener("change", alerts.review, { signal });
    } catch (error) {
      if (signal.aborted || error instanceof TypeError) return;
      if (!(error instanceof Failure)) throw error;
      failure = error;
    }
  }
  void load();

  const fail = (error: unknown) => notices.fail(error);
  async function turn(on: boolean) {
    try {
      if (await alerts.turn(on)) notices.show(on ? texts().on : texts().off);
    } catch (error) {
      fail(error);
    }
  }
</script>

<Title text={words.title} />
{#if alerts.loaded}
  <div>
    <p>{words.about(profile)}</p>
    {#if alerts.missing}
      <p class="missing">{words.missing[alerts.missing]}</p>
    {:else}
      <Field
        label={words.show}
        hint={words.scope}
        error={alerts.problem && words.problem[alerts.problem](location.host)}
      >
        {#snippet control(attributes)}
          <input
            {...attributes}
            type="checkbox"
            bind:checked={() => alerts.on, (on) => void turn(on)}
          />
        {/snippet}
      </Field>
      {#if alerts.on}
        <fieldset>
          <legend>{words.types}</legend>
          {#each types as type (type)}
            <label>
              <input
                type="checkbox"
                bind:checked={
                  () => alerts.types[type],
                  (on) => void alerts.choose(type, on).catch(fail)
                }
              />
              {words.type[type]}
            </label>
          {/each}
        </fieldset>
        {#if !types.some((type) => alerts.types[type])}
          <p>{words.nothing}</p>
        {/if}
      {/if}
    {/if}
  </div>
{:else if failure}
  <Empty text={explain(failure, preferences.language)}>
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

  .missing {
    color: var(--ink);
    font-weight: 600;
  }

  fieldset {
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
    display: flex;
    gap: var(--space-3);
    align-items: center;
    min-block-size: 2.75rem;
  }

  label input {
    flex: none;
    inline-size: 1.5rem;
    block-size: 1.5rem;
    margin: 0;
    accent-color: var(--pine);
  }
</style>

<script lang="ts">
  import { SvelteSet } from "svelte/reactivity";
  import type { Case } from "../api/cases.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import { instance } from "../api/reading.ts";
  import { CATEGORIES, type Category, MOST } from "../api/reporting.ts";
  import type { Desk } from "../api/staff.ts";
  import Button from "../parts/Button.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { cases as texts } from "../words/cases.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { type Cases, contents } from "./cases.svelte.ts";

  /** What a case is about, and the form that corrects it */
  interface Props {
    desk: Desk;
    cases: Cases;
    shown: Case;
    /** Whether a correction is not saved yet */
    correcting: boolean;
    /** What the page has said about the last step no longer matters. */
    onstep: () => void;
  }
  let {
    desk,
    cases,
    shown,
    correcting = $bindable(),
    onstep,
  }: Props = $props();
  const api = getApi();
  const { signal } = getPlace();
  const words = $derived(texts());
  const uid = $props.id();

  /** The case as somebody has read it before the correction */
  let seen = $state.raw<Case>();
  let category = $state<Category>("other");
  const chosen = new SvelteSet<string>();
  let offered = $state.raw<Case["rules"]>();
  let missing = $state(false);
  let busy = $state(false);
  let trouble = $state("");
  let place: HTMLElement;

  /** A rule that the case already names keeps the words of that time. */
  const rules = $derived(
    offered && [
      ...(seen?.rules ?? []),
      ...offered.filter(({ id }) => !seen?.rules.some((one) => one.id === id)),
    ],
  );
  /** Nobody can choose a rule before all of them are on screen. */
  const idle = $derived(busy || (category === "violation" && !rules));
  const name = ({ category, rules }: Case) =>
    [words.reasons[category], ...rules.map(({ text }) => `“${text}”`)].join(
      ", ",
    );

  async function readRules() {
    missing = false;
    try {
      offered = (await instance(api, { signal })).rules;
    } catch {
      missing = true;
    }
  }

  function begin() {
    if (seen) return close();
    seen = shown;
    const now = contents(shown);
    category = now.category;
    chosen.clear();
    for (const id of now.rule_ids) chosen.add(id);
    trouble = "";
    correcting = true;
    if (!offered) void readRules();
  }

  function close() {
    if (busy) return;
    seen = undefined;
    correcting = false;
    onstep();
    place.querySelector("button")?.focus();
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    const before = seen;
    if (idle || !before) return;
    busy = true;
    trouble = "";
    onstep();
    notices.close();
    const rule_ids = category === "violation" ? [...chosen] : [];
    let text = "";
    let saved = false;
    try {
      saved = await cases.correct(desk, before, { category, rule_ids });
      if (!saved) {
        // Whoever saves again has read what stands there now.
        seen = cases.get(before.id) ?? before;
        text = words.reasonNewer(name(seen));
      }
    } catch (error) {
      // Closing the login changes nothing.
      if (error instanceof Failure) {
        text = isFailure(error, "missing")
          ? words.missing
          : explain(error, preferences.language);
      } else if (!(error instanceof DOMException)) throw error;
    } finally {
      busy = false;
    }
    if (saved) notices.show(words.saved);
    else if (signal.aborted && text) notices.show(text);
    trouble = text;
    if (saved && !signal.aborted) close();
  }
</script>

<section aria-labelledby={uid}>
  <h2 id={uid}>{words.reason}</h2>
  <p>{words.reasons[shown.category]}</p>
  {#if shown.rules.length}
    <ul>
      {#each shown.rules as { id, text } (id)}<li>
          <span dir="auto">{text}</span>
        </li>{/each}
    </ul>
  {/if}
  <div bind:this={place}>
    <Button aria-expanded={!!seen} aria-disabled={busy} onclick={begin}>
      {words.correct}
    </Button>
  </div>
  {#if seen}
    <form onsubmit={save}>
      <div inert={busy}>
        <fieldset>
          <legend>{words.reason}</legend>
          {#each CATEGORIES as one (one)}
            <label>
              <input
                type="radio"
                name="{uid}-reason"
                value={one}
                bind:group={category}
              />
              {words.reasons[one]}
            </label>
          {/each}
        </fieldset>
        {#if category === "violation"}
          <fieldset>
            <legend>{words.rules}</legend>
            {#if rules}
              {#each rules as { id, text } (id)}
                <label>
                  <input
                    type="checkbox"
                    disabled={chosen.size >= MOST && !chosen.has(id)}
                    bind:checked={
                      () => chosen.has(id),
                      (on) => void chosen[on ? "add" : "delete"](id)
                    }
                  />
                  <span dir="auto">{text}</span>
                </label>
              {/each}
            {:else if missing}
              <p class="error" role="alert">{words.rulesMissing}</p>
              <Button onclick={readRules}>{shell().retry}</Button>
            {:else}
              <Loading />
            {/if}
          </fieldset>
        {/if}
      </div>
      {#if trouble}<p class="error" role="alert">{trouble}</p>{/if}
      <div class="buttons">
        <Button aria-disabled={busy} onclick={close}>{shell().cancel}</Button>
        <Button main type="submit" aria-disabled={idle}>
          {words.save}
        </Button>
      </div>
    </form>
  {/if}
</section>

<style>
  section,
  form,
  form > div:first-child {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
    overflow-wrap: anywhere;
  }

  h2 {
    font-size: var(--text-body);
  }

  ul {
    margin: 0;
    padding-inline-start: var(--space-6);
  }

  form {
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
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

  input {
    inline-size: 1.5rem;
    block-size: 1.5rem;
    margin: 0;
    accent-color: var(--pine);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  .error {
    color: var(--clay);
  }
</style>

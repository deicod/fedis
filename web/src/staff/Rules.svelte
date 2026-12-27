<script lang="ts">
  import { tick } from "svelte";
  import { Failure } from "../api/failure.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Content from "../read/Content.svelte";
  import { plain } from "../read/content.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { editor } from "../words/editor.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";
  import type { Instance, Row } from "./instance.svelte.ts";
  import RuleForm from "./RuleForm.svelte";

  interface Props {
    instance: Instance;
    say: (failure: Failure, draft?: boolean) => string;
  }
  let { instance, say }: Props = $props();
  const words = $derived(staff());
  let section: HTMLElement;
  let added = $state("");
  let retiring = $state.raw<{ rule: Row; at: number }>();
  let failure = $state.raw<Failure>();

  /** The heading, or the button that has opened the form */
  async function rest(id?: string) {
    await tick();
    section
      ?.querySelector<HTMLElement>(id ? `[data-rule="${id}"] button` : "h2")
      ?.focus();
  }

  async function edit(rule: Row) {
    instance.write(rule, rule.text);
    await tick();
    section
      ?.querySelector<HTMLElement>(`[data-rule="${rule.id}"] textarea`)
      ?.focus();
  }

  async function close(rule: Row) {
    instance.write(rule);
    await rest(rule.gone ? undefined : rule.id);
  }

  async function save(rule: Row) {
    if (rule.gone) {
      await instance.addRule(rule.draft!.text);
      instance.write(rule);
      notices.show(words.ruleAdded);
      await rest();
    } else if (await instance.saveRule(rule)) {
      notices.show(words.ruleSaved);
      await rest(rule.id);
    }
  }

  async function add() {
    const text = added;
    await instance.addRule(text);
    if (added === text) added = "";
    notices.show(words.ruleAdded);
  }

  async function retire(rule: Row) {
    failure = undefined;
    notices.close();
    try {
      const done = await instance.retire(rule);
      notices.show(done ? words.retired : words.retiredNewer);
      await rest(done ? undefined : rule.id);
    } catch (error) {
      if (error instanceof DOMException) return;
      if (!(error instanceof Failure)) throw error;
      failure = error;
    }
  }

  const said = ({ draft, gone, text }: Row) =>
    gone ? words.ruleGone : draft?.newer ? words.ruleNewer(text) : undefined;
</script>

<section bind:this={section}>
  <h2 tabindex="-1">{words.rules}</h2>
  <p>{words.rulesText}</p>
  {#if instance.rows.length}
    <ol>
      {#each instance.rows as rule, n (rule.id)}
        <li data-rule={rule.id}>
          {#if rule.draft}
            <RuleForm
              label={rule.gone ? words.newRule : words.rule(n + 1)}
              yes={rule.gone
                ? words.addRule
                : rule.draft.newer
                  ? editor().saveAnyway
                  : words.saveRule}
              said={said(rule)}
              busy={instance.busy}
              {say}
              bind:text={
                () => rule.draft!.text, (text) => instance.write(rule, text)
              }
              onsave={() => save(rule)}
              onclose={() => void close(rule)}
            />
          {:else}
            <Content post={plain(rule.text)} />
            <div>
              <Button
                aria-label={words.editRule(n + 1)}
                onclick={() => void edit(rule)}
              >
                {words.edit}
              </Button>
              <Button
                aria-label={words.retireRule(n + 1)}
                aria-disabled={instance.busy}
                onclick={() =>
                  instance.busy || (retiring = { rule, at: n + 1 })}
              >
                {words.retire}
              </Button>
            </div>
          {/if}
        </li>
      {/each}
    </ol>
  {:else}
    <p>{words.noRules}</p>
  {/if}
  {#if failure}<p class="error" role="alert">{say(failure)}</p>{/if}
  {#if instance.full}
    <p>{words.full}</p>
  {/if}
  {#if !instance.full || added}
    <RuleForm
      label={words.newRule}
      yes={words.addRule}
      busy={instance.busy}
      {say}
      bind:text={added}
      onsave={add}
    />
  {/if}
</section>
{#if retiring}
  {const { rule, at } = $derived(retiring)}
  <Ask
    title={words.retireTitle(at)}
    text={words.retireText}
    yes={words.retireRule(at)}
    no={shell().cancel}
    onyes={() => void retire(rule)}
    onclose={() => (retiring = undefined)}
  />
{/if}

<style>
  section,
  ol {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
  }

  section {
    padding-block: var(--space-6);
    border-block-start: 1px solid var(--rule);
  }

  section > :global(*) {
    max-inline-size: 36rem;
  }

  h2 {
    font-size: var(--text-title);
    line-height: 1.3;
  }

  p {
    color: var(--quiet);
  }

  .error {
    color: var(--clay);
  }

  ol {
    margin: 0;
    padding-inline-start: var(--space-8);
  }

  li {
    padding-block-end: var(--space-4);
    border-block-end: 1px solid var(--rule);
    overflow-wrap: anywhere;
  }

  div {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
    margin-block-start: var(--space-3);
  }
</style>

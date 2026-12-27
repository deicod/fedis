<script lang="ts">
  import { tick } from "svelte";
  import { canonicalDomain } from "../api/domains.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import type { Answer } from "../api/send.ts";
  import { type Desk, ask, request } from "../api/staff.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getPlace } from "../shell/places.svelte.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";

  interface Block {
    id: string;
    domain: string;
  }
  let {
    desk,
    say,
  }: { desk: Desk; say: (failure: Failure, draft?: boolean) => string } =
    $props();
  const { signal } = getPlace();
  const words = $derived(staff());
  const path = "/email_domain_blocks";
  const first = `${path}?limit=40`;

  let heading: HTMLHeadingElement;
  let input: HTMLInputElement;
  let page = $state.raw<Answer<Block[]>>();
  let shown = $state(first);
  let attempted = first;
  let reading = $state(false);
  let saving = $state(false);
  let draft = $state("");
  let invalid = $state(false);
  let loadFailure = $state.raw<Failure | DOMException>();
  let saveFailure = $state.raw<Failure>();
  let removing = $state.raw<Block>();
  const busy = $derived(reading || saving);

  async function load(next: string, quiet = false, focus = false) {
    if (reading) return;
    attempted = next;
    reading = true;
    loadFailure = undefined;
    try {
      page = await desk.run(
        (bearer) => request<Block[]>(bearer, "GET", next, { signal }),
        { quiet, signal },
      );
      shown = next;
      if (focus) {
        await tick();
        heading.focus();
      }
    } catch (error) {
      if (signal.aborted) return;
      if (!(error instanceof Failure || error instanceof DOMException))
        throw error;
      loadFailure = error;
    } finally {
      reading = false;
    }
  }
  void load(first, true);

  async function save(block?: Block) {
    if (busy) return;
    const entered = draft;
    const domain = block?.domain ?? canonicalDomain(entered);
    saveFailure = undefined;
    notices.close();
    if (!domain) {
      invalid = true;
      input.focus();
      return;
    }
    saving = true;
    try {
      await desk
        .run(
          (bearer) =>
            block
              ? ask(bearer, "DELETE", `${path}/${block.id}`, { signal })
              : ask(bearer, "POST", path, { signal }, { domain }),
          { signal },
        )
        .catch((error: unknown) => {
          if (!block || !isFailure(error, "missing")) throw error;
        });
      if (!block && draft === entered) draft = "";
      notices.show(block ? words.emailDomainRemoved : words.emailDomainAdded);
      await load(first, false, block !== undefined);
    } catch (error) {
      if (error instanceof DOMException) return;
      if (!(error instanceof Failure)) throw error;
      saveFailure = error;
    } finally {
      saving = false;
    }
  }
</script>

<div class="blocks">
  <h3 bind:this={heading} tabindex="-1">{words.emailDomainBlocks}</h3>
  <p>{words.emailDomainBlocksText}</p>
  {#if page?.body.length}
    <ul>
      {#each page.body as block (block.id)}
        <li>
          <bdi>{block.domain}</bdi>
          <Button
            aria-label={words.removeEmailDomain(block.domain)}
            aria-disabled={busy}
            onclick={() => busy || (removing = block)}
          >
            {words.removeEmailBlock}
          </Button>
        </li>
      {/each}
    </ul>
  {:else if page}
    <p>
      {shown === first ? words.noEmailDomainBlocks : words.noOlderEmailDomains}
    </p>
  {:else if reading}
    <Loading />
  {/if}
  {#if page?.older || shown !== first}
    <div class="pages">
      {#if shown !== first}
        <Button
          aria-disabled={busy}
          onclick={() => busy || load(first, false, true)}
        >
          {words.firstEmailDomains}
        </Button>
      {/if}
      {#if page?.older}
        <Button
          aria-disabled={busy}
          onclick={() => busy || load(page!.older!, false, true)}
        >
          {words.olderEmailDomains}
        </Button>
      {/if}
    </div>
  {/if}
  {#if loadFailure}
    <p class="error" role="alert">
      {loadFailure instanceof Failure ? say(loadFailure) : words.locked}
    </p>
    <div>
      <Button aria-disabled={busy} onclick={() => busy || load(attempted)}>
        {shell().retry}
      </Button>
    </div>
  {/if}
  <form
    onsubmit={(event) => {
      event.preventDefault();
      void save();
    }}
  >
    <Field
      label={words.emailDomain}
      error={invalid ? words.invalidEmailDomain : undefined}
    >
      {#snippet control(attributes)}
        <input
          {...attributes}
          bind:this={input}
          bind:value={draft}
          oninput={() => (invalid = false)}
          autocapitalize="none"
          spellcheck="false"
          required
          maxlength="253"
        />
      {/snippet}
    </Field>
    <div>
      <Button type="submit" aria-disabled={busy}>
        {words.blockEmailDomain}
      </Button>
    </div>
  </form>
  {#if saveFailure}<p class="error" role="alert">
      {say(saveFailure, !!draft)}
    </p>{/if}
</div>

{#if removing}
  {const block = $derived(removing)}
  <Ask
    title={words.removeEmailDomainTitle(block.domain)}
    text={words.removeEmailDomainText}
    yes={words.removeEmailBlock}
    onyes={() => void save(block)}
    onclose={() => (removing = undefined)}
  />
{/if}

<style>
  .blocks,
  form,
  ul {
    display: grid;
    gap: var(--space-3);
    max-inline-size: 36rem;
  }

  p {
    color: var(--quiet);
  }

  .pages,
  li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-3);
  }

  li {
    justify-content: space-between;
    padding-block: var(--space-2);
    border-block-end: 1px solid var(--rule);
  }

  bdi {
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }

  .error {
    color: var(--clay);
  }
</style>

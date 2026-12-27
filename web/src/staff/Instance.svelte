<script lang="ts">
  import { tick } from "svelte";
  import { Failure, isFailure } from "../api/failure.ts";
  import type { Desk } from "../api/staff.ts";
  import Ask from "../parts/Ask.svelte";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { staff } from "../words/staff.ts";
  import { exact } from "../words/time.ts";
  import EmailDomainBlocks from "./EmailDomainBlocks.svelte";
  import { Instance } from "./instance.svelte.ts";
  import Rules from "./Rules.svelte";
  import Texts from "./Texts.svelte";

  /** What the instance says about itself, its rules and who can join */
  let { desk }: { desk: Desk } = $props();
  const { signal } = getPlace();
  // svelte-ignore state_referenced_locally
  const instance = new Instance(desk);
  const words = $derived(staff());
  const page = $derived(instance.page);

  let failure = $state.raw<Failure>();
  /** Nothing is on screen before somebody has repeated the login. */
  let locked = $state(false);
  let body = $state<HTMLElement>();

  async function load(quiet: boolean) {
    failure = undefined;
    try {
      await instance.load({ signal, quiet });
    } catch (error) {
      if (signal.aborted) return;
      if (error instanceof Failure) failure = error;
      else if (error instanceof DOMException) locked = true;
      else throw error;
      return;
    }
    if (!locked) return;
    // The button that had the focus is gone.
    locked = false;
    await tick();
    body?.focus();
  }
  void load(true);

  /** Why something failed, in the words of the workspace */
  const say = (error: Failure, draft = false) =>
    isFailure(error, "denied")
      ? words.denied
      : explain(error, preferences.language, { draft });

  const last = $derived.by(() => {
    if (!page?.updated_at) return words.never;
    const date = exact(page.updated_at, preferences.language);
    return words.last(date, page.updated_by?.acct);
  });

  let asking = $state(false);
  let trouble = $state.raw<Failure>();
  async function turn(open: boolean) {
    trouble = undefined;
    notices.close();
    try {
      await instance.open(open);
    } catch (error) {
      if (error instanceof DOMException) return;
      if (!(error instanceof Failure)) throw error;
      if (signal.aborted) notices.show(say(error));
      trouble = error;
      return;
    }
    notices.show(open ? words.opened : words.closed);
  }
  const stuck = $derived(!page?.registrations && !page?.mail_delivery);
</script>

{#if page}
  <div class="page" bind:this={body} tabindex="-1">
    <p class="last">{last}</p>
    <Texts {instance} {say} />
    <Rules {instance} {say} />
    <section>
      <h2>{words.signUp}</h2>
      {#if stuck}
        <p>{words.isClosed}</p>
        <p class="warning">{words.noMail}</p>
      {:else if !page.registrations}
        <p>{words.isClosed}</p>
      {:else if page.mail_delivery}
        <p>{words.isOpen}</p>
      {:else}
        <p class="warning">{words.openWithoutMail}</p>
      {/if}
      {#if trouble}<p class="error" role="alert">{say(trouble)}</p>{/if}
      <div>
        <Button
          aria-disabled={stuck || instance.busy}
          onclick={() => stuck || instance.busy || (asking = true)}
        >
          {page.registrations ? words.closeSignUp : words.openSignUp}
        </Button>
      </div>
      <EmailDomainBlocks {desk} {say} />
    </section>
  </div>
  {#if asking}
    {const open = $derived(!page.registrations)}
    <Ask
      title={open ? words.openTitle : words.closeTitle}
      text={open ? words.openText : words.closeText}
      yes={open ? words.openSignUp : words.closeSignUp}
      onyes={() => void turn(open)}
      onclose={() => (asking = false)}
    />
  {/if}
{:else if failure}
  <Empty text={say(failure)}>
    <Button onclick={() => load(true)}>{shell().retry}</Button>
  </Empty>
{:else if locked}
  <Empty text={words.locked}>
    <Button main onclick={() => load(false)}>{words.confirm}</Button>
  </Empty>
{:else}
  <Loading />
{/if}

<style>
  .page {
    container-type: inline-size;
    max-inline-size: 72rem;
    padding-block: var(--space-4);
  }

  .page:focus {
    outline: none;
  }

  section {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
    padding-block: var(--space-6);
    border-block-start: 1px solid var(--rule);
  }

  h2 {
    font-size: var(--text-title);
    line-height: 1.3;
  }

  p {
    max-inline-size: var(--measure);
    color: var(--quiet);
  }

  .last {
    padding-block-end: var(--space-4);
    font-size: var(--text-hint);
    overflow-wrap: anywhere;
  }

  .warning {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
    color: var(--ink);
  }

  .error {
    color: var(--clay);
  }
</style>

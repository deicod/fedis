<script lang="ts" module>
  /** Signing in begins every page anew, this one as well. */
  let recovered = false;
</script>

<script lang="ts">
  import { tick } from "svelte";
  import { creates } from "../api/access.ts";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { signOut } from "../shell/acting.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { access } from "../words/access.ts";
  import { recovering } from "../words/recovering.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { Attempt } from "./attempt.svelte.ts";
  import { RECOVER, Recovery } from "./recovery.svelte.ts";
  import SignIn from "./SignIn.svelte";

  const ACCESS = "/settings/access";
  const api = getApi();
  const place = getPlace();
  const words = $derived(recovering());

  /** New recovery codes come next. */
  const finished = api.session !== undefined && recovered;
  if (finished) {
    recovered = false;
    location.replace(ACCESS);
  }

  const recovery = new Recovery();
  const step = $derived(recovery.step);
  let email = $state("");
  // They exist only here and no longer than Fedis needs them.
  let link = $state("");
  let code = $state("");
  /** Whether this page has asked for the email */
  let sent = $state(false);
  let page: HTMLElement | undefined;
  const attempt = new Attempt(() => page);

  /** Every step begins at its first empty field, at its text or at its beginning. */
  async function moved() {
    await tick();
    const fields = page?.querySelectorAll("input") ?? [];
    const start =
      [...fields].find(({ value }) => !value) ??
      page?.querySelector<HTMLElement>("[tabindex], input");
    start?.focus();
  }

  async function run(...[work, texts]: Parameters<Attempt["run"]>) {
    const before = recovery.step;
    await attempt.run(work, texts);
    if (!place.signal.aborted && recovery.step !== before) await moved();
  }

  const steps = {
    ask: () =>
      run(
        async (options) => {
          await recovery.ask(email, options);
          sent = true;
        },
        { denied: words.notAsked },
      ),
    prove: () =>
      run(
        async (options) => {
          await recovery.prove(email, link, code, options);
          link = code = "";
        },
        { denied: words.wrong },
      ),
    create: () =>
      run((options) => recovery.create(options), {
        get denied() {
          return recovery.step === "ask" ? words.over : words.notCreated;
        },
        cancelled: words.noneCreated,
      }),
    use: () =>
      run(
        async (options) => {
          await recovery.use(options);
          recovered = true;
        },
        { denied: words.notUsed, cancelled: words.noneUsed },
      ),
  };

  const cancel = () =>
    run((options) => recovery.cancel(options), { denied: words.over });

  function change(next: "ask" | "prove") {
    if (attempt.running) return;
    attempt.problem = undefined;
    link = code = "";
    sent = false;
    recovery.step = next;
    void moved();
  }
</script>

<Title text={words.title} />
<div class="page" bind:this={page}>
  {#if finished}
    <Loading />
  {:else if api.session}
    <p>{words.signedIn} <a href={ACCESS}>{access().title}</a></p>
    <p>{words.stuck}</p>
    <div>
      <Button onclick={() => signOut(api, RECOVER)}>{words.signOut}</Button>
    </div>
  {:else if step === "done"}
    <p tabindex="-1">{words.done}</p>
    <SignIn recovered />
  {:else if !creates}
    <p>{access().oldBrowser}</p>
  {:else}
    <form
      aria-label={words.title}
      onsubmit={(event) => {
        event.preventDefault();
        void steps[step]();
      }}
    >
      {#if recovery.unsure}
        <p class="note">{words.unsure} <a href="/">{shell().signIn}</a></p>
      {/if}
      {#if step === "ask" || step === "prove"}
        {#if step === "ask"}
          <p>{words.needs}</p>
        {:else if sent}
          <p role="status">{words.sent}</p>
        {/if}
        <Field label={signingIn().email}>
          {#snippet control(attributes)}
            <input
              {...attributes}
              type="email"
              autocomplete="email"
              maxlength="254"
              required
              bind:value={email}
            />
          {/snippet}
        </Field>
      {/if}
      {#if step === "prove"}
        <Field label={words.link}>
          {#snippet control(attributes)}
            <input
              {...attributes}
              autocomplete="one-time-code"
              autocapitalize="none"
              spellcheck="false"
              required
              bind:value={link}
            />
          {/snippet}
        </Field>
        <Field label={words.code} hint={words.codeHint}>
          {#snippet control(attributes)}
            <input
              {...attributes}
              autocomplete="off"
              autocapitalize="none"
              spellcheck="false"
              required
              bind:value={code}
            />
          {/snippet}
        </Field>
      {:else if step === "create"}
        <p tabindex="-1">{words.right}</p>
      {:else if step === "use"}
        <div class="note" tabindex="-1">
          <p>{words.ready}</p>
          <ul>
            {#each words.ends as end (end)}<li>{end}</li>{/each}
          </ul>
          <p>{words.stays}</p>
        </div>
      {/if}
      {#if attempt.problem}
        <p class="problem" role="alert">{attempt.problem.text}</p>
      {/if}

      <div class="buttons">
        <Button main type="submit">
          {step === "ask"
            ? words.ask
            : step === "prove"
              ? signingIn().next
              : step === "create"
                ? access().create
                : words.use}
        </Button>
        <!-- Only one request at a time decides what comes next. -->
        {#if step === "ask"}
          <Button
            aria-disabled={attempt.running}
            onclick={() => change("prove")}
          >
            {words.have}
          </Button>
        {:else if step === "prove"}
          <Button aria-disabled={attempt.running} onclick={() => change("ask")}>
            {words.another}
          </Button>
        {:else}
          <Button aria-disabled={attempt.running} onclick={cancel}>
            {words.cancel}
          </Button>
        {/if}
      </div>
      {#if attempt.running}<Loading />{/if}
    </form>
  {/if}
</div>

<style>
  .page {
    margin-block-start: var(--space-4);
  }

  .page,
  form {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
  }

  form {
    max-inline-size: 26rem;
  }

  p {
    max-width: var(--measure);
  }

  .note {
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
  }

  ul {
    margin-block: var(--space-2);
    padding-inline-start: var(--space-6);
  }

  .buttons {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  .problem {
    color: var(--clay);
  }
</style>

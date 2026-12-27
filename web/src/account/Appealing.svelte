<script lang="ts">
  import { onMount, tick } from "svelte";
  import { isFailure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getPlace } from "../shell/places.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { appealing as texts } from "../words/appealing.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { Appealing } from "./appealing.svelte.ts";
  import { Attempt } from "./attempt.svelte.ts";
  import Decision from "./Decision.svelte";

  /** Look for an answer this often while somebody can see the page. */
  const PERIOD = 30_000;

  const place = getPlace();
  const words = $derived(texts());
  const appealing = new Appealing();
  const step = $derived(appealing.step);
  let email = $state("");
  let code = $state("");
  /** Whether this page has asked for the email */
  let sent = $state(false);
  let page: HTMLElement | undefined;
  const attempt = new Attempt(() => page);

  /** Every step begins at its first empty field or at its text. */
  async function moved() {
    await tick();
    const fields = [
      ...(page?.querySelectorAll<HTMLInputElement>("form.code input") ?? []),
    ];
    const start =
      fields.find(({ value }) => !value) ??
      fields[0] ??
      page?.querySelector<HTMLElement>("[tabindex]");
    start?.focus();
  }

  const ask = () =>
    attempt.run(
      async (options) => {
        await appealing.ask(email, options);
        sent = true;
        code = "";
        await moved();
      },
      { denied: words.notAsked, refused: words.notAsked },
    );

  const prove = () =>
    attempt.run(
      async (options) => {
        await appealing.prove(code, options);
        code = "";
        await moved();
      },
      { denied: words.wrong, missing: words.wrong },
    );

  function change(next: "ask" | "prove") {
    attempt.cancel();
    sent = false;
    code = "";
    appealing.start(next);
    void moved();
  }

  /** The page stays as it is without an answer. The next look comes soon. */
  async function look() {
    if (document.hidden || step !== "read" || appealing.expired) return;
    const active = document.activeElement;
    const decision = active?.closest("article");
    try {
      await appealing.refresh({ signal: place.signal });
      await tick();
      if (
        decision &&
        active &&
        !active.isConnected &&
        document.activeElement === document.body
      ) {
        const status = decision.querySelector<HTMLElement>('[role="status"]');
        if (status?.isConnected) status.focus();
        else await moved();
      }
    } catch (error) {
      if (isFailure(error, "missing") && active && !place.signal.aborted) {
        await tick();
        if (!active.isConnected && document.activeElement === document.body)
          page?.querySelector<HTMLElement>(".note button")?.focus();
      }
    }
  }
  onMount(() => {
    const timer = setInterval(look, PERIOD);
    return () => clearInterval(timer);
  });

  let loading = $state(false);
  async function older() {
    if (loading) return;
    loading = true;
    const known = appealing.notices.length;
    try {
      await appealing.older({ signal: place.signal });
      await tick();
      page?.querySelectorAll<HTMLElement>("h3")[known]?.focus();
    } catch (error) {
      if (!isFailure(error, "missing")) notices.fail(error);
    }
    loading = false;
  }

  function lost(reason: string) {
    notices.show(reason);
    void moved();
  }
</script>

<svelte:document onvisibilitychange={look} />

<Title text={words.title} />
<div class="page" bind:this={page}>
  {#if step === "read"}
    {#if appealing.expired}
      <div class="note">
        <p role="status">
          {words.expired}
          {#if appealing.drafts.size}{words.copyDraft}{/if}
        </p>
        <Button main onclick={() => change("ask")}>{words.another}</Button>
      </div>
    {/if}
    <h2 tabindex="-1">{words.list}</h2>
    {#each appealing.notices as notice (notice.id)}
      <Decision {appealing} {notice} onlost={lost} />
    {:else}
      <Empty text={words.none} />
    {/each}
    {#if appealing.more && !appealing.expired}
      <div>
        <Button aria-disabled={loading} onclick={older}>{words.older}</Button>
      </div>
    {/if}
    {#if loading}<Loading />{/if}
  {:else}
    <form
      class="code"
      aria-label={words.title}
      onsubmit={(event) => {
        event.preventDefault();
        void (step === "ask" ? ask() : prove());
      }}
    >
      {#if step === "ask"}
        <p>{words.about}</p>
        <Field label={signingIn().email} error={attempt.refused}>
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
      {:else}
        {#if sent}<p role="status">{words.sent}</p>{/if}
        <Field label={words.code}>
          {#snippet control(attributes)}
            <input
              {...attributes}
              autocomplete="one-time-code"
              autocapitalize="none"
              spellcheck="false"
              required
              bind:value={code}
            />
          {/snippet}
        </Field>
      {/if}
      {#if attempt.problem && !attempt.refused}
        <p class="problem" role="alert">{attempt.problem.text}</p>
      {/if}
      <div class="buttons">
        <Button main type="submit" aria-disabled={attempt.running}>
          {step === "ask" ? words.ask : signingIn().next}
        </Button>
        <!-- Only one request at a time decides what comes next. -->
        <Button
          aria-disabled={attempt.running}
          onclick={() =>
            attempt.running || change(step === "ask" ? "prove" : "ask")}
        >
          {step === "ask" ? words.have : words.another}
        </Button>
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
  form,
  .note {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
  }

  form {
    max-inline-size: 26rem;
  }

  h2 {
    font-size: inherit;
  }

  p {
    max-inline-size: var(--measure);
  }

  .note {
    justify-items: start;
    padding-inline-start: var(--space-3);
    border-inline-start: 3px solid var(--resin);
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

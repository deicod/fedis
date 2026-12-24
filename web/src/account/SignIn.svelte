<script lang="ts">
  import { onMount, tick } from "svelte";
  import { Failure, isFailure } from "../api/failure.ts";
  import * as signIn from "../api/signing-in.ts";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { enter } from "../shell/acting.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";

  type Step = "passkey" | "password" | "second";

  const api = getApi();
  const { signal: left } = getPlace();
  // Older browsers cannot read the server's options.
  const keys =
    typeof PublicKeyCredential === "function" &&
    "parseRequestOptionsFromJSON" in PublicKeyCredential;

  let step = $state<Step>(keys ? "passkey" : "password");
  let email = $state("");
  let password = $state("");
  let code = $state("");
  let form: HTMLFormElement;
  let running = $state.raw<AbortController>();
  /** A refused value belongs to its field, everything else to the form. */
  let problem = $state.raw<{ text: string; refused: boolean }>();
  const words = $derived(signingIn());
  const refused = $derived(problem?.refused ? problem.text : undefined);

  const focus = () => form.querySelector<HTMLElement>("input, button")?.focus();
  // A page begins with its title. In a dialog nothing else matters.
  onMount(() => {
    if (form.closest("dialog")) focus();
  });

  async function show(next: Step) {
    problem = undefined;
    password = code = "";
    step = next;
    await tick();
    focus();
  }

  function change(next: Step) {
    running?.abort();
    void show(next);
  }

  /** Take one step at a time and say what went wrong. */
  async function attempt(
    work: (options: { signal: AbortSignal }) => Promise<void>,
    texts: { denied: string; cancelled?: string; refused?: boolean },
  ) {
    if (running) return;
    const mine = (running = new AbortController());
    const signal = AbortSignal.any([left, mine.signal]);
    problem = undefined;
    try {
      await work({ signal });
    } catch (error) {
      // The person left, chose another way or signed out in another tab.
      if (signal.aborted || (error as Error).name === "AbortError") return;
      const denied = isFailure(error, "denied");
      if (denied) {
        problem = { text: texts.denied, refused: texts.refused ?? false };
      } else if (error instanceof Failure) {
        const text = explain(error, preferences.language);
        problem = { text, refused: false };
      } else if (error instanceof DOMException && texts.cancelled) {
        problem = { text: texts.cancelled, refused: false };
      } else {
        throw error;
      }
      await tick();
      form.querySelector<HTMLInputElement>("[aria-invalid]")?.select();
    } finally {
      if (running === mine) running = undefined;
    }
  }

  const usePasskey = () =>
    attempt(
      async (options) => {
        await signIn.begin(options);
        await prove(await signIn.passkey(options), options);
        await stay(options);
      },
      { denied: words.wrongPasskey, cancelled: words.noPasskey },
    );

  const checkPassword = () =>
    attempt(
      async (options) => {
        await signIn.begin(options);
        await signIn.password(email, password, options);
        await show("second");
      },
      { denied: words.wrongPassword, refused: true },
    );

  const useCode = () =>
    attempt(
      async (options) => {
        // The answer to the last attempt may have been lost.
        if (!(await signIn.complete(options))) {
          await signIn.code(code.replace(/\s/g, ""), options);
        }
        await stay(options);
      },
      { denied: words.wrongCode, refused: true },
    );

  const useKey = () =>
    attempt(
      async (options) => {
        if (!(await signIn.complete(options))) {
          await prove(await signIn.securityKey(options), options);
        }
        await stay(options);
      },
      { denied: words.wrongKey, cancelled: words.noKey },
    );

  async function prove(
    { publicKey }: signIn.Challenge,
    options: { signal: AbortSignal },
  ) {
    const credential = await navigator.credentials.get({
      publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey),
      ...options,
    });
    await signIn.finish(
      (
        credential as PublicKeyCredential
      ).toJSON() as AuthenticationResponseJSON,
      options,
    );
  }

  /** The page behind the sign-in takes the place of this one. */
  async function stay(options: { signal: AbortSignal }) {
    await signIn.remember(options);
    await enter(api, true);
  }

  const submit = {
    passkey: usePasskey,
    password: checkPassword,
    second: useCode,
  };
</script>

<form
  bind:this={form}
  aria-label={shell().signIn}
  onsubmit={(event) => {
    event.preventDefault();
    void submit[step]();
  }}
>
  {#if step === "password"}
    <Field label={words.email}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          type="email"
          autocomplete="username"
          maxlength="254"
          required
          bind:value={email}
        />
      {/snippet}
    </Field>
    <Field label={words.password} error={refused}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          type="password"
          autocomplete="current-password"
          required
          bind:value={password}
        />
      {/snippet}
    </Field>
  {:else if step === "second"}
    <p>{words.second}</p>
    <Field label={words.code} hint={words.codeHint} error={refused}>
      {#snippet control(attributes)}
        <input
          {...attributes}
          inputmode="numeric"
          autocomplete="one-time-code"
          required
          bind:value={code}
        />
      {/snippet}
    </Field>
  {/if}
  {#if problem && !problem.refused}
    <p class="problem" role="alert">{problem.text}</p>
  {/if}

  <div>
    <Button main type="submit">
      {step === "passkey"
        ? words.usePasskey
        : step === "password"
          ? words.next
          : shell().signIn}
    </Button>
    {#if step === "passkey"}
      <Button onclick={() => change("password")}>
        {words.passwordInstead}
      </Button>
    {:else if step === "second"}
      {#if keys}
        <Button onclick={useKey}>{words.keyInstead}</Button>
      {/if}
      <Button onclick={() => change("password")}>{words.back}</Button>
    {:else if keys}
      <Button onclick={() => change("passkey")}>{words.passkeyInstead}</Button>
    {/if}
  </div>
  {#if running}<Loading />{/if}
</form>

<style>
  form {
    display: grid;
    gap: var(--space-4);
    max-inline-size: 26rem;
  }

  div {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }

  .problem {
    color: var(--clay);
  }
</style>

<script lang="ts" module>
  /** Repeat a login instead of beginning one. The page stays as it is. */
  export interface Repeated {
    email: string;
    /** Nothing but a passkey counts. */
    passkey: boolean;
    /** What to say if `done` returns false */
    stranger?: string | undefined;
    /** Runs after the login. False if it belongs to somebody else. */
    done: (options: { signal: AbortSignal }) => Promise<boolean>;
  }
</script>

<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import * as signIn from "../api/signing-in.ts";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { enter } from "../shell/acting.ts";
  import { APPEAL } from "../shell/entries.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import { Attempt } from "./attempt.svelte.ts";
  import { RECOVER } from "./recovery.svelte.ts";

  type Step = "passkey" | "password" | "second";

  interface Props {
    repeated?: Repeated;
    /** Nothing but the new passkey is left. */
    recovered?: boolean;
  }
  let { repeated, recovered = false }: Props = $props();
  const api = getApi();
  const keys = signIn.passkeys;

  let step = $state<Step>(keys ? "passkey" : "password");
  let email = $state(untrack(() => repeated?.email ?? ""));
  let password = $state("");
  let code = $state("");
  let form: HTMLFormElement | undefined;
  const attempt = new Attempt(() => form);
  const { problem, refused } = $derived(attempt);
  const words = $derived(signingIn());
  let failed = $state(false);
  $effect(() => {
    if (problem) failed = true;
  });
  /** The session whose password was right */
  let started = "";

  const focus = () =>
    form?.querySelector<HTMLElement>("input, button")?.focus();
  // A page begins with its title. In a dialog nothing else matters.
  onMount(async () => {
    // It may open together with its dialog, which takes the focus first.
    await tick();
    if (form?.closest("dialog")) focus();
  });

  async function show(next: Step) {
    attempt.problem = undefined;
    password = code = "";
    step = next;
    await tick();
    focus();
  }

  function change(next: Step) {
    attempt.cancel();
    void show(next);
  }

  /** Nobody else can sign in as long as a login is open. */
  const begin = async (options: { signal: AbortSignal }) => {
    if (!repeated) await signIn.begin(options);
  };

  const usePasskey = () =>
    attempt.run(
      async (options) => {
        await begin(options);
        const challenge = await signIn.passkey(options);
        await signIn.finish(await signIn.prove(challenge, options), options);
        await stay(options);
      },
      { denied: words.wrongPasskey, cancelled: words.noPasskey },
    );

  const checkPassword = () =>
    attempt.run(
      async (options) => {
        await begin(options);
        started = (await signIn.session(options)).token;
        await signIn.password(email, password, { ...options, token: started });
        await show("second");
      },
      { denied: words.wrongPassword, field: true },
    );

  const useCode = () =>
    attempt.run(
      async (options) => {
        // The answer to the last attempt may have been lost.
        if (!(await signIn.renewed(started, options))) {
          await signIn.code(code.replace(/\s/g, ""), options);
        }
        await stay(options);
      },
      { denied: words.wrongCode, field: true },
    );

  const useKey = () =>
    attempt.run(
      async (options) => {
        if (!(await signIn.renewed(started, options))) {
          const challenge = await signIn.securityKey(options);
          await signIn.finish(await signIn.prove(challenge, options), options);
        }
        await stay(options);
      },
      { denied: words.wrongKey, cancelled: words.noKey },
    );

  /** The page behind the sign-in takes the place of this one. */
  async function stay(options: { signal: AbortSignal }) {
    if (!repeated) {
      await signIn.remember(options);
      await enter(api, true);
    } else if (!(await repeated.done(options))) {
      await show(step === "second" ? "password" : step);
      attempt.problem = {
        text: repeated.stranger ?? words.stranger,
        field: false,
      };
    }
  }

  const submit = {
    passkey: usePasskey,
    password: checkPassword,
    second: useCode,
  };
</script>

<form
  bind:this={form}
  aria-label={repeated ? words.repeat : shell().signIn}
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
  {#if problem && !problem.field}
    <p class="problem" role="alert">{problem.text}</p>
  {/if}

  <div>
    <Button main type="submit">
      {step === "passkey"
        ? repeated
          ? words.repeatPasskey
          : words.usePasskey
        : step === "password"
          ? words.next
          : repeated
            ? words.confirm
            : shell().signIn}
    </Button>
    {#if repeated?.passkey || recovered}
      <!-- There is no other way. -->
    {:else if step === "passkey"}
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
  {#if attempt.running}<Loading />{/if}
  {#if !recovered}<p><a href={RECOVER}>{words.lost}</a></p>{/if}
  <!-- The same after every failure, so it tells nothing about the login. -->
  {#if failed}<p><a href={APPEAL}>{words.decided}</a></p>{/if}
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

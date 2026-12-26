<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import type { Enrollment } from "../api/access.ts";
  import { isFailure } from "../api/failure.ts";
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { access as words } from "../words/access.ts";
  import type { Access } from "./access.svelte.ts";
  import { Attempt } from "./attempt.svelte.ts";
  import Copy from "./Copy.svelte";

  /**
   * A password and its second step. Everything typed or shown here exists only
   * as long as the dialog is open.
   */
  let { access, onclose }: { access: Access; onclose: () => void } = $props();
  const {
    password: changing,
    full,
    email,
  } = untrack(() => ({
    ...access.listed!,
    full: access.full,
  }));

  let password = $state("");
  let shown = $state(false);
  let enrollment = $state.raw<Enrollment>();
  /** The security key comes next. */
  let touching = $state(false);
  let code = $state("");
  let name = $state("");
  let form: HTMLFormElement | undefined;
  const attempt = new Attempt(() => form);

  async function show(step: { enrollment?: Enrollment; touching?: boolean }) {
    enrollment = step.enrollment;
    touching = step.touching ?? false;
    code = "";
    await tick();
    form?.querySelector<HTMLElement>("input:not([hidden])")?.focus();
  }
  onMount(() => void show({}));

  function back() {
    attempt.cancel();
    void show({});
  }

  const prepare = (app: boolean) =>
    attempt.run(
      async (options) => {
        await access.stage(password, options);
        lost = false;
        await show(
          app
            ? { enrollment: await access.enroll(options) }
            : { touching: true },
        );
      },
      { denied: words().late, refused: words().unfit },
    );

  /** The last answer did not arrive. Fedis may have accepted the step. */
  let lost = false;

  /** Without its second step the password is not there. Begin again with it. */
  async function finish(
    step: (options: { signal: AbortSignal }) => Promise<void>,
    done: string,
  ) {
    const finished = await attempt.run(
      (options) =>
        step(options).catch(async (error: unknown) => {
          if (isFailure(error, "denied")) await show({});
          // The next step tells why it is refused.
          else lost = isFailure(error, "unreachable");
          throw error;
        }),
      {
        denied: lost ? words().unsure : words().late,
        refused: words().wrongCode,
        cancelled: words().noKey,
      },
    );
    if (!finished) return;
    form!.closest("dialog")!.close();
    notices.show(done);
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    if (enrollment) {
      const digits = code.replace(/\s/g, "");
      void finish((o) => access.confirm(digits, o), words().passwordSet);
    } else if (touching) {
      void finish((o) => access.addSecurityKey(name, o), words().keySet);
    } else {
      const { submitter } = event;
      void prepare((submitter as HTMLButtonElement | null)?.value !== "key");
    }
  }

  /** The dark modules of each row as one path */
  const path = $derived(
    enrollment?.qr
      .flatMap((row, y) =>
        [...row.matchAll(/1+/g)].map(
          ({ 0: run, index }) =>
            `M${index} ${y}h${run.length}v1h-${run.length}z`,
        ),
      )
      .join(""),
  );
</script>

<Dialog
  title={changing ? words().changePassword : words().setPassword}
  {onclose}
>
  <form bind:this={form} onsubmit={submit}>
    {#if enrollment}
      <p>{words().scan}</p>
      <svg
        role="img"
        aria-label={words().qr}
        viewBox="-4 -4 {enrollment.qr.length + 8} {enrollment.qr.length + 8}"
        shape-rendering="crispEdges"
      >
        <path d={path} />
      </svg>
      <div>
        <p>
          {words().secret}
          <code>{enrollment.secret.match(/.{1,4}/g)?.join(" ")}</code>
        </p>
        <Copy text={enrollment.secret} />
      </div>
      <Field
        label={words().code}
        hint={words().codeHint}
        error={attempt.refused}
      >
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
    {:else if touching}
      <p>{words().touch}</p>
      <Field label={words().name} hint={words().nameHint}>
        {#snippet control(attributes)}
          <input
            {...attributes}
            maxlength="50"
            autocomplete="off"
            bind:value={name}
          />
        {/snippet}
      </Field>
    {:else}
      <p>{changing ? words().changeText : words().setText}</p>
      <!-- Password managers store the password together with this. -->
      <input
        type="email"
        autocomplete="username"
        value={email}
        readonly
        hidden
      />
      <Field
        label={words().newPassword}
        hint={words().passwordHint}
        error={attempt.refused}
      >
        {#snippet control(attributes)}
          <input
            {...attributes}
            type={shown ? "text" : "password"}
            autocomplete="new-password"
            autocapitalize="none"
            spellcheck="false"
            minlength="15"
            required
            bind:value={password}
          />
        {/snippet}
      </Field>
      <Field label={words().showPassword}>
        {#snippet control(attributes)}
          <input {...attributes} type="checkbox" bind:checked={shown} />
        {/snippet}
      </Field>
    {/if}
    {#if attempt.problem && !attempt.problem.field}
      <p class="problem" role="alert">{attempt.problem.text}</p>
    {/if}
    <div>
      {#if enrollment || touching}
        <Button main type="submit">
          {enrollment ? words().confirm : words().addKey}
        </Button>
        <Button onclick={back}>{words().back}</Button>
      {:else}
        <Button main type="submit" value="app">{words().withApp}</Button>
        {#if !full}
          <Button type="submit" value="key">{words().withKey}</Button>
        {/if}
      {/if}
    </div>
    {#if attempt.running}<Loading />{/if}
  </form>
</Dialog>

<style>
  form {
    display: grid;
    gap: var(--space-4);
  }

  div {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-3);
  }

  /* Cameras expect dark modules on a light ground, whatever the scheme is. */
  svg {
    justify-self: center;
    inline-size: min(14rem, 100%);
    background: #ffffff;
    border-radius: var(--round-control);
    fill: #000000;
    forced-color-adjust: none;
  }

  code {
    display: block;
    font-size: var(--text-body);
    user-select: all;
  }

  .problem {
    color: var(--clay);
  }
</style>

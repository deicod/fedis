<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Field from "../parts/Field.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { access as words } from "../words/access.ts";
  import { Attempt } from "./attempt.svelte.ts";

  /** Names a key, either a new passkey or one that is already there. */
  interface Props {
    title: string;
    text?: string;
    name?: string;
    button: string;
    /** What to say once it is done */
    done: string;
    /** What to say if Fedis or the browser refuses */
    denied: string;
    cancelled?: string;
    missing?: string;
    work: (name: string, options: { signal: AbortSignal }) => Promise<void>;
    onclose: () => void;
  }
  let props: Props = $props();
  let name = $state(untrack(() => props.name ?? ""));
  let form: HTMLFormElement | undefined;
  const attempt = new Attempt(() => form);
  onMount(async () => {
    await tick();
    form?.querySelector("input")?.focus();
  });

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const { denied, cancelled = denied, missing = denied, done, work } = props;
    if (
      !(await attempt.run((o) => work(name, o), { denied, cancelled, missing }))
    )
      return;
    form!.closest("dialog")!.close();
    notices.show(done);
  }
</script>

<Dialog title={props.title} onclose={props.onclose}>
  <form bind:this={form} onsubmit={submit}>
    {#if props.text}<p>{props.text}</p>{/if}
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
    {#if attempt.problem}
      <p class="problem" role="alert">{attempt.problem.text}</p>
    {/if}
    <div><Button main type="submit">{props.button}</Button></div>
    {#if attempt.running}<Loading />{/if}
  </form>
</Dialog>

<style>
  form {
    display: grid;
    gap: var(--space-4);
  }

  .problem {
    color: var(--clay);
  }
</style>

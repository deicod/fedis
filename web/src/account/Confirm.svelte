<script lang="ts">
  import { untrack } from "svelte";
  import Dialog from "../parts/Dialog.svelte";
  import { access as words } from "../words/access.ts";
  import { signingIn } from "../words/signing-in.ts";
  import type { Access } from "./access.svelte.ts";
  import SignIn from "./SignIn.svelte";

  /** Repeats the login for a change that needs a fresh one. */
  interface Props {
    access: Access;
    /** Nothing but a passkey counts. */
    passkey: boolean;
    onclose: (confirmed: boolean) => void;
  }
  let { access, passkey, onclose }: Props = $props();
  let confirmed = false;
  let body: HTMLElement;

  const repeated = untrack(() => ({
    email: access.listed?.email ?? "",
    passkey,
    async done(options: { signal: AbortSignal }) {
      confirmed = await access.read(options);
      // Closing it properly returns the focus.
      if (confirmed) body.closest("dialog")!.close();
      return confirmed;
    },
  }));
</script>

<Dialog title={signingIn().repeat} onclose={() => onclose(confirmed)}>
  <div bind:this={body}>
    <p>{passkey ? words().whyPasskey : words().whyFresh}</p>
    <SignIn {repeated} />
  </div>
</Dialog>

<style>
  div {
    display: grid;
    gap: var(--space-4);
  }
</style>

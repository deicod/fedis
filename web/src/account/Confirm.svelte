<script lang="ts">
  import { untrack } from "svelte";
  import Dialog from "../parts/Dialog.svelte";
  import type { Options } from "../api/connection.svelte.ts";
  import { access as words } from "../words/access.ts";
  import { signingIn } from "../words/signing-in.ts";
  import SignIn from "./SignIn.svelte";

  /** Repeats the login for a change that needs a fresh one. */
  interface Props {
    access: {
      /** Whose login it was before */
      readonly listed?: { email: string } | undefined;
      /** Use the login. False if it does not fit. */
      read: (options: Options) => Promise<boolean>;
    };
    /** Nothing but a passkey counts. */
    passkey?: boolean;
    /** What the login is for */
    why?: string | undefined;
    /** What is wrong with a login that does not fit */
    stranger?: string | undefined;
    onclose: (confirmed: boolean) => void;
  }
  let { access, passkey = false, why, stranger, onclose }: Props = $props();
  let confirmed = false;
  let body: HTMLElement;

  const repeated = untrack(() => ({
    email: access.listed?.email ?? "",
    passkey,
    stranger,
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
    <p>{why ?? (passkey ? words().whyPasskey : words().whyFresh)}</p>
    <SignIn {repeated} />
  </div>
</Dialog>

<style>
  div {
    display: grid;
    gap: var(--space-4);
  }
</style>

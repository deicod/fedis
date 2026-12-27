<script lang="ts">
  import { tick } from "svelte";
  import type { Instance } from "../api/entities.ts";
  import { Failure } from "../api/failure.ts";
  import {
    instance,
    introduction,
    type Long,
    privacyPolicy,
  } from "../api/reading.ts";
  import Button from "../parts/Button.svelte";
  import Empty from "../parts/Empty.svelte";
  import Loading from "../parts/Loading.svelte";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { about as words } from "../words/about.ts";
  import { explain } from "../words/failures.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import Introduction from "./Introduction.svelte";

  /** Everybody can read this, with or without an account. */
  const api = getApi();
  const { signal } = getPlace();
  let shown = $state.raw<{ server: Instance; text: Long; policy: Long }>();
  let failure = $state.raw<Failure>();

  async function load() {
    failure = undefined;
    try {
      const [server, text, policy] = await Promise.all([
        instance(api, { signal }),
        introduction(api, { signal }),
        privacyPolicy(api, { signal }),
      ]);
      shown = { server, text, policy };
    } catch (error) {
      if (signal.aborted) return;
      if (!(error instanceof Failure)) throw error;
      failure = error;
      return;
    }
    // The browser looked for this part before it was there.
    await tick();
    if (location.hash) {
      document.getElementById(location.hash.slice(1))?.focus();
    }
  }
  void load();
</script>

<Title text={words().title} />
{#if shown}
  {const { server, text, policy } = $derived(shown)}
  <div>
    <p class="name"><bdi>{server.title}</bdi></p>
    {#if server.title !== server.domain}<p>{server.domain}</p>{/if}
    <Introduction
      description={server.description}
      email={server.contact.email}
      contact={server.contact.account?.acct ?? ""}
      rules={server.rules.map((rule) => rule.text)}
      more={{ languages: server.languages, text, policy }}
      anchor
    />
    {#if server.registrations.enabled && !api.session}
      <a href="/signup">{signingIn().signUp}</a>
    {/if}
  </div>
{:else if failure}
  <Empty text={explain(failure, preferences.language)}>
    <Button onclick={load}>{shell().retry}</Button>
  </Empty>
{:else}
  <Loading />
{/if}

<style>
  div {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-6);
    padding-block: var(--space-4);
    overflow-wrap: anywhere;
  }

  p {
    color: var(--quiet);
  }

  .name {
    color: var(--ink);
    font-size: var(--text-door);
    font-weight: 700;
    line-height: 1.3;
  }

  .name + p {
    margin-block-start: calc(-1 * var(--space-6));
  }

  a {
    display: grid;
    align-items: center;
    justify-self: start;
    min-block-size: 2.75rem;
  }
</style>

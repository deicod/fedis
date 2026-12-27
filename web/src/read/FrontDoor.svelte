<script lang="ts">
  import { onMount } from "svelte";
  import SignIn from "../account/SignIn.svelte";
  import type { Instance } from "../api/entities.ts";
  import { instance, localPosts } from "../api/reading.ts";
  import Empty from "../parts/Empty.svelte";
  import license from "../parts/typeface/OFL.txt?url";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { explain } from "../words/failures.ts";
  import { about } from "../words/about.ts";
  import { frontDoor } from "../words/front-door.ts";
  import { publicPosts } from "../words/public.ts";
  import { shell } from "../words/shell.ts";
  import { signingIn } from "../words/signing-in.ts";
  import Content from "./Content.svelte";
  import { plain } from "./content.ts";
  import Introduction from "./Introduction.svelte";
  import { ABOUT, LOCAL } from "./links.ts";
  import Posts from "./Posts.svelte";

  const api = getApi();
  const { address, signal } = getPlace();
  /** Or a page that needs a sign-in, at its own address */
  const start = /^\/(\?|$)/.test(address);

  const words = $derived(frontDoor());
  let server = $state.raw<Instance>();
  onMount(() => {
    // Signing in works without the name and the link.
    instance(api, { signal }).then(
      (answer) => (server = answer),
      () => {},
    );
  });
</script>

<div class={{ start }}>
  <Title text={start ? (server?.title ?? location.host) : shell().signIn} />
  {#if start && server?.description}
    <Content post={plain(server.description)} />
  {/if}
  <p>
    {api.reason
      ? explain(api.reason, preferences.language)
      : start
        ? words.promise
        : signingIn().reason}
  </p>
  <SignIn />
  {#if server?.registrations.enabled}
    <p><a href="/signup">{signingIn().signUp}</a></p>
  {/if}

  {#if start}
    <section>
      <h2>{words.public}</h2>
      <p>{words.publicText}</p>
    </section>
    <section class="closed">
      <h2>{words.followers}</h2>
      <p>{words.followersText}</p>
    </section>

    {#if server}
      <Introduction
        email={server.contact.email}
        contact={server.contact.account?.acct ?? ""}
        rules={server.rules.map((rule) => rule.text)}
      />
    {/if}
    <p class="links">
      <a href={ABOUT}>{about().title}</a>
      <a href="{ABOUT}#privacy">{about().policy}</a>
    </p>

    <p class="hint">{shell().unfinishedText}</p>
    <p class="hint"><a href={license}>{words.license}</a></p>

    <h2>{words.recent}</h2>
    <p><a href={LOCAL}>{publicPosts().title}</a></p>
    <Posts first={localPosts}>
      {#snippet empty()}<Empty text={words.quiet} />{/snippet}
    </Posts>
  {/if}
</div>

<style>
  div {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-4);
  }

  .start {
    --title: var(--text-door);
  }

  h2 {
    font-size: inherit;
  }

  p {
    max-width: var(--measure);
  }

  section {
    padding: var(--space-4) 0;
    border-bottom: 1px solid var(--rule);
  }

  .closed {
    padding: var(--space-4);
    background: var(--sheet);
    border: 1px solid var(--edge);
    border-radius: var(--round-frame);
  }

  .closed h2 {
    color: var(--heather);
  }

  .links {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--space-6);
  }

  .links a {
    display: grid;
    align-items: center;
    min-block-size: 2.75rem;
  }

  .hint {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

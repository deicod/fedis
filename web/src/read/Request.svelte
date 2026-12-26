<script lang="ts">
  import type { Decision, Request } from "../api/requests.ts";
  import { Failure, isFailure } from "../api/failure.ts";
  import Avatar from "../parts/Avatar.svelte";
  import Button from "../parts/Button.svelte";
  import { keepFocus } from "../shell/moving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { requests as words } from "../words/requests.ts";
  import { excerpt } from "./content.ts";
  import { nameOf, personAddress, postAddress } from "./links.ts";
  import type { Requests } from "./requests.svelte.ts";

  interface Props {
    requests: Requests;
    request: Request;
    /** Something was decided, or it was too late for that. */
    onchange?: () => void;
  }
  let { requests, request, onchange }: Props = $props();
  const uid = $props.id();
  const api = getApi();
  const { store } = api;
  const profile = api.session!.acting!.account.acct;
  const allowed = $derived(api.allows("manage_notifications"));

  const person = $derived(store.account(request.person));
  const post = $derived(request.post ? store.post(request.post) : undefined);

  let deciding = $state(false);
  async function decide(button: Element, decision: Decision) {
    if (deciding) return;
    deciding = true;
    const refocus = keepFocus(button);
    const { acct } = person!;
    const { accepted, dismissed, closed, hidden } = words();
    try {
      const done = await requests.decide(request, decision);
      const said = decision === "accept" ? accepted : dismissed;
      notices.show((done ? said : closed)(acct));
      onchange?.();
    } catch (reason) {
      // The role allows the decision itself, so it is about what it hides.
      if (isFailure(reason, "denied")) notices.show(hidden);
      else notices.fail(reason, { profile });
    }
    deciding = false;
    await refocus();
  }
</script>

{#if person}
  <article aria-labelledby={uid} tabindex="-1">
    <Avatar src={person.avatar_static} />
    <div>
      <h2 id={uid}>
        <a href={personAddress(person.acct)} data-open={post ? undefined : ""}>
          <bdi class="name">{nameOf(person)}</bdi>
          <span class="handle">@{person.acct}</span>
        </a>
        {words().wrote(request.count)}
      </h2>
      <!-- Images of a stranger appear only in the conversation. -->
      {#if post}
        <a
          class="said"
          data-open
          href={postAddress(store.account(post.account)?.acct ?? "", post.id)}
        >
          <bdi lang={post.language || undefined}>
            {post.spoiler_text || excerpt(post.content) || words().wordless}
          </bdi>
        </a>
      {/if}
      {#if allowed}
        <div class="decisions">
          <Button
            main
            aria-disabled={deciding}
            aria-describedby={uid}
            onclick={({ currentTarget }) => decide(currentTarget, "accept")}
          >
            {words().accept}
          </Button>
          <Button
            aria-disabled={deciding}
            aria-describedby={uid}
            onclick={({ currentTarget }) => decide(currentTarget, "dismiss")}
          >
            {words().dismiss}
          </Button>
        </div>
      {:else}
        <p>
          {explain(new Failure("denied"), preferences.language, { profile })}
        </p>
      {/if}
    </div>
  </article>
{/if}

<style>
  article {
    display: grid;
    /* A long word must not widen the page. */
    grid-template-columns: 2.75rem minmax(0, 1fr);
    gap: var(--space-3);
  }

  article > div {
    display: grid;
    gap: var(--space-2);
  }

  h2 {
    margin: 0;
    font-size: inherit;
    font-weight: inherit;
    overflow-wrap: anywhere;
  }

  h2 a {
    color: inherit;
    text-decoration: none;
  }

  a:hover {
    text-decoration: underline;
  }

  .name {
    display: inline-block;
    max-inline-size: 100%;
    overflow: hidden;
    font-weight: 600;
    text-overflow: ellipsis;
    vertical-align: bottom;
    white-space: nowrap;
  }

  .handle {
    unicode-bidi: isolate;
  }

  .handle,
  p {
    color: var(--quiet);
    font-size: var(--text-hint);
  }

  .said {
    display: -webkit-box;
    overflow: hidden;
    -webkit-box-orient: vertical;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    max-inline-size: var(--measure);
    color: var(--ink);
    overflow-wrap: anywhere;
    text-decoration: none;
  }

  .decisions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-3);
  }
</style>

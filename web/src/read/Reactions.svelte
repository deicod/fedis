<script lang="ts">
  import type { Post, Reaction } from "../api/entities.ts";
  import { Failure } from "../api/failure.ts";
  import { react } from "../api/reacting.ts";
  import { audiences } from "../api/writing.ts";
  import Icon, { type IconName } from "../parts/Icon.svelte";
  import { keepFocus } from "../shell/moving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { words } from "../words/post.ts";

  /** The post itself, never a boost of it */
  let { post }: { post: Post } = $props();
  const api = getApi();
  const profile = api.session!.acting!.account.acct;

  /** With the keys of the reference, which has none for the last one */
  const actions: { reaction: Reaction; name: Name; key?: string }[] = [
    { reaction: "reblogged", name: "boost", key: "b" },
    { reaction: "favourited", name: "like", key: "f" },
    { reaction: "bookmarked", name: "save" },
  ];
  type Name = Extract<IconName, "boost" | "like" | "save">;

  /** Why this member cannot do or undo it */
  function refusal(reaction: Reaction): string | undefined {
    const adding = reaction === "reblogged" && !post.reblogged;
    if (adding && !["public", "unlisted"].includes(post.visibility)) {
      return words().unboostable;
    }
    return api.allows("manage_interactions") &&
      (!adding || audiences(api).includes(post.visibility))
      ? undefined
      : explain(new Failure("denied"), preferences.language, { profile });
  }

  function press(reaction: Reaction, button: Element) {
    const reason = refusal(reaction);
    if (reason) notices.show(reason);
    else void set(post.id, reaction, !post[reaction], button);
  }

  async function set(
    id: string,
    reaction: Reaction,
    on: boolean,
    button: Element,
  ) {
    // The post can go meanwhile, and with it this component.
    const refocus = keepFocus(button);
    try {
      const done = await react(api, id, reaction, on);
      if (reaction !== "reblogged" || done === undefined) return;
      if (done) {
        const undo = () => void set(id, reaction, false, button);
        notices.show(words().boostedPost, undo);
      } else {
        notices.show(words().unboostedPost);
      }
    } catch (reason) {
      notices.fail(reason, { profile });
    } finally {
      await refocus();
    }
  }
</script>

{#each actions as { reaction, name, key } (name)}
  {const reason = $derived(refusal(reaction))}
  <button
    type="button"
    class={["action", { solid: name !== "boost" }]}
    data-key={key}
    aria-pressed={!!post[reaction]}
    aria-disabled={!!reason}
    title={reason}
    onclick={({ currentTarget }) => press(reaction, currentTarget)}
  >
    <Icon {name} /><span>{words()[name]}</span>
  </button>
{/each}

<style>
  button {
    padding-block: 0;
    background: none;
    border: 0 solid var(--pine);
    font: inherit;
  }

  [aria-disabled="true"] {
    opacity: 0.5;
  }

  /* Like the current page in the navigation. The line remains without colors. */
  .action[aria-pressed="true"] {
    border-block-end-width: 3px;
    padding-block-start: 3px;
    color: var(--pine);
  }

  .solid[aria-pressed="true"] {
    --icon-fill: currentcolor;
  }
</style>

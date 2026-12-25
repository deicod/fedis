<script lang="ts">
  import { tick } from "svelte";
  import type { Post } from "../api/entities.ts";
  import { post as load } from "../api/reading.ts";
  import { erase } from "../api/writing.ts";
  import Ask from "../parts/Ask.svelte";
  import Icon from "../parts/Icon.svelte";
  import Menu from "../parts/Menu.svelte";
  import { leave } from "../shell/leaving.ts";
  import { bookmark } from "../shell/moving.ts";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi } from "../shell/places.svelte.ts";
  import { words } from "../words/post.ts";
  import { editAddress, personAddress } from "./links.ts";

  interface Props {
    /** A post of the acting profile that this member may change */
    post: Post;
    /** The page is about this post, so it ends with it. */
    chosen: boolean;
  }
  let { post, chosen }: Props = $props();
  const api = getApi();
  const { account } = api.session!.acting!;
  let asking = $state(false);
  let deleting = false;
  let trigger: HTMLElement;

  async function remove() {
    if (deleting) return;
    deleting = true;
    // This component goes with its post, perhaps before Fedis has answered.
    const next = bookmark(trigger);
    const title = trigger.closest("section")?.querySelector("h1");
    const { href } = location;
    const own = chosen;
    const { in_reply_to_id: parent } = post;
    try {
      await erase(api, post.id);
    } catch (reason) {
      deleting = false;
      return notices.fail(reason, { profile: account.acct });
    }
    // No event says that the post above has one reply less.
    if (parent && api.store.post(parent)) load(api, parent).catch(() => {});
    // Whoever has gone on reading in the meantime stays there.
    if (own && location.href === href) await leave(personAddress(account.acct));
    else {
      await tick();
      if (document.activeElement === document.body) {
        const target = next() ?? title;
        if (target instanceof HTMLElement) {
          target.focus({ preventScroll: true });
        }
      }
    }
    notices.show(words().deleted);
  }
</script>

<div bind:this={trigger}>
  <Menu label={words().more}>
    {#snippet trigger()}
      <span class="action"><Icon name="dots" />{words().more}</span>
    {/snippet}
    <a href={editAddress(post.id)}>{words().edit}</a>
    <button type="button" onclick={() => (asking = true)}>
      {words().delete}
    </button>
  </Menu>
</div>
{#if asking}
  <Ask
    title={words().ask.delete}
    text={words().final.delete}
    yes={words().delete}
    onyes={remove}
    onclose={() => (asking = false)}
  />
{/if}

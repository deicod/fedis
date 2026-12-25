<script lang="ts">
  import { onMount } from "svelte";
  import Ask from "../parts/Ask.svelte";
  import Loading from "../parts/Loading.svelte";
  import { entries } from "../shell/entries.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import Title from "../shell/Title.svelte";
  import { shell } from "../words/shell.ts";
  import { writing } from "../words/writing.ts";
  import { getDraft } from "./draft.svelte.ts";
  import { blank } from "./length.ts";

  /**
   * Another page hands over a text, as in Mastodon v5.0.4. The composer takes
   * the place of this address, so a reload or a step back never does it again.
   */
  const draft = getDraft(getApi());
  const given = new URL(getPlace().address, location.origin).searchParams;
  const shared = ["title", "text", "url"]
    .flatMap((name) => given.get(name) ?? [])
    .join(" ");
  let asking = $state(false);

  const write = () => location.replace(entries.write);
  function take() {
    draft.clear();
    draft.text = shared;
    draft.save();
  }
  onMount(() => {
    if (blank(shared) || shared === draft.text) return write();
    if (!draft.empty) return void (asking = true);
    take();
    write();
  });
</script>

<Title text={shell().write} />
{#if asking}
  <Ask
    title={writing().replace}
    text={writing().replaceText}
    yes={writing().useShared}
    no={writing().keepDraft}
    onyes={take}
    onclose={write}
  />
{:else}
  <Loading />
{/if}

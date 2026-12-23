<script lang="ts">
  import type { Attachment } from "../api/entities.ts";
  import Dialog from "../parts/Dialog.svelte";
  import Loading from "../parts/Loading.svelte";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { explain } from "../words/failures.ts";
  import { words } from "../words/post.ts";
  import { Failure } from "../api/failure.ts";
  import File from "./File.svelte";

  interface Props {
    attachment: Attachment;
    restricted: boolean;
    onclose: () => void;
  }
  let { attachment, restricted, onclose }: Props = $props();
  let progress = $state<"loading" | "ready" | "failed">("loading");
  /** Shown pixel by pixel instead of fitting the window */
  let actual = $state(false);
</script>

<Dialog title={words().image} large {onclose}>
  <div class={{ actual }}>
    {#if progress === "failed"}
      <p>
        {explain(new Failure("missing"), preferences.language, {
          about: "file",
        })}
      </p>
    {:else}
      {#if progress === "loading"}<Loading />{/if}
      <File
        url={attachment.url}
        {restricted}
        onfail={() => (progress = "failed")}
      >
        {#snippet children(src)}
          <button
            type="button"
            aria-pressed={actual}
            onclick={() => (actual = !actual)}
          >
            <img
              {src}
              alt={attachment.description || words().image}
              onload={() => (progress = "ready")}
              onerror={() => (progress = "failed")}
            />
          </button>
        {/snippet}
      </File>
    {/if}
  </div>
  {#if attachment.description}
    <p class="description">{attachment.description}</p>
  {/if}
</Dialog>

<style>
  div {
    min-block-size: 0;
    overflow: auto;
  }

  button {
    display: block;
    inline-size: 100%;
    block-size: 100%;
    padding: 0;
    background: none;
    border: 0;
    cursor: zoom-in;
  }

  img {
    display: block;
    inline-size: 100%;
    block-size: 100%;
    object-fit: scale-down;
  }

  .actual button {
    inline-size: auto;
    block-size: auto;
    cursor: zoom-out;
  }

  .actual img {
    inline-size: auto;
    block-size: auto;
  }

  p {
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }

  .description {
    max-block-size: 25dvh;
    margin-block-start: var(--space-3);
    overflow-y: auto;
  }
</style>

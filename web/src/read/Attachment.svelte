<script lang="ts">
  import type { Attachment } from "../api/entities.ts";
  import Button from "../parts/Button.svelte";
  import Loading from "../parts/Loading.svelte";
  import { notices } from "../shell/notices.svelte.ts";
  import { getApi, getPlace } from "../shell/places.svelte.ts";
  import { words } from "../words/post.ts";
  import File from "./File.svelte";
  import { save } from "./save.ts";
  import Viewer from "./Viewer.svelte";

  interface Props {
    attachment: Attachment;
    restricted: boolean;
    own: boolean;
    /** The only file of its post keeps its shape. */
    alone: boolean;
  }
  let { attachment, restricted, own, alone }: Props = $props();
  const api = getApi();
  const { signal } = getPlace();

  const { type, description, meta } = $derived(attachment);
  const preview = $derived(attachment.preview_url ?? attachment.url);
  /** Fedis does not know the type of remote files. Try them as images. */
  let pictured = $state(true);
  /** The preview of a sound or a video says nothing about the file itself. */
  let viewable = $state(true);
  let playable = $state(true);
  /** Somebody asked for the file. Whatever shows it takes the focus. */
  let asked = $state(false);
  let open = $state(false);

  const picture = $derived(type !== "audio" && pictured);
  const image = $derived(picture && type !== "video" && viewable);
  const sound = $derived(
    playable && (type === "audio" || (type === "unknown" && !image)),
  );
  /** Known sizes keep the page still while the image loads. */
  const size = $derived.by(() => {
    const { width, height } = meta.original ?? {};
    if (!alone || !width || !height) return undefined;
    const shape = Math.min(Math.max(width / height, 0.8), 3);
    // An icon stays small, but large enough to hit.
    return { shape, width: `max(8rem, ${width}px)` };
  });
  /** The file of a restricted post takes a moment. Its button does not. */
  const label = $derived(
    [description || words().image, type === "gifv" && words().animation]
      .filter(Boolean)
      .join(" "),
  );
  const { x, y } = $derived(meta.focus ?? { x: 0, y: 0 });

  function arrive(node: HTMLElement) {
    if (!asked) return;
    node.focus();
    // Whatever keeps a sound from starting also shows in the player.
    if (node instanceof HTMLAudioElement) node.play().catch(() => {});
  }

  const download = () =>
    save(api, attachment.url, `fedis-${attachment.id}`, signal).catch(
      (error: unknown) => notices.fail(error, { about: "file" }),
    );
</script>

{#snippet thumbnail()}
  <File url={preview} {restricted} onfail={() => (pictured = false)}>
    {#snippet children(src)}
      <img
        {src}
        alt={description || words().image}
        loading="lazy"
        decoding="async"
        style:object-position="{(x + 1) * 50}% {(1 - y) * 50}%"
        onerror={() => (pictured = false)}
      />
    {/snippet}
  </File>
{/snippet}

<div class="attachment">
  {#if picture && !image}
    <div
      class="picture"
      style:--shape={size?.shape}
      style:--width={size?.width}
    >
      {@render thumbnail()}
    </div>
  {:else if picture}
    <button
      type="button"
      class="picture"
      style:--shape={size?.shape}
      style:--width={size?.width}
      aria-haspopup="dialog"
      aria-label={label}
      onclick={() => (open = true)}
    >
      {@render thumbnail()}
      {#if type === "gifv"}<span>{words().animation}</span>{/if}
    </button>
  {:else if description}
    <p>{description}</p>
  {/if}

  {#if sound && (asked || type === "unknown")}
    <File
      url={attachment.url}
      {restricted}
      accept={type === "unknown" ? "audio/" : undefined}
      onfail={() => (playable = false)}
    >
      {#snippet waiting()}<Loading />{/snippet}
      {#snippet children(src)}
        <audio
          {src}
          controls
          aria-label={words().sound}
          onerror={() => (playable = false)}
          {@attach arrive}
        ></audio>
      {/snippet}
    </File>
  {:else if sound}
    <Button onclick={() => (asked = true)}>{words().playSound}</Button>
  {:else if !image}
    <p class="hint">
      {type === "video" ? words().video : words().unplayable}
    </p>
    <Button onclick={download} {@attach arrive}>{words().download}</Button>
  {/if}

  {#if own && !description && (type === "image" || type === "gifv")}
    <p class="hint">{words().ownUndescribed}</p>
  {/if}
</div>

{#if open}
  <Viewer
    {attachment}
    {restricted}
    onclose={() => (open = false)}
    onfail={() => {
      open = viewable = false;
      asked = true;
    }}
  />
{/if}

<style>
  .attachment {
    display: grid;
    gap: var(--space-2);
    justify-items: start;
    align-content: start;
    min-inline-size: 0;
  }

  .picture {
    position: relative;
    display: block;
    inline-size: 100%;
    max-inline-size: var(--width, none);
    max-block-size: 32rem;
    aspect-ratio: var(--shape, 4 / 3);
    padding: 0;
    overflow: hidden;
    background: var(--rule);
    border: 0;
    border-radius: var(--round-control);
  }

  button {
    cursor: zoom-in;
  }

  img {
    display: block;
    inline-size: 100%;
    block-size: 100%;
    object-fit: cover;
  }

  span {
    position: absolute;
    inset: auto auto var(--space-2) var(--space-2);
    padding: var(--space-1) var(--space-2);
    background: var(--sheet);
    border-radius: var(--round-control);
    font-size: var(--text-hint);
  }

  audio {
    inline-size: 100%;
  }

  p {
    max-inline-size: var(--measure);
    overflow-wrap: anywhere;
    unicode-bidi: plaintext;
  }

  .hint {
    color: var(--quiet);
    font-size: var(--text-hint);
  }
</style>

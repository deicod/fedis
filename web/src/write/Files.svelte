<script lang="ts">
  import { tick } from "svelte";
  import type { Instance } from "../api/entities.ts";
  import Button from "../parts/Button.svelte";
  import Field from "../parts/Field.svelte";
  import Icon from "../parts/Icon.svelte";
  import File from "../read/File.svelte";
  import { preferences } from "../shell/preferences.svelte.ts";
  import { files as catalog, trouble } from "../words/files.ts";
  import { writing } from "../words/writing.ts";
  import type { Attached, Files } from "./files.svelte.ts";
  import { scalars } from "./length.ts";

  interface Props {
    files: Files;
    configuration: Instance["configuration"] | undefined;
    /** The handle of the acting profile */
    profile: string;
    /** The language of the post */
    language: string;
    /** The last file is gone and with it the button that had the focus. */
    onempty: () => void;
  }
  let { files, configuration, profile, language, onempty }: Props = $props();
  const words = $derived(catalog());
  const { list } = $derived(files);
  const limits = $derived(configuration?.media_attachments);
  const percent = $derived(
    new Intl.NumberFormat(preferences.language, { style: "percent" }),
  );
  const ready = $derived(
    list.length > 0 && list.every(({ step }) => step === "ready"),
  );
  /** The new place of a file, until something else happens */
  let moved = $state("");
  let node: HTMLElement;

  /** Fedis does not know what a published file was called. */
  const nameOf = ({ name, kind }: Attached) => name || words.kinds[kind];
  const tooLong = ({ description }: Attached) =>
    limits ? scalars(description) - limits.description_limit : 0;

  async function move(one: Attached, at: number, by: -1 | 1) {
    if (!list[at + by]) return;
    const { activeElement: pressed } = document;
    files.move(one, by);
    moved = words.moved(at + by + 1, list.length);
    await tick();
    // A browser takes the focus from whatever changes its place.
    if (pressed instanceof HTMLElement) pressed.focus();
  }

  async function remove(one: Attached, at: number) {
    files.remove(one);
    moved = "";
    await tick();
    const rest = node.querySelectorAll<HTMLElement>(".remove button");
    const next = rest[Math.min(at, rest.length - 1)];
    if (next) next.focus();
    else onempty();
  }

  /** Show a picture that was made here. It leaves the memory with the image. */
  const show = (small: Blob) => (image: HTMLImageElement) => {
    const address = URL.createObjectURL(small);
    image.src = address;
    return () => URL.revokeObjectURL(address);
  };
</script>

<ul bind:this={node}>
  {#each list as one, at (one.key)}
    <li>
      <div
        role="group"
        aria-label={words.file(at + 1, list.length, nameOf(one))}
      >
        <div class="picture">
          {#if one.kind === "audio"}
            <Icon name="sound" />
          {:else if one.small}
            <img alt="" {@attach show(one.small)} />
          {:else if one.preview}
            <File url={one.preview} restricted onfail={() => {}}>
              {#snippet children(src)}<img {src} alt="" />{/snippet}
            </File>
          {/if}
        </div>
        <div class="about">
          <p class="name"><bdi>{nameOf(one)}</bdi></p>
          {#if one.step === "failed"}
            <p class="error" role="alert">
              {trouble(one, one.reason!, limits, profile)}
            </p>
            {#if one.repeatable}
              <Button onclick={() => files.retry(one)}>{words.retry}</Button>
            {/if}
          {:else if one.step === "sending"}
            <p>{words.sending(percent.format(one.progress))}</p>
            <progress value={one.progress} aria-label={one.name}></progress>
          {:else if one.step !== "ready"}
            <p>{words[one.step]}</p>
          {/if}
        </div>
        <div class="buttons">
          {#if list.length > 1}
            <Button
              aria-label={words.earlier}
              aria-disabled={at === 0}
              onclick={() => move(one, at, -1)}
            >
              <Icon name="up" />
            </Button>
            <Button
              aria-label={words.later}
              aria-disabled={at === list.length - 1}
              onclick={() => move(one, at, 1)}
            >
              <Icon name="down" />
            </Button>
          {/if}
          <span class="remove">
            <Button aria-label={words.remove} onclick={() => remove(one, at)}>
              <Icon name="close" />
            </Button>
          </span>
        </div>
        <div class="words">
          <Field
            label={words.describe}
            hint={one.kind === "audio" ? words.heard : words.seen}
            error={tooLong(one) > 0
              ? writing().tooLong(tooLong(one))
              : undefined}
          >
            {#snippet control(attributes)}
              <textarea
                {...attributes}
                rows="2"
                lang={language}
                dir="auto"
                bind:value={one.description}></textarea>
            {/snippet}
          </Field>
        </div>
      </div>
    </li>
  {/each}
</ul>
<p class="unseen" role="status">
  {ready ? `${words.ready(list.length)} ${moved}` : moved}
</p>

<style>
  ul {
    display: grid;
    gap: var(--space-4);
    margin: 0;
    padding: 0;
    list-style: none;
  }

  [role="group"] {
    display: grid;
    grid-template-columns: 5rem minmax(0, 1fr) auto;
    gap: var(--space-2) var(--space-3);
    padding-block-start: var(--space-3);
    border-block-start: 1px solid var(--rule);
  }

  .picture {
    display: grid;
    place-items: center;
    block-size: 5rem;
    overflow: hidden;
    background: var(--rule);
    border-radius: var(--round-control);
  }

  img {
    inline-size: 100%;
    block-size: 100%;
    object-fit: contain;
  }

  .about {
    display: grid;
    gap: var(--space-1);
    align-content: start;
    justify-items: start;
  }

  .name {
    overflow-wrap: anywhere;
    color: var(--quiet);
  }

  p {
    font-size: var(--text-hint);
  }

  progress {
    inline-size: 100%;
    accent-color: var(--pine);
  }

  .buttons {
    --icon: 1.25rem;
    display: flex;
    flex-wrap: wrap;
    align-items: start;
    justify-content: end;
    gap: var(--space-1);
  }

  .buttons :global(button) {
    display: grid;
    place-items: center;
    padding: 0;
  }

  .words {
    grid-column: 1 / -1;
  }

  textarea {
    resize: vertical;
    field-sizing: content;
  }

  .error {
    color: var(--clay);
  }

  .unseen {
    position: absolute;
    clip-path: inset(50%);
  }
</style>

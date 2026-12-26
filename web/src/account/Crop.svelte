<script lang="ts">
  import Button from "../parts/Button.svelte";
  import Dialog from "../parts/Dialog.svelte";
  import Field from "../parts/Field.svelte";
  import { editor as words } from "../words/editor.ts";
  import { cut } from "../write/convert.ts";
  import type { Slot } from "./editor.svelte.ts";

  /** Choose the part of an image that others see. */
  interface Props {
    image: HTMLCanvasElement;
    slot: Slot;
    /** The canvas holds exactly what was on screen. */
    onuse: (slot: Slot, part: HTMLCanvasElement) => void;
    onclose: () => void;
  }
  let { image, slot, onuse, onclose }: Props = $props();

  /** The same sizes as in Mastodon v5.0.4, in pixels */
  const SHAPES = {
    avatar: { ratio: 1, widest: 400 },
    header: { ratio: 3, widest: 1500 },
  };
  const { ratio, widest } = $derived(SHAPES[slot]);
  /** All three in percent */
  let zoom = $state(100);
  let across = $state(50);
  let down = $state(50);
  const width = $derived(
    (Math.min(image.width, image.height * ratio) * 100) / zoom,
  );
  /** How far the part can move, in pixels of the image */
  const room = $derived({
    across: image.width - width,
    down: image.height - width / ratio,
  });

  let canvas: HTMLCanvasElement;
  $effect(() =>
    cut(
      image,
      canvas,
      {
        x: (room.across * across) / 100,
        y: (room.down * down) / 100,
        width,
        height: width / ratio,
      },
      widest,
    ),
  );

  /** Where the pointer has held the image last */
  let held: PointerEvent | undefined;
  function drag(event: PointerEvent) {
    if (!held) return;
    const scale = width / canvas.clientWidth;
    const move = (at: number, by: number, room: number) =>
      room < 1
        ? at
        : Math.min(100, Math.max(0, at - (by * scale * 100) / room));
    across = move(across, event.clientX - held.clientX, room.across);
    down = move(down, event.clientY - held.clientY, room.down);
    held = event;
  }
</script>

{#snippet control(
  label: string,
  get: () => number,
  set: (value: number) => void,
  [min, max]: [number, number],
  fixed: boolean,
)}
  <Field {label}>
    {#snippet control(attributes)}
      <input
        {...attributes}
        type="range"
        {min}
        {max}
        disabled={fixed}
        bind:value={get, set}
      />
    {/snippet}
  </Field>
{/snippet}

<Dialog title={words()[slot].cut} {onclose}>
  <div>
    <p>{words().cutHint}</p>
    <canvas
      bind:this={canvas}
      class={slot}
      onpointerdown={(event) => {
        held = event;
        canvas.setPointerCapture(event.pointerId);
      }}
      onpointermove={drag}
      onlostpointercapture={() => (held = undefined)}
    >
      {words().part}
    </canvas>
    {@render control(
      words().zoom,
      () => zoom,
      (value) => (zoom = value),
      [100, 400],
      false,
    )}
    {@render control(
      words().across,
      () => across,
      (value) => (across = value),
      [0, 100],
      room.across < 1,
    )}
    {@render control(
      words().down,
      () => down,
      (value) => (down = value),
      [0, 100],
      room.down < 1,
    )}
    <Button
      main
      onclick={({ currentTarget }) => {
        onuse(slot, canvas);
        (currentTarget as Element).closest("dialog")!.close();
      }}
    >
      {words().use}
    </Button>
  </div>
</Dialog>

<style>
  div {
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    gap: var(--space-3);
  }

  p {
    color: var(--quiet);
  }

  canvas {
    justify-self: center;
    inline-size: 100%;
    background: var(--rule);
    border-radius: var(--round-control);
    cursor: move;
    /* A finger moves the image instead of the page. */
    touch-action: none;
  }

  .avatar {
    max-inline-size: 16rem;
  }

  input {
    accent-color: var(--pine);
  }
</style>

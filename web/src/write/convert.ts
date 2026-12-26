import type { FileLimits } from "../api/entities.ts";

/** What Fedis makes of a file. The names are those of its API. */
export type Kind = "image" | "gifv" | "audio";

/** Why a file stays here */
export type Obstacle =
  /** Fedis plays no videos. */
  | "video"
  /** Only short WAV files work. */
  | "sound"
  /** Only small animations work. */
  | "animation"
  /** The browser cannot show it as an image. */
  | "unreadable"
  /** The browser hides from pages what an image looks like. */
  | "blocked";

export class Refused extends Error {
  readonly obstacle: Obstacle;

  constructor(obstacle: Obstacle) {
    super(obstacle);
    this.obstacle = obstacle;
  }
}

/** JPEG quality. Fedis encodes the image once more. */
const QUALITY = 0.9;
/** The longer side of what this page shows, in pixels */
const SMALL = 320;
/** Some browsers add noise to the lowest bits. Nobody sees that. */
const OPAQUE = 250;

/**
 * Tell from its content what a file is. Its name and type can be wrong. Only
 * animations and sound reach Fedis unchanged, so they have to fit already.
 */
export async function examine(file: Blob, limits: FileLimits): Promise<Kind> {
  let bytes: Uint8Array<ArrayBuffer>;
  try {
    bytes = await read(file, 12);
    // Both kinds have the same limit.
    if (begins(bytes, "GIF8") || begins(bytes, "WAVE", 8)) {
      bytes = await read(file, limits.audio_size_limit);
    }
  } catch {
    // A folder, for example
    throw new Refused("unreadable");
  }
  const view = new DataView(bytes.buffer);
  if (begins(bytes, "RIFF") && begins(bytes, "WAVE", 8)) {
    if (
      file.size > limits.audio_size_limit ||
      duration(bytes, view) > limits.audio_duration_limit
    ) {
      throw new Refused("sound");
    }
    return "audio";
  }
  const moving = animation(bytes);
  if (moving) {
    const area = view.getUint16(6, true) * view.getUint16(8, true);
    if (
      file.size > limits.image_size_limit ||
      area > limits.video_matrix_limit ||
      moving.images > limits.video_frame_limit ||
      moving.time > limits.video_duration_limit * 100 ||
      moving.shortest * limits.video_frame_rate_limit < 100 ||
      !moving.whole
    ) {
      throw new Refused("animation");
    }
    return "gifv";
  }
  if (file.type.startsWith("video/")) throw new Refused("video");
  if (file.type.startsWith("audio/")) throw new Refused("sound");
  return "image";
}

const read = async (file: Blob, count: number) =>
  new Uint8Array(await file.slice(0, count).arrayBuffer());

const begins = (bytes: Uint8Array, text: string, from = 0) =>
  [...text].every((sign, at) => bytes[from + at] === sign.charCodeAt(0));

/** The seconds in a WAV file, or infinity unless it holds plain 16-bit samples */
function duration(bytes: Uint8Array, view: DataView): number {
  let rate = 0;
  for (let at = 12; at + 8 <= bytes.length;) {
    const size = view.getUint32(at + 4, true);
    if (begins(bytes, "data", at)) return size / rate;
    if (begins(bytes, "fmt ", at) && at + 24 <= bytes.length) {
      const plain = view.getUint16(at + 8, true) === 1;
      const depth = view.getUint16(at + 22, true);
      if (plain && depth === 16) rate = view.getUint32(at + 16, true);
    }
    at += 8 + size + (size % 2);
  }
  return Infinity;
}

/** What Fedis limits in an animation. Times are hundredths of a second. */
interface Animation {
  images: number;
  time: number;
  /** How long the shortest image stays */
  shortest: number;
  /** Whether each image replaces the whole one before it */
  whole: boolean;
}

/** Look through a GIF. Undefined without a second image. */
export function animation(bytes: Uint8Array): Animation | undefined {
  if (!begins(bytes, "GIF8")) return undefined;
  const number = (at: number) => (bytes[at] ?? 0) + (bytes[at + 1] ?? 0) * 256;
  /** The length of the color table that these flags announce */
  const colors = (flags = 0) => (flags & 0x80 ? 6 << (flags & 7) : 0);
  const found = { images: 0, time: 0, shortest: Infinity, whole: true };
  let delay = 0;
  let at = 13 + colors(bytes[10]);
  for (;;) {
    const block = bytes[at];
    if (block === 0x21) {
      if (bytes[at + 1] === 0xf9) delay = number(at + 4);
      at += 2;
    } else if (block === 0x2c) {
      found.images++;
      found.time += delay;
      found.shortest = Math.min(found.shortest, delay);
      found.whole &&=
        number(at + 5) === number(6) && number(at + 7) === number(8);
      delay = 0;
      at += 11 + colors(bytes[at + 9]);
    } else return found.images > 1 ? found : undefined;
    // The content follows in pieces that each begin with their length.
    while (bytes[at]) at += bytes[at]! + 1;
    at++;
  }
}

/** What goes to Fedis and what this page shows of it */
export interface Prepared {
  copy: Blob;
  /** Absent for whatever is no still image */
  small?: Blob | undefined;
}

/**
 * Turn an image into an upright JPEG, or into a PNG if something shines
 * through. The copy fits into the limits and holds nothing but its pixels.
 */
export async function convert(
  file: Blob,
  limits: FileLimits,
): Promise<Prepared> {
  if (!isFaithful()) throw new Refused("blocked");
  let image: Opened | undefined;
  try {
    image = await open(file);
    let area = limits.image_matrix_limit;
    for (;;) {
      const canvas = fit(image, limits, area);
      const type = isOpaque(canvas) ? "image/jpeg" : "image/png";
      const copy = await encode(canvas, type);
      const { width: w, height: h } = canvas;
      const picture = shrink(canvas, w, h, SMALL / Math.max(w, h, SMALL));
      release(canvas);
      const small = await encode(picture, type);
      release(picture);
      if (copy.size <= limits.image_size_limit) return { copy, small };
      area = (w * h) / 2;
    }
  } catch {
    throw new Refused("unreadable");
  } finally {
    image?.close();
  }
}

/** Draw an image upright and no larger than a file may be. */
export async function trace(
  file: Blob,
  limits: FileLimits,
): Promise<HTMLCanvasElement> {
  if (!isFaithful()) throw new Refused("blocked");
  let image: Opened | undefined;
  try {
    image = await open(file);
    return fit(image, limits, limits.image_matrix_limit);
  } catch {
    throw new Refused("unreadable");
  } finally {
    image?.close();
  }
}

/** A part of an image in its own pixels */
export interface Area {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** Draw one part of an image, at most this wide and never larger than it is. */
export function cut(
  image: HTMLCanvasElement,
  target: HTMLCanvasElement,
  { x, y, width, height }: Area,
  widest: number,
): void {
  const scale = Math.min(1, widest / width);
  target.width = Math.max(1, Math.round(width * scale));
  target.height = Math.max(1, Math.round(height * scale));
  const context = pencil(target);
  context.imageSmoothingQuality = "medium";
  const size = [target.width, target.height] as const;
  if (scale > 0.5) {
    return context.drawImage(image, x, y, width, height, 0, 0, ...size);
  }
  const between = document.createElement("canvas");
  cut(image, between, { x, y, width, height }, 2 * target.width);
  context.drawImage(between, 0, 0, ...size);
  release(between);
}

/** A file with the pixels of an image, as a PNG if something shines through */
export const save = (canvas: HTMLCanvasElement) =>
  encode(canvas, isOpaque(canvas) ? "image/jpeg" : "image/png");

const fit = (
  { source, width, height }: Opened,
  limits: FileLimits,
  area: number,
) =>
  shrink(
    source,
    width,
    height,
    Math.min(
      1,
      Math.sqrt(area / (width * height)),
      limits.image_max_dimension / Math.max(width, height),
    ),
  );

/** A decoded image. A photo takes up to 200 MB until it is closed. */
interface Opened {
  source: CanvasImageSource;
  width: number;
  height: number;
  close: () => void;
}

/** How long WebKit keeps an image that no page shows, in milliseconds */
const TIDY = 500;
let tidy: Promise<unknown> = Promise.resolve();

/**
 * Decode an image upright. All engines but WebKit free a bitmap at once, while
 * they keep the images of elements. WebKit holds a bitmap three times.
 */
async function open(file: Blob): Promise<Opened> {
  if (!navigator.vendor.startsWith("Apple")) {
    const source = await createImageBitmap(file);
    const { width, height } = source;
    return { source, width, height, close: () => source.close() };
  }
  await tidy;
  const source = new Image();
  const address = URL.createObjectURL(file);
  const close = () => {
    source.src = "";
    URL.revokeObjectURL(address);
    tidy = new Promise((done) => setTimeout(done, TIDY));
  };
  try {
    await new Promise((resolve, reject) => {
      source.onload = resolve;
      source.onerror = reject;
      source.src = address;
    });
  } catch (error) {
    close();
    throw error;
  }
  const { naturalWidth: width, naturalHeight: height } = source;
  return { source, width, height, close };
}

/**
 * Browsers skip pixels if an image shrinks to less than half its size at once.
 * Two steps are enough for any camera.
 */
function shrink(
  source: CanvasImageSource,
  width: number,
  height: number,
  scale: number,
): HTMLCanvasElement {
  const w = Math.max(1, Math.floor(width * scale));
  const h = Math.max(1, Math.floor(height * scale));
  if (scale > 0.5) return draw(source, w, h);
  const between = draw(source, w * 2, h * 2);
  const canvas = draw(between, w, h);
  release(between);
  return canvas;
}

function draw(
  image: CanvasImageSource,
  width: number,
  height: number,
): HTMLCanvasElement {
  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const context = pencil(canvas);
  context.imageSmoothingQuality = "medium";
  context.drawImage(image, 0, 0, width, height);
  return canvas;
}

const encode = (canvas: HTMLCanvasElement, type: string) =>
  new Promise<Blob>((done, fail) =>
    canvas.toBlob(
      (blob) => (blob ? done(blob) : fail(new Refused("unreadable"))),
      type,
      QUALITY,
    ),
  );

/** Keep the pixels out of the graphics memory, because they are read again. */
const pencil = (canvas: HTMLCanvasElement) =>
  canvas.getContext("2d", { willReadFrequently: true })!;

/** Browsers otherwise keep the memory until they tidy up. */
export const release = (canvas: HTMLCanvasElement) =>
  (canvas.width = canvas.height = 0);

function isOpaque(canvas: HTMLCanvasElement): boolean {
  const { width, height } = canvas;
  const { data } = pencil(canvas).getImageData(0, 0, width, height);
  for (let at = 3; at < data.length; at += 4) {
    if (data[at]! < OPAQUE) return false;
  }
  return true;
}

/** Against tracking some browsers return noise instead of the image. */
function isFaithful(): boolean {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 8;
  const context = pencil(canvas);
  context.fillStyle = "#c08040";
  context.fillRect(0, 0, 8, 8);
  const { data } = context.getImageData(0, 0, 8, 8);
  const color = [0xc0, 0x80, 0x40, 0xff];
  return data.every((value, at) => Math.abs(value - color[at % 4]!) < 4);
}

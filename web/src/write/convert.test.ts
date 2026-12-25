import { expect, test } from "vitest";
import type { FileLimits } from "../api/entities.ts";
import { examine, isAnimated } from "./convert.ts";

const limits: FileLimits = {
  description_limit: 1500,
  image_size_limit: 1000,
  image_matrix_limit: 4_194_304,
  image_max_dimension: 8192,
  audio_size_limit: 1000,
  audio_duration_limit: 60,
  video_matrix_limit: 100,
  video_duration_limit: 10,
  video_frame_limit: 60,
};

const text = (value: string) => [...new TextEncoder().encode(value)];
const number = (value: number, bytes = 4) =>
  Array.from({ length: bytes }, (_, at) => (value >>> (8 * at)) & 0xff);
const file = (bytes: number[], type = "") =>
  new Blob([new Uint8Array(bytes)], { type });

/** An image with its own color table of two black colors */
const image = [0x2c, ...number(0), ...number(1, 2), ...number(1, 2)].concat(
  [0x80, 0, 0, 0, 0, 0, 0],
  [2, 2, 0x4c, 1, 0],
);
const comment = [0x21, 0xfe, 3, 0x2c, 0x2c, 0x2c, 1, 0x2c, 0];
const gif = (parts: number[][], width = 10, flags = 0x81) => [
  ...text("GIF89a"),
  ...number(width, 2),
  ...number(10, 2),
  ...[flags, 0, 0],
  ...(flags & 0x80 ? Array<number>(6 << (flags & 7)).fill(0x2c) : []),
  ...parts.flat(),
  0x3b,
];

const chunk = (name: string, content: number[]) => [
  ...text(name),
  ...number(content.length),
  ...content,
  ...(content.length % 2 ? [0] : []),
];
const format = (rate: number, depth = 16, kind = 1) =>
  chunk("fmt ", [
    ...number(kind, 2),
    ...number(1, 2),
    ...number(rate / 2),
    ...number(rate),
    ...number(2, 2),
    ...number(depth, 2),
  ]);
const wav = (...chunks: number[][]) => {
  const content = [...text("WAVE"), ...chunks.flat()];
  return file([...text("RIFF"), ...number(content.length), ...content]);
};
const samples = (count: number) => chunk("data", Array<number>(count).fill(0));

test("only a second image makes an animation", () => {
  const animated = (...parts: number[][]) =>
    isAnimated(new Uint8Array(gif(parts)));
  expect(animated(image, image)).toBe(true);
  expect(animated(comment, image, comment, image)).toBe(true);
  // A comment can look like the beginning of an image.
  expect(animated(image, comment)).toBe(false);
  expect(animated(image)).toBe(false);
  expect(isAnimated(new Uint8Array(gif([image, image], 10, 0)))).toBe(true);
  const whole = gif([image, image]);
  for (let length = 0; length < whole.length; length++) {
    expect(() =>
      isAnimated(new Uint8Array(whole.slice(0, length))),
    ).not.toThrow();
  }
  expect(isAnimated(new Uint8Array(text("PNG and much more")))).toBe(false);
});

test("the content decides what a file is", async () => {
  const kind = (blob: Blob) => examine(blob, limits);
  expect(await kind(file(gif([image, image]), "video/mp4"))).toBe("gifv");
  expect(await kind(file(gif([image])))).toBe("image");
  expect(await kind(wav(format(100), samples(9)))).toBe("audio");
  expect(await kind(file(text("RIFF1234WEBPVP8 "), "image/webp"))).toBe(
    "image",
  );
  // The browser has the last word about everything else.
  expect(await kind(file(text("anything")))).toBe("image");
  expect(await kind(file([]))).toBe("image");
});

test("whatever Fedis takes unchanged has to fit", async () => {
  const refusal = (blob: Blob) =>
    examine(blob, limits).then(
      () => undefined,
      (error: { obstacle: string }) => error.obstacle,
    );
  expect(await refusal(file(gif([image, image], 11)))).toBe("animation");
  const heavy = Array<number[]>(120).fill(comment);
  expect(await refusal(file(gif([image, image, ...heavy])))).toBe("animation");
  // The first image alone is converted, so its size does not matter.
  expect(await refusal(file(gif([image], 11)))).toBeUndefined();

  expect(await refusal(wav(format(2), samples(120)))).toBeUndefined();
  expect(await refusal(wav(format(2), samples(121)))).toBe("sound");
  // Other parts neither count nor stand in the way.
  const cover = chunk("LIST", Array<number>(301).fill(0));
  expect(await refusal(wav(cover, format(2), samples(120), cover))).toBe(
    undefined,
  );
  expect(await refusal(wav(format(1000), samples(960)))).toBe("sound");
  expect(await refusal(wav(format(100, 24), samples(9)))).toBe("sound");
  expect(await refusal(wav(format(100, 16, 3), samples(9)))).toBe("sound");
  expect(await refusal(wav(samples(20), format(100)))).toBe("sound");
  expect(await refusal(wav())).toBe("sound");
  expect(await refusal(wav(text("fmt \x10\0\0\0")))).toBe("sound");
  expect(await refusal(file(text("ID3"), "audio/mpeg"))).toBe("sound");
  expect(await refusal(file(text("ftyp"), "video/mp4"))).toBe("video");
  const folder = { slice: () => ({ arrayBuffer: () => Promise.reject() }) };
  expect(await refusal(folder as unknown as Blob)).toBe("unreadable");
});

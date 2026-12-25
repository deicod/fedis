import { beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { FileLimits } from "../api/entities.ts";
import {
  type Call,
  empty,
  held,
  json,
  lost,
  opened,
  serve,
} from "../api/testing.ts";
import { type Attached, Files } from "./files.svelte.ts";

beforeEach(() => {
  vi.useFakeTimers();
  return () => {
    vi.unstubAllGlobals();
    vi.useRealTimers();
  };
});

const limits = {
  image_size_limit: 1000,
  audio_size_limit: 1000,
  audio_duration_limit: 60,
  video_matrix_limit: 1000,
  video_frame_rate_limit: 25,
  video_duration_limit: 10,
  video_frame_limit: 60,
} as FileLimits;
const accept = (most = 4) => Promise.resolve({ limits, most });

/** A file that Fedis gets as it is */
const image = [0x21, 0xf9, 4, 0, 9, 0, 0, 0].concat([
  0x2c, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 1, 0, 0,
]);
const gif = (name: string) => {
  const head = [...new TextEncoder().encode("GIF89a"), 1, 0, 1, 0, 0, 0, 0];
  return new File([new Uint8Array([...head, ...image, ...image])], name);
};
const wav = (name: string) => {
  const bytes = new Uint8Array(60);
  bytes.set(new TextEncoder().encode("RIFF1234WAVEfmt \x10\0\0\0\x01\0"));
  bytes.set([1, 1, 1, 1, 2, 0, 16, 0], 28);
  bytes.set(new TextEncoder().encode("data"), 36);
  return new File([bytes], name);
};

const accepted = (id: string) => json({ id }, 202);
const processing = () => json({ id: "0", preview_url: null }, 206);
const ready = (id: string) =>
  json({ id, preview_url: `https://fedis.test/media/${id}/1/preview` });

type Answer = (call: Call) => Response | Promise<Response>;
async function start(answer: Answer, asked?: () => boolean) {
  const calls = serve((call) =>
    call.path === "/browser"
      ? opened("b", call.body!["membership"] as string | undefined)
      : answer(call),
  );
  const api = new Connection();
  await api.open("1");
  const save = vi.fn();
  const files = new Files(api, save, asked);
  const seen = () =>
    calls
      .filter(({ path }) => path !== "/browser")
      .map(({ method, path }) => `${method} ${path}`);
  return { api, files, calls, save, seen };
}
const settle = (time = 0) => vi.advanceTimersByTimeAsync(time);
const steps = (files: Files) => files.list.map(({ step }) => step);

/** Accept every upload under the next number and have it ready at once. */
function obliging(): Answer {
  let last = 0;
  return ({ method, path }) =>
    method === "POST"
      ? accepted(String(++last))
      : method === "DELETE"
        ? json({})
        : ready(path.split("/").pop()!);
}

test("a file goes from here to a post one step after the other", async () => {
  const upload = held();
  let polls = 0;
  const { files, calls, save, seen } = await start(({ method }) =>
    method === "POST" ? upload.reply : ++polls < 3 ? processing() : ready("7"),
  );
  expect(await files.add([gif("loop.gif")], accept())).toEqual([]);
  await settle();
  const [one] = files.list as [Attached];
  expect(one).toMatchObject({ step: "sending", progress: 0.5, kind: "gifv" });
  const [, { form, headers, bearer }] = calls as [Call, Call];
  // Nobody learns the name of the file. The browser names the boundary.
  expect((form!.get("file") as File).name).toBe("file");
  expect(headers.has("Content-Type")).toBe(false);
  expect(bearer).toBe("b");
  upload.release(accepted("7"));
  await settle();
  expect(one).toMatchObject({ step: "processing", id: "7" });
  expect(save).toHaveBeenCalled();
  await settle(2000);
  expect(one).toMatchObject({ step: "ready", preview: expect.anything() });
  const poll = "GET /api/v1/media/7";
  expect(seen()).toEqual(["POST /api/v2/media", poll, poll, poll]);
  await settle(60_000);
  expect(seen()).toHaveLength(4);
});

test("the rules hold for what is there and for what comes", async () => {
  const { files } = await start(obliging());
  const names = ["a", "b", "c", "d", "e"];
  expect(await files.add(names.map(gif), accept())).toEqual([["many", ["e"]]]);
  expect(await files.add([wav("f")], accept(5))).toEqual([["alone", ["f"]]]);
  expect(files.list.map(({ name }) => name)).toEqual(["a", "b", "c", "d"]);
  files.clear(false);
  expect(await files.add([wav("g"), gif("h"), wav("i")], accept())).toEqual([
    ["alone", ["h", "i"]],
  ]);
  expect(files.list.map(({ kind }) => kind)).toEqual(["audio"]);
});

test("a server without storage takes nothing", async () => {
  const { files, seen } = await start(obliging());
  const nothing = Promise.resolve({ limits: undefined, most: 0 });
  expect(await files.add([gif("a"), wav("b")], nothing)).toEqual([
    ["storage", ["a", "b"]],
  ]);
  expect(files.list).toEqual([]);
  expect(seen()).toEqual([]);
});

test("nothing reaches a draft that has taken the place of another", async () => {
  const { files, seen } = await start(obliging());
  // The limits are not there yet.
  let release!: () => void;
  const limited = new Promise<void>((done) => (release = done)).then(() =>
    accept(),
  );
  const early = files.add([gif("a")], limited);
  expect(files.adding).toBe(1);
  files.clear(false);
  expect(files.adding).toBe(0);
  // The next draft is waiting for a file of its own.
  const slow = gif("b");
  let read!: () => void;
  const reading = new Promise<void>((done) => (read = done));
  vi.spyOn(slow, "slice").mockReturnValueOnce({
    arrayBuffer: () => reading.then(() => new ArrayBuffer(12)),
  } as Blob);
  const late = files.add([slow, gif("c")], accept());
  release();
  expect(await early).toEqual([]);
  expect(files.adding).toBe(1);
  files.clear(false);
  read();
  expect(await late).toEqual([]);
  expect(files.adding).toBe(0);
  await settle();
  expect(files.list).toEqual([]);
  expect(seen()).toEqual([]);

  // Without limits somebody hears why, unless the draft is gone as well.
  const lost = () => Promise.reject(new Error("lost"));
  await expect(files.add([gif("d")], lost())).rejects.toThrow("lost");
  expect(files.adding).toBe(0);
  const given = files.add([gif("d")], lost());
  files.clear(false);
  expect(await given).toEqual([]);
});

test("only one file leaves at a time", async () => {
  const waiting: ReturnType<typeof held>[] = [];
  const { files } = await start(({ method, path }) => {
    if (method !== "POST") return ready(path.split("/").pop()!);
    const upload = held();
    waiting.push(upload);
    return upload.reply;
  });
  await files.add([gif("a"), gif("b")], accept());
  await settle();
  expect(steps(files)).toEqual(["sending", "preparing"]);
  waiting[0]!.release(accepted("1"));
  await settle();
  expect(steps(files)).toEqual(["ready", "sending"]);
  // One that fails does not hold up the next.
  waiting[1]!.release(empty(503));
  await settle();
  expect(steps(files)).toEqual(["ready", "failed"]);
  await files.add([gif("c")], accept());
  await settle();
  expect(waiting).toHaveLength(3);
});

test("a cancelled upload leaves nothing behind", async () => {
  const uploads = [held(), held()];
  let next = 0;
  const { files, calls, seen } = await start(({ method }) =>
    method === "POST" ? uploads[next++]!.reply : json({}),
  );
  // Fedis gets only a part and drops it.
  await files.add([gif("a")], accept());
  await settle();
  files.remove(files.list[0]!);
  await settle();
  expect(calls[1]!.aborted).toBe(true);
  // Everything has left. Fedis has the file and only the answer names it.
  await files.add([gif("b")], accept());
  await settle();
  calls[2]!.sent!();
  files.remove(files.list[0]!);
  await settle();
  expect(calls[2]!.aborted).toBeUndefined();
  uploads[1]!.release(accepted("8"));
  await settle(10_000);
  const upload = "POST /api/v2/media";
  expect(seen()).toEqual([upload, upload, "DELETE /api/v1/media/8"]);
  expect(files.list).toEqual([]);
});

test("another attempt continues where the last one ended", async () => {
  let answers: Answer[] = [];
  const { files, seen } = await start((call) => answers.shift()!(call));
  const full = () => empty(507);
  const cases: [Answer, string, boolean][] = [
    [lost, "unreachable", true],
    [full, "full", true],
    [() => empty(429, { "Retry-After": "9" }), "limited", true],
    [() => empty(403), "denied", false],
  ];
  for (const [answer, kind, repeatable] of cases) {
    answers = [answer];
    await files.add([gif("a")], accept());
    await settle();
    const one = files.list[0]!;
    expect(one).toMatchObject({ step: "failed", repeatable });
    expect(one.reason).toMatchObject({ kind });
    if (repeatable) {
      answers = [() => accepted("5"), () => empty(500, { "Retry-After": "9" })];
      files.retry(one);
      await settle();
      expect(one).toMatchObject({ step: "failed", id: "5", repeatable });
      // The file has arrived. Nobody sends it again.
      answers = [() => ready("5")];
      files.retry(one);
      await settle();
      expect(one).toMatchObject({ step: "ready", reason: undefined });
    }
    answers = [() => json({})];
    files.remove(one);
    await settle();
  }
  expect(seen().filter((one) => one.startsWith("POST"))).toHaveLength(7);
  // Fedis could not process it. The same file fails again.
  answers = [() => accepted("6"), () => empty(422), () => json({})];
  await files.add([gif("a")], accept());
  await settle();
  const [one] = files.list as [Attached];
  expect(one).toMatchObject({ reason: "rejected", repeatable: false });
  files.remove(one);
  await settle();
  expect(seen().pop()).toBe("DELETE /api/v1/media/6");
});

test("a reload continues with files that had arrived", async () => {
  let gone = 404;
  const { files, seen } = await start(({ path }) =>
    path.endsWith("/1") ? ready("1") : empty(gone, { "Retry-After": "9" }),
  );
  const kept = ["1", "2", undefined].map((id) => ({
    ...{ name: "a", kind: "image" as const, description: "Sun", id },
  }));
  files.restore(kept, false);
  await settle();
  expect(files.kept).toEqual(kept);
  expect(files.list.map(({ reason }) => reason)).toEqual([
    ...[undefined, "gone", "interrupted"],
  ]);
  // After a lost answer the second one is probably in the post.
  files.restore(kept.slice(0, 2), true);
  await settle();
  expect(steps(files)).toEqual(["ready", "ready"]);
  // Now Fedis has refused that post, so it is not.
  await files.check();
  expect(files.list.map(({ reason }) => reason)).toEqual([undefined, "gone"]);
  expect(seen().every((one) => one.startsWith("GET"))).toBe(true);
  // A server that does not answer says nothing about the file.
  gone = 500;
  files.restore(kept.slice(1, 2), true);
  await settle();
  expect(files.list[0]).toMatchObject({ step: "failed", repeatable: true });
});

test("a published file is sent again for another post", async () => {
  const { files, seen } = await start(obliging());
  await files.add([gif("a"), gif("b")], accept());
  await settle();
  files.renew(["1"]);
  await settle();
  expect(files.kept.map(({ id }) => id)).toEqual(["3", "2"]);
  expect(seen().some((one) => one.startsWith("DELETE"))).toBe(false);
  files.clear(true);
  await settle();
  expect(seen().some((one) => one.startsWith("DELETE"))).toBe(false);
});

test("files change places", async () => {
  const { files, seen } = await start(obliging());
  await files.add(["a", "b", "c"].map(gif), accept());
  await settle();
  const [a, , c] = files.list as [Attached, Attached, Attached];
  const names = () => files.list.map(({ name }) => name).join("");
  files.move(a, 1);
  expect(names()).toBe("bac");
  files.move(c, -1);
  expect(names()).toBe("bca");
  files.clear(false);
  await settle();
  expect(seen().filter((one) => one.startsWith("DELETE"))).toHaveLength(3);
});

test("no file reaches another profile", async () => {
  const upload = held();
  const { api, files, calls } = await start(({ method }) =>
    method === "POST" ? upload.reply : processing(),
  );
  await files.add([gif("a"), gif("b")], accept());
  await settle();
  await api.open("3");
  const before = calls.length;
  await settle(60_000);
  files.retry(files.list[1]!);
  files.remove(files.list[0]!);
  await settle(60_000);
  expect(calls).toHaveLength(before);
});

test("only silence ends an upload, not a slow connection", async () => {
  const { files, calls } = await start(() => new Promise(() => {}));
  await files.add([gif("a")], accept());
  await settle(19_000);
  calls[1]!.sent!();
  await settle(19_000);
  expect(files.list[0]).toMatchObject({ step: "sending", progress: 1 });
  await settle(2000);
  expect(files.list[0]!.reason).toMatchObject({ kind: "unreachable" });
  expect(calls[1]!.aborted).toBe(true);
});

test("a poll keeps files out, also one that comes while they are read", async () => {
  let asked = false;
  const { files, seen } = await start(obliging(), () => asked);
  expect(files.any).toBe(false);
  const adding = files.add([gif("a.gif")], accept());
  expect(files.any).toBe(true);
  asked = true;
  expect(await adding).toEqual([["poll", ["a.gif"]]]);
  expect(files.any).toBe(false);
  asked = false;
  expect(await files.add([gif("a.gif")], accept())).toEqual([]);
  expect(files.any).toBe(true);
  await settle();
  expect(seen()).toContain("POST /api/v2/media");
});

test("published files stay with Fedis, and sound or video stays alone", async () => {
  const { files, seen } = await start(obliging());
  const published = (type: "image" | "audio" | "video") =>
    files.open([
      {
        ...{ id: "5", type, url: "", preview_url: "/small" },
        ...{ description: null, meta: {} },
      },
    ]);
  for (const type of ["audio", "video"] as const) {
    published(type);
    expect(await files.add([gif("a")], accept())).toEqual([["alone", ["a"]]]);
  }
  published("image");
  expect(await files.add([wav("b")], accept())).toEqual([["alone", ["b"]]]);
  expect(files.kept).toEqual([
    {
      ...{ id: "5", name: "", kind: "image", description: "" },
      ...{ published: true, preview: "/small" },
    },
  ]);
  await files.check();
  files.remove(files.list[0]!);
  published("image");
  files.clear(false);
  await settle();
  expect(seen()).toEqual([]);
});

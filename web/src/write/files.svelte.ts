import type { Connection } from "../api/connection.svelte.ts";
import type { Attachment, FileLimits } from "../api/entities.ts";
import { Failure, isFailure } from "../api/failure.ts";
import { retire, upload, uploaded } from "../api/writing.ts";
import {
  convert,
  examine,
  type Obstacle,
  type Prepared,
  Refused,
} from "./convert.ts";

/** Why a file cannot go with the post */
export type Reason =
  | Failure
  | Obstacle
  /** Fedis could not process it. */
  | "rejected"
  /** Fedis has deleted it or it belongs to a published post. */
  | "gone"
  /** The page was left before it had arrived. */
  | "interrupted";

/** Why files were not added */
export type Rule = Obstacle | "many" | "alone" | "storage" | "poll";

/** What the server takes. One that stores no files has no limits. */
export interface Accepted {
  limits: FileLimits | undefined;
  /** How many files a post can have */
  most: number;
}

export interface KeptFile {
  /** Empty for the file of a published post */
  name: string;
  /** Other clients can publish more types than this one. */
  kind: Attachment["type"];
  description: string;
  /** Absent until the file has arrived */
  id?: string | undefined;
  /** The post that somebody edits contains it, so it stays with Fedis. */
  published?: boolean;
  /** The picture of a published file */
  preview?: string | undefined;
}

/** Sound and video have a post for themselves. */
const alone = (kind: KeptFile["kind"]) => kind === "audio" || kind === "video";

/** The longest pause before Fedis is asked again, in milliseconds */
const PAUSE = 5000;

/** A file on its way into the post */
export class Attached {
  readonly key = crypto.randomUUID();
  readonly name: string;
  readonly kind: KeptFile["kind"];
  published: boolean;
  description = $state("");
  step = $state<"preparing" | "sending" | "processing" | "ready" | "failed">(
    "preparing",
  );
  /** Which part has left, from 0 to 1 */
  progress = $state(0);
  reason = $state.raw<Reason>();
  /** What Fedis gets. A reload loses it. */
  copy = $state.raw<Blob>();
  /** What this page shows of it */
  small = $state.raw<Blob>();
  /** The address of the picture that Fedis has made */
  preview = $state<string>();
  id: string | undefined;
  leave = new AbortController();

  constructor({
    name,
    kind,
    published = false,
  }: Omit<KeptFile, "description">) {
    this.name = name;
    this.kind = kind;
    this.published = published;
  }

  /** Whether another attempt can help */
  get repeatable(): boolean {
    return (
      (this.copy !== undefined || this.id !== undefined) &&
      isFailure(this.reason, "unreachable", "limited", "full", "expired")
    );
  }
}

/** Do one thing after the other. */
function queue() {
  let last: Promise<unknown> = Promise.resolve();
  return <T>(work: () => Promise<T>): Promise<T> => {
    const next = last.then(work);
    last = next.catch(() => {});
    return next;
  };
}

/** The files of a draft. They go on arriving after their page is left. */
export class Files {
  list = $state.raw<Attached[]>([]);
  /** How many additions are not in the list yet */
  adding = $state(0);
  /** Changes with the draft, so that nothing reaches the next one */
  #round = 0;
  readonly #api: Connection;
  readonly #store: Connection["store"];
  readonly #save: () => void;
  /** Whether the post has a poll. Then it cannot have files. */
  readonly #asked: () => boolean;
  // Four decoded photos do not fit into the memory of a phone.
  readonly #converting = queue();
  // Fedis accepts four files at once from all its members.
  readonly #sending = queue();

  constructor(api: Connection, save: () => void, asked = () => false) {
    this.#api = api;
    this.#store = api.store;
    this.#save = save;
    this.#asked = asked;
  }

  /** Whether there are files or some on their way into the list */
  get any(): boolean {
    return this.list.length > 0 || this.adding > 0;
  }

  get kept(): KeptFile[] {
    return this.list.map(
      ({ name, kind, description, id, published, preview }) => ({
        ...{ name, kind, description, id },
        ...(published && { published, preview }),
      }),
    );
  }

  /**
   * Add what the rules allow as soon as they are known. Return the names of the
   * others by reason. A draft that is given up meanwhile gets nothing.
   */
  async add(
    files: File[],
    accepted: Promise<Accepted>,
  ): Promise<[Rule, string[]][]> {
    const round = this.#round;
    this.adding++;
    try {
      return await this.#admit(files, await accepted, round);
    } catch (error) {
      if (round !== this.#round) return [];
      throw error;
    } finally {
      if (round === this.#round) this.adding--;
    }
  }

  async #admit(
    files: File[],
    { limits, most }: Accepted,
    round: number,
  ): Promise<[Rule, string[]][]> {
    const refused: [Rule, string[]][] = [];
    const refuse = (rule: Rule, { name }: File) => {
      const others = refused.find(([reason]) => reason === rule);
      if (others) others[1].push(name);
      else refused.push([rule, [name]]);
    };
    for (const file of files) {
      if (!limits) {
        refuse("storage", file);
        continue;
      }
      if (this.#asked()) {
        refuse("poll", file);
        continue;
      }
      try {
        const kind = await examine(file, limits);
        if (round !== this.#round) return [];
        const { list } = this;
        if (list.length >= most) refuse("many", file);
        else if (list.length && (alone(kind) || alone(list[0]!.kind))) {
          refuse("alone", file);
        } else {
          const one = new Attached({ name: file.name, kind });
          this.list = [...list, one];
          void this.#deliver(one, () =>
            kind === "image"
              ? convert(file, limits)
              : Promise.resolve({ copy: file }),
          );
        }
      } catch (error) {
        refuse(error instanceof Refused ? error.obstacle : "unreadable", file);
      }
    }
    this.#save();
    return refused;
  }

  /** Continue with what a reload has left. `sent` files can be in a post. */
  restore(kept: KeptFile[], sent: boolean): void {
    this.list = kept.map((file) => {
      const one = new Attached(file);
      one.description = file.description;
      one.id = file.id;
      if (one.published) {
        one.preview = file.preview;
        one.step = "ready";
      } else if (one.id) void this.#deliver(one, undefined, sent);
      else this.#fail(one, "interrupted");
      return one;
    });
  }

  /** Begin with the files of a published post. */
  open(files: Attachment[]): void {
    const kept = files.map(({ id, type, description, preview_url }) => ({
      ...{ id, name: "", kind: type, description: description ?? "" },
      ...{ published: true, preview: preview_url ?? undefined },
    }));
    this.restore(kept, false);
  }

  /** An edit has arrived. The post contains these files from now on. */
  settle(): void {
    for (const one of this.list) one.published ||= one.id !== undefined;
  }

  retry(one: Attached): void {
    void this.#deliver(one);
  }

  /** Put a file one place earlier or later. */
  move(one: Attached, by: -1 | 1): void {
    const list = this.list.filter((other) => other !== one);
    list.splice(this.list.indexOf(one) + by, 0, one);
    this.list = list;
  }

  remove(one: Attached): void {
    this.list = this.list.filter((other) => other !== one);
    one.leave.abort();
    this.#retire(one);
  }

  /** Take all files away. Fedis keeps those that belong to a post. */
  clear(published: boolean): void {
    const { list } = this;
    this.list = [];
    this.#round++;
    this.adding = 0;
    for (const one of list) {
      one.leave.abort();
      if (!published) this.#retire(one);
    }
  }

  /** Fedis has refused the post. Perhaps a file is not there any more. */
  async check(): Promise<void> {
    await Promise.all(
      this.list.map(async (one) => {
        const { id } = one;
        if (!id || one.published || one.step !== "ready") return;
        try {
          const { signal } = one.leave;
          await this.#ask(() => uploaded(this.#api, id, { signal }));
        } catch (error) {
          if (isFailure(error, "missing")) this.renew([id]);
        }
      }),
    );
  }

  /** A file belongs to one post only. Another one needs it again. */
  renew(ids: string[]): void {
    for (const one of this.list) {
      if (!one.id || !ids.includes(one.id)) continue;
      one.id = one.preview = undefined;
      one.published = false;
      if (one.copy) void this.#deliver(one);
      else this.#fail(one, "gone");
    }
    this.#save();
  }

  /** Take a file from wherever it is until a post can contain it. */
  async #deliver(
    one: Attached,
    prepare?: () => Promise<Prepared>,
    sent = false,
  ): Promise<void> {
    one.leave = new AbortController();
    const { signal } = one.leave;
    one.reason = undefined;
    try {
      if (!one.id) {
        one.step = "preparing";
        if (!one.copy) {
          const { copy, small } = await this.#converting(() => {
            signal.throwIfAborted();
            return prepare!();
          });
          one.copy = copy;
          one.small = small;
        }
        await this.#sending(() => this.#send(one, one.copy!, signal));
      }
      one.step = "processing";
      one.preview = await this.#processed(one.id!, signal);
      one.step = "ready";
    } catch (error) {
      if (error instanceof Refused) this.#fail(one, error.obstacle);
      else if (isFailure(error, "refused")) this.#fail(one, "rejected");
      // The next attempt to publish finds the post that contains the file.
      else if (isFailure(error, "missing") && sent) one.step = "ready";
      else if (isFailure(error, "missing")) this.#fail(one, "gone");
      else {
        const failure = error instanceof Failure ? error : undefined;
        this.#fail(one, failure ?? new Failure("unreachable"));
      }
    }
  }

  #fail(one: Attached, reason: Reason): void {
    one.reason = reason;
    one.step = "failed";
  }

  /** Once everything has left, only the answer tells which file to retire. */
  async #send(one: Attached, copy: Blob, signal: AbortSignal): Promise<void> {
    signal.throwIfAborted();
    one.progress = 0;
    one.step = "sending";
    const request = new AbortController();
    signal.addEventListener("abort", () => {
      if (one.progress < 1) request.abort(signal.reason);
    });
    one.id = await this.#ask(() =>
      upload(this.#api, copy, {
        signal: request.signal,
        progress: (part) => (one.progress = part),
      }),
    );
    if (signal.aborted) this.#retire(one);
    signal.throwIfAborted();
    this.#save();
  }

  async #processed(id: string, signal: AbortSignal) {
    for (let pause = PAUSE / 20; ; pause = Math.min(pause * 2, PAUSE)) {
      const file = await this.#ask(() => uploaded(this.#api, id, { signal }));
      if (file) return file.preview_url ?? undefined;
      await new Promise((done) => setTimeout(done, pause));
    }
  }

  #retire({ id, published }: Attached): void {
    // Without an answer Fedis deletes it after a day.
    if (id && !published)
      this.#ask(() => retire(this.#api, id)).catch(() => {});
  }

  /** Never ask as another profile, which may act for this tab by now. */
  #ask<T>(request: () => Promise<T>): Promise<T> {
    return this.#api.store === this.#store
      ? request()
      : Promise.reject(new Failure("signed-out"));
  }
}

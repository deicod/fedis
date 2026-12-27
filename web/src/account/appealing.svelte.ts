import { SvelteDate, SvelteMap } from "svelte/reactivity";
import * as api from "../api/appealing.ts";
import type { Notice } from "../api/appealing.ts";
import type { Options } from "../api/connection.svelte.ts";
import { isFailure } from "../api/failure.ts";

/** As many characters as Fedis takes */
export const LONGEST = 2000;

/** What became of an appeal. Only `expired` and `unconfirmed` allow another try. */
export type Outcome =
  "sent" | "expired" | "unconfirmed" | "taken" | "late" | "gone";

/**
 * Decisions that somebody reads with a code from an email instead of a login.
 * The code stays in memory, so it ends with the page at the latest.
 */
export class Appealing {
  step = $state.raw<"ask" | "prove" | "read">("ask");
  /** The newest first */
  notices = $state.raw<Notice[]>([]);
  /** There are older ones. */
  more = $state(false);
  /** The code has stopped working. What it has shown stays. */
  expired = $state(false);
  /** Texts that have not been sent during this reading, by decision. */
  readonly drafts = new SvelteMap<string, string>();
  #proof = "";
  /** The read that counts. An appeal makes an earlier one outdated. */
  #turn = 0;

  start(step: "ask" | "prove"): void {
    this.#proof = "";
    this.#turn++;
    this.notices = [];
    this.more = false;
    this.expired = false;
    this.drafts.clear();
    this.step = step;
  }

  async ask(email: string, options?: Options): Promise<void> {
    await api.request(email, options);
    this.step = "prove";
  }

  async prove(code: string, options?: Options): Promise<void> {
    // People copy it with spaces around it.
    const proof = code.replace(/\s/g, "").toLowerCase();
    const found = await api.notices(proof, undefined, options);
    this.#proof = proof;
    this.#turn++;
    this.expired = false;
    this.notices = found;
    this.more = found.length === api.PAGE;
    this.step = "read";
  }

  get(id: string): Notice | undefined {
    return this.notices.find((notice) => notice.id === id);
  }

  async older(options?: Options): Promise<void> {
    const proof = this.#proof;
    const last = this.notices.at(-1)?.id;
    const found = await this.#read(proof, last, options);
    // Another page or the same one again can have arrived meanwhile.
    if (proof !== this.#proof || this.notices.at(-1)?.id !== last) return;
    this.#turn++;
    this.notices = [...this.notices, ...found];
    this.more = found.length === api.PAGE;
  }

  /** Read everything on the page again, for example for the answer to an appeal. */
  async refresh(options?: Options): Promise<void> {
    const proof = this.#proof;
    const turn = ++this.#turn;
    const wanted = this.notices.length;
    let found: Notice[] = [];
    let full: boolean;
    do {
      const next = await this.#read(proof, found.at(-1)?.id, options);
      if (turn !== this.#turn) return;
      found = [...found, ...next];
      full = next.length === api.PAGE;
    } while (full && found.length < wanted);
    this.notices = found;
    this.more = full;
    for (const notice of found) {
      if (!notice.can_appeal) this.drafts.delete(notice.id);
    }
  }

  /** Whoever tries again after a lost answer finds out what became of it. */
  async appeal(id: string, text: string, options?: Options): Promise<Outcome> {
    try {
      await api.submit(this.#proof, id, text, options);
    } catch (error) {
      if (isFailure(error, "missing")) return this.#explain(id, options);
      if (isFailure(error, "unreachable")) return "unconfirmed";
      throw error;
    }
    this.#replace(id, {
      ...this.get(id)!,
      can_appeal: false,
      submitted_at: new SvelteDate().toISOString(),
      message: text,
    });
    this.drafts.delete(id);
    return "sent";
  }

  /** Fedis refuses with one answer, whatever the reason. The notice tells more. */
  async #explain(id: string, options?: Options): Promise<Outcome> {
    let found: Notice[];
    try {
      found = await this.#read(this.#proof, String(BigInt(id) + 1n), options);
    } catch (error) {
      if (isFailure(error, "missing")) return "expired";
      if (isFailure(error, "unreachable")) return "unconfirmed";
      throw error;
    }
    const notice = found.find((one) => one.id === id);
    this.#replace(id, notice);
    if (!notice) {
      this.drafts.delete(id);
      return "gone";
    }
    if (notice.message === null) return notice.submitted_at ? "taken" : "late";
    this.drafts.delete(id);
    return "sent";
  }

  #replace(id: string, by: Notice | undefined): void {
    this.#turn++;
    this.notices = this.notices.flatMap((notice) =>
      notice.id === id ? (by ?? []) : notice,
    );
  }

  async #read(
    proof: string,
    before?: string,
    options?: Options,
  ): Promise<Notice[]> {
    try {
      return await api.notices(proof, before, options);
    } catch (error) {
      if (isFailure(error, "missing") && proof === this.#proof) {
        this.expired = true;
      }
      throw error;
    }
  }
}

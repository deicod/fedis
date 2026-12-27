import { SvelteMap, SvelteSet } from "svelte/reactivity";
import type { Connection } from "../api/connection.svelte.ts";
import type { Account, Instance } from "../api/entities.ts";
import { Failure, isFailure } from "../api/failure.ts";
import { instance, page, post, profilePosts } from "../api/reading.ts";
import {
  type Category,
  LONGEST_COMMENT,
  MOST,
  report,
} from "../api/reporting.ts";

type Person = Pick<Account, "id" | "acct">;

/** Look at this many pages without new posts before somebody asks again. */
const PASSED = 3;

type Request = "rules" | "posts" | "report";

/** What keeps a report from leaving. The page names it and takes the focus there. */
export type Problem = "reason" | "rules" | "comment";

/**
 * One report until it has arrived. It contains exactly what the page shows, so
 * a post that disappears leaves it at once.
 */
export class Report {
  readonly #api: Connection;
  readonly person: Person;
  /** The server of a remote person */
  readonly host: string | undefined;

  category = $state<Category>();
  /** The rules of this server. Without any of them nobody can break one. */
  offered = $state.raw<Instance["rules"]>();
  readonly rules = new SvelteSet<string>();
  comment = $state("");
  forward = $state(false);

  /** Posts to choose from, the reported one first */
  #offered = $state.raw<string[]>([]);
  readonly #chosen = new SvelteSet<string>();
  #older = $state<string>();
  /** Fedis knows no more posts. */
  end = $state(false);

  /** The requests without an answer */
  readonly waiting = new SvelteSet<Request>();
  /** Why each of them failed last */
  readonly failures = new SvelteMap<Request, Failure>();
  /** The last attempt found out that something is gone. Nothing was sent. */
  changed = $state(false);
  /** Whether it is on its way to the other server, once the staff here has it */
  sent = $state.raw<{ forwarded: boolean | undefined }>();

  constructor(api: Connection, person: Person, end: AbortSignal) {
    this.#api = api;
    this.person = person;
    this.host = person.acct.split("@")[1];
    api.store.hold(() => ({ posts: this.#offered, people: [person.id] }), end);
  }

  /** The posts on the page that still exist */
  get posts(): string[] {
    return this.#offered.filter((id) => this.#api.store.post(id));
  }

  /** The selected ones among them */
  get selected(): string[] {
    return this.posts.filter((id) => this.#chosen.has(id));
  }

  /** How many selected posts have disappeared */
  get gone(): number {
    return this.#chosen.size - this.selected.length;
  }

  get full(): boolean {
    return this.selected.length >= MOST;
  }

  /** How many characters the comment is too long */
  get excess(): number {
    return Math.max(0, [...this.comment].length - LONGEST_COMMENT);
  }

  get problem(): Problem | undefined {
    if (!this.category) return "reason";
    if (this.category === "violation" && !this.rules.size) return "rules";
    return this.excess ? "comment" : undefined;
  }

  has = (id: string): boolean => this.#chosen.has(id);

  choose(id: string, on = true): void {
    if (!on) this.#chosen.delete(id);
    else if (!this.full) this.#chosen.add(id);
  }

  /** Select the post that somebody wants to report. It stands first. */
  begin(id: string): void {
    this.#offered = [id, ...this.#offered.filter((one) => one !== id)];
    this.choose(id);
  }

  readRules = (): Promise<void> =>
    this.#load("rules", async () => {
      this.offered = (await instance(this.#api)).rules;
      if (!this.offered.length && this.category === "violation") {
        this.category = undefined;
      }
    });

  /**
   * Offer the next posts of this person. An empty page is not the end, because
   * Fedis can still be searching. Only a page without a way on is.
   */
  morePosts = (): Promise<void> =>
    this.#load("posts", async () => {
      for (let n = 0; n < PASSED && !this.end; n++) {
        const { ids, older } = await (this.#older
          ? page(this.#api, this.#older)
          : profilePosts(this.#api, this.person.id, "written"));
        const known = this.#offered;
        const fresh = ids.filter((id) => !known.includes(id));
        this.#offered = [...known, ...fresh];
        this.#older = older;
        this.end = !older;
        if (fresh.length) return;
      }
    });

  /** Send what the page shows. Afterwards `sent` or a failure says how it went. */
  send = (): Promise<void> =>
    this.#load("report", async () => {
      this.changed = false;
      const { person, category, host, selected, gone } = this;
      if (this.problem || !category) return;
      const forward = this.forward && !!host;
      try {
        const forwarded = await report(this.#api, {
          account_id: person.id,
          category,
          // The rules leave the page as soon as another reason is chosen.
          rule_ids: category === "violation" ? [...this.rules] : [],
          status_ids: selected,
          comment: this.comment,
          forward,
        });
        this.sent = { forwarded: forward ? forwarded : undefined };
      } catch (error) {
        if (!isFailure(error, "missing")) throw error;
        // Fedis does not say what is missing. The posts themselves tell.
        await Promise.allSettled(selected.map((id) => post(this.#api, id)));
        if (this.gone === gone) throw error;
        this.changed = true;
      }
    });

  async #load(name: Request, work: () => Promise<void>): Promise<void> {
    if (this.waiting.has(name)) return;
    this.waiting.add(name);
    this.failures.delete(name);
    try {
      await work();
    } catch (error) {
      if (error instanceof DOMException) return;
      if (!(error instanceof Failure)) throw error;
      this.failures.set(name, error);
    } finally {
      this.waiting.delete(name);
    }
  }
}

let kept: { report: Report; end: () => void } | undefined;

/**
 * The report of somebody. Until it has arrived it survives its dialog, so
 * closing that by accident loses no words. It ends with the profile that
 * writes it or with a report of somebody else.
 */
export function reportOf(
  api: Connection,
  person: Person,
  leave: AbortSignal,
): Report {
  if (kept?.report.person.id === person.id && !kept.report.sent) {
    return kept.report;
  }
  kept?.end();
  const needed = new AbortController();
  const report = new Report(api, person, needed.signal);
  const mine = { report, end };
  function end() {
    needed.abort();
    if (kept === mine) kept = undefined;
  }
  leave.addEventListener("abort", end, { signal: needed.signal });
  kept = mine;
  return report;
}

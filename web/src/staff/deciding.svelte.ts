import { SvelteDate, SvelteSet } from "svelte/reactivity";
import type {
  Case,
  Decision,
  Evidence,
  Judged,
  Kind,
  Login,
  PostDecision,
  Subject,
} from "../api/cases.ts";
import { isFailure } from "../api/failure.ts";
import type { Desk } from "../api/staff.ts";
import type { Cases, Decided } from "./cases.svelte.ts";

/** `close` decides nothing about the profile. */
export type Choice = "close" | Kind;

/** From the mildest decision to the hardest one */
export const CHOICES: readonly Choice[] = [
  ...(["close", "none", "mark_as_sensitive", "delete", "sensitive"] as const),
  ...(["silence", "suspend", "disable"] as const),
];

/** Characters in a private note */
export const NOTE = 1000;

export const aboutPosts = (choice: Choice): choice is PostDecision =>
  choice === "delete" || choice === "mark_as_sensitive";

/** What has become of a decision about one or more posts */
export interface Outcome {
  /** How many decisions Fedis has taken */
  made: number;
  /**
   * What has changed since somebody has read it. The page shows it now. An own
   * decision has `arrived` although its answer got lost.
   */
  newer?: "case" | "reach" | "arrived";
  /** Why it did not go on */
  error?: unknown;
  /** The case as the page shows it. Closing goes on from there. */
  revision?: number;
}

interface Sent {
  decision: Decided;
  revision: number;
  post: string | undefined;
}

type Asking = { signal?: AbortSignal; quiet?: boolean };

/** Whether a login can still be frozen */
export const free = ({ state }: Login) => state !== "disabled";

const holds = ({ lifted_at }: Decision) => lifted_at === null;

/** One decision about a case before and while it is taken */
export class Deciding {
  readonly #cases: Cases;
  readonly #id: string;
  /** The profile with earlier decisions, as this page has read it */
  about = $state.raw<Judged>();
  /** The staff rights cover no decision about the profile itself. */
  barred = $state(false);
  choice = $state<Choice>("close");
  /** Only staff read it. */
  note = $state("");
  readonly posts = new SvelteSet<string>();
  login = $state<string>();
  /** Every profile that this login acts for */
  reach = $state.raw<Subject[]>();
  #seen: Case | undefined;
  /** The revision of the case that `about` belongs to */
  #asOf = 0;
  /** A request without an answer. Sent again word for word, it counts once. */
  #unsure: Sent | undefined;
  /** Decisions of this page about posts, also for those who can read none */
  readonly #taken = new SvelteSet<string>();

  constructor(cases: Cases, id: string) {
    this.#cases = cases;
    this.#id = id;
  }

  /** Whoever leaves the page takes the case out of the queue's memory. */
  get #case(): Case {
    return (this.#seen = this.#cases.get(this.#id) ?? this.#seen!);
  }

  /**
   * The revision that everything on the page belongs to. The queue can know of a
   * newer one already, but nobody has seen what that has changed.
   */
  get #read(): number {
    return this.about ? this.#asOf : this.#case.revision;
  }

  get logins(): Login[] {
    return this.about?.logins ?? [];
  }

  get excess(): number {
    return Math.max(0, [...this.note].length - NOTE);
  }

  /** What this page can offer. Fedis checks every right once more. */
  offers(kept: Record<string, Evidence>): Choice[] {
    const local = !this.#case.target_account.domain;
    return CHOICES.filter((choice) => {
      if (choice === "close") return true;
      if (aboutPosts(choice)) return this.eligible(choice, kept).length > 0;
      if (!this.about) return false;
      if (choice === "disable") return local && this.logins.some(free);
      return local || choice !== "none";
    });
  }

  /** Reported posts that such a decision can be about */
  eligible(choice: PostDecision, kept: Record<string, Evidence>): string[] {
    const { status_ids, statuses } = this.#case;
    return status_ids.filter((id) => {
      const now = statuses.find((status) => status.id === id);
      const then = kept[id];
      // The original of a boost belongs to somebody else.
      if (now?.reblog || then?.evidence.boost_of_id) return false;
      if (this.#decided("delete", id)) return false;
      if (choice === "delete") return true;
      if (this.#decided(choice, id)) return false;
      // Nobody knows whether a post has files before it has been opened.
      if (now) return now.media_attachments.length > 0;
      return (
        !then || then.media.length + (then.evidence.documents?.length ?? 0) > 0
      );
    });
  }

  /** Whether staff have removed the post or covered its media */
  #decided = (type: PostDecision, id: string): boolean =>
    this.about?.decisions.some(
      (one) => one.type === type && one.status_id === id && holds(one),
    ) ?? this.#taken.has(`${type} ${id}`);
  removed = (id: string) => this.#decided("delete", id);

  /** Whether the same decision holds already. Both would have to be lifted. */
  get repeated(): boolean {
    const { choice } = this;
    return (
      ["sensitive", "silence", "suspend"].includes(choice) &&
      !!this.about?.decisions.some((one) => one.type === choice && holds(one))
    );
  }

  async load(desk: Desk, options: Asking = {}): Promise<void> {
    const { revision, target_account } = this.#case;
    try {
      const { id } = target_account;
      this.about = await this.#cases.judged(desk, id, options);
      this.#asOf = revision;
      this.barred = false;
    } catch (error) {
      if (!isFailure(error, "missing", "denied")) throw error;
      this.about = undefined;
      this.barred = true;
    }
  }

  /** Choose whom to freeze and see what else this person uses. */
  async pick(desk: Desk, login: string, options: Asking = {}): Promise<void> {
    this.login = login;
    this.reach = undefined;
    const { id } = this.#case.target_account;
    const found = await this.#cases.reach(desk, id, login, options);
    // Somebody has chosen another one meanwhile.
    if (this.login === login) this.reach = found;
  }

  /** Take what has been chosen. Several posts are several decisions. */
  async take(desk: Desk, kept: Record<string, Evidence>): Promise<Outcome> {
    let made = 0;
    try {
      const { choice } = this;
      if (choice === "close") {
        // Closing must not hide what has been decided meanwhile.
        const newer = await this.#news(desk);
        return newer ? { made, newer } : { made, revision: this.#read };
      }
      const targets = aboutPosts(choice)
        ? this.eligible(choice, kept).filter((id) => this.posts.has(id))
        : [undefined];
      // Never go on as if this had been decided.
      if (!targets.length) return { made, newer: "case" };
      for (const post of targets) {
        const newer = await this.#send(desk, choice, post);
        if (newer) return { made, newer };
        made++;
        if (post) this.posts.delete(post);
      }
      this.choice = "close";
      this.note = "";
      this.posts.clear();
      this.login = this.reach = undefined;
      return { made, revision: this.#read };
    } catch (error) {
      return { made, error };
    }
  }

  /** Whatever has changed meanwhile comes back and stops the decision. */
  async #send(
    desk: Desk,
    type: Kind,
    post?: string,
  ): Promise<Outcome["newer"]> {
    const text = this.note.trim();
    const { target_account } = this.#case;
    const freeze = type === "disable";
    const decision: Decided = {
      path: post ? `/statuses/${post}` : `/accounts/${target_account.id}`,
      body: {
        type,
        ...(text && { text }),
        ...(freeze && {
          user_id: this.login!,
          confirm_profiles: this.reach!.map(({ id }) => id).join(","),
        }),
      },
    };
    const same = JSON.stringify(decision);
    const again = JSON.stringify(this.#unsure?.decision) === same;
    const newer = again ? undefined : await this.#news(desk);
    if (newer) return newer;
    const revision = again ? this.#unsure!.revision : this.#read;
    try {
      await this.#make(desk, { decision, revision, post });
      return undefined;
    } catch (error) {
      if (!isFailure(error, "refused", "missing", "denied")) throw error;
      await this.#cases.read(desk, this.#id);
      await this.load(desk);
      // Otherwise Fedis has refused something else than an old revision.
      if (this.#case.revision !== revision) return "case";
      if (freeze && (await this.#grown(desk))) return "reach";
      throw error;
    }
  }

  /** Send a decision and remember it until Fedis has answered. */
  async #make(desk: Desk, sent: Sent): Promise<void> {
    const { decision, revision, post } = sent;
    const { type, text = "", user_id = null } = decision.body;
    this.#unsure = sent;
    try {
      const made = await this.#cases.decide(desk, this.#id, decision, revision);
      this.#asOf = made.revision;
      this.#seen = { ...this.#case, revision: made.revision };
      this.#remember({
        ...{ id: made.id, type, text, report_id: this.#id, lifted_at: null },
        ...{ status_id: post ?? null, user_id, decided_by_self: true },
        created_at: new SvelteDate().toISOString(),
      });
      if (post) this.#taken.add(`${type} ${post}`);
    } catch (error) {
      if (!isFailure(error, "refused", "missing", "denied")) throw error;
      this.#unsure = undefined;
      throw error;
    }
    this.#unsure = undefined;
  }

  /** Whether the login acts for other profiles than those on the page */
  async #grown(desk: Desk): Promise<boolean> {
    const ids = () => this.reach?.map(({ id }) => id).join();
    const [before, login] = [ids(), this.login!];
    if (!this.logins.some((one) => one.user_id === login && free(one))) {
      return false;
    }
    try {
      await this.pick(desk, login);
    } catch (error) {
      if (isFailure(error, "missing", "denied")) return false;
      throw error;
    }
    return before !== ids();
  }

  /**
   * What has changed since somebody has read the page. The queue can bring a newer
   * revision of the case, and only another look at the profile tells what it was about.
   */
  async #news(desk: Desk): Promise<Outcome["newer"]> {
    const lost = await this.#settle(desk);
    if (lost) return lost;
    const before = this.about;
    if (!before || this.#asOf === this.#case.revision) return undefined;
    await this.load(desk);
    const same = this.about && state(before) === state(this.about);
    return same ? undefined : "case";
  }

  /** What has become of an unanswered decision, also for those who can read none */
  async #settle(desk: Desk): Promise<Outcome["newer"]> {
    const sent = this.#unsure;
    if (!sent) return undefined;
    await this.#cases.read(desk, this.#id);
    if (this.#case.revision === sent.revision) {
      this.#unsure = undefined;
      return undefined;
    }
    let found: Outcome["newer"] = "arrived";
    try {
      // For an older revision Fedis only repeats its answer and decides nothing.
      await this.#make(desk, sent);
    } catch (error) {
      if (!isFailure(error, "refused", "missing", "denied")) throw error;
      found = "case";
    }
    await this.load(desk);
    return found;
  }

  #remember(one: Decision): void {
    if (!this.about) return;
    const { decisions, logins } = this.about;
    this.about = {
      ...this.about,
      decisions: [one, ...decisions.filter(({ id }) => id !== one.id)],
      logins: logins.map((login) =>
        login.user_id === one.user_id
          ? { ...login, state: "disabled", frozen: true }
          : login,
      ),
    };
  }
}

/** Everything about the profile that a decision depends on */
const state = ({ decisions, logins }: Judged) =>
  JSON.stringify([
    decisions.map(({ id, lifted_at }) => [id, lifted_at]),
    logins.map(({ user_id, role, state }) => [user_id, role, state]),
  ]);

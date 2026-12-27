import { SvelteDate, SvelteSet } from "svelte/reactivity";
import type {
  Case,
  Decision,
  Evidence,
  Kind,
  PostDecision,
} from "../api/cases.ts";
import { isFailure } from "../api/failure.ts";
import type { Desk } from "../api/staff.ts";
import type { Cases, Decided } from "./cases.svelte.ts";
import {
  aboutPosts,
  type Asking,
  type Choice,
  CHOICES,
  Choosing,
  holds,
  type Outcome,
  state,
} from "./choosing.svelte.ts";

interface Sent {
  decision: Decided;
  revision: number;
  post: string | undefined;
}

/** One decision about a case before and while it is taken */
export class Deciding extends Choosing {
  readonly #id: string;
  /** The staff rights cover no decision about the profile itself. */
  barred = $state(false);
  #seen: Case | undefined;
  /** The revision of the case that `about` belongs to */
  #asOf = 0;
  /** A request without an answer. Sent again word for word, it counts once. */
  #unsure: Sent | undefined;
  /** Decisions of this page about posts, also for those who can read none */
  readonly #taken = new SvelteSet<string>();

  constructor(cases: Cases, id: string) {
    super(cases);
    this.#id = id;
  }

  /** Whoever leaves the page takes the case out of the queue's memory. */
  get #case(): Case {
    return (this.#seen = this.cases.get(this.#id) ?? this.#seen!);
  }

  /**
   * The revision that everything on the page belongs to. The queue can know of a
   * newer one already, but nobody has seen what that has changed.
   */
  get #read(): number {
    return this.about ? this.#asOf : this.#case.revision;
  }

  protected get profile(): string {
    return this.#case.target_account.id;
  }

  get host(): string | null {
    return this.#case.target_account.domain;
  }

  override offers(kept: Record<string, Evidence>): Choice[] {
    const posts = (["mark_as_sensitive", "delete"] as const).filter(
      (choice) => this.eligible(choice, kept).length,
    );
    return CHOICES.filter(
      (choice) =>
        choice === "close" ||
        posts.some((one) => one === choice) ||
        super.offers(kept).includes(choice),
    );
  }

  /** Reported posts that such a decision can be about */
  override eligible(
    choice: PostDecision,
    kept: Record<string, Evidence>,
  ): string[] {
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

  async load(desk: Desk, options: Asking = {}): Promise<void> {
    const { revision, target_account } = this.#case;
    try {
      const { id } = target_account;
      this.about = await this.cases.judged(desk, id, options);
      this.#asOf = revision;
      this.barred = false;
    } catch (error) {
      if (!isFailure(error, "missing", "denied")) throw error;
      this.about = undefined;
      this.barred = true;
    }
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
      if (!targets.length) return { made, newer: "changed" };
      for (const post of targets) {
        const newer = await this.#send(desk, choice, post);
        if (newer) return { made, newer };
        made++;
        if (post) this.posts.delete(post);
      }
      this.clear();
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
    const decision = this.decision(type, post);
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
      await this.cases.read(desk, this.#id);
      await this.load(desk);
      // Otherwise Fedis has refused something else than an old revision.
      if (this.#case.revision !== revision) return "changed";
      if (type === "disable" && (await this.grown(desk))) return "reach";
      throw error;
    }
  }

  /** Send a decision and remember it until Fedis has answered. */
  async #make(desk: Desk, sent: Sent): Promise<void> {
    const { decision, revision, post } = sent;
    const { type, text = "", user_id = null } = decision.body;
    this.#unsure = sent;
    try {
      const made = await this.cases.decide(desk, this.#id, decision, revision);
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
    return same ? undefined : "changed";
  }

  /** What has become of an unanswered decision, also for those who can read none */
  async #settle(desk: Desk): Promise<Outcome["newer"]> {
    const sent = this.#unsure;
    if (!sent) return undefined;
    await this.cases.read(desk, this.#id);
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
      found = "changed";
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

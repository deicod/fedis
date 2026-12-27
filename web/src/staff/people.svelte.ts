import { SvelteDate } from "svelte/reactivity";
import type { Decision, Subject } from "../api/cases.ts";
import { isFailure } from "../api/failure.ts";
import * as api from "../api/people.ts";
import type { Desk } from "../api/staff.ts";
import type { Store } from "../api/store.ts";
import { PEOPLE } from "../shell/staff.ts";
import type { Cases, Decided } from "./cases.svelte.ts";
import {
  type Asking,
  Choosing,
  holds,
  type Outcome,
  state,
} from "./choosing.svelte.ts";

/** What the list and the profile next to it know of each other */
export class People {
  /** The profile that is open */
  chosen = $state<string>();
  /** As somebody has read it last. The list may be older. */
  seen = $state.raw<Subject>();
  /** The list that somebody has come from */
  address = $state(PEOPLE);
}

/** Another profile, a sign-in and a sign-out bring another store. */
const all = new WeakMap<Store, People>();

export function peopleOf(store: Store): People {
  let people = all.get(store);
  if (!people) all.set(store, (people = new People()));
  return people;
}

interface Sent {
  decision: Decided;
  /** The newest decision that somebody had seen before */
  last: string;
}

/** What staff do about one profile without a case */
export class Acting extends Choosing {
  readonly #people: People;
  protected readonly profile: string;
  /** The last look has failed, and the page shows something older. */
  stale = $state(false);
  /** A request without an answer */
  #unsure: Sent | undefined;

  constructor(cases: Cases, people: People, profile: string) {
    super(cases);
    this.#people = people;
    this.profile = profile;
  }

  get host(): string | null {
    return this.about?.domain || null;
  }

  async load(desk: Desk, options: Asking = {}): Promise<void> {
    try {
      this.about = await this.cases.judged(desk, this.profile, options);
      this.stale = false;
    } catch (error) {
      this.stale = !!this.about;
      throw error;
    }
    this.#people.seen = this.about;
  }

  /** Decide what has been chosen, once and only for what is on the page. */
  async take(desk: Desk): Promise<Outcome> {
    const { choice } = this;
    if (choice === "close") return { made: 0 };
    try {
      const decision = this.decision(choice);
      const before = this.#unsure;
      if (before) {
        // It can have arrived. Fedis takes it no more after a newer decision.
        await this.load(desk);
        this.#unsure = undefined;
        if (this.#arrived(before)) return this.#found(before, decision);
        if (this.about!.last_decision !== before.last) {
          return { made: 0, newer: "changed" };
        }
      }
      return await this.#send(desk, { decision, last: this.#last });
    } catch (error) {
      return { made: 0, error };
    }
  }

  /**
   * Lift one decision. False if that had happened before, through a colleague
   * or a request whose answer got lost.
   */
  async lift(desk: Desk, decision: Decision): Promise<boolean> {
    try {
      await this.cases.work(desk, (bearer) =>
        api.lift(bearer, this.profile, decision),
      );
    } catch (error) {
      if (!isFailure(error, "missing", "denied")) throw error;
      await this.load(desk);
      const now = this.about!.decisions.find(({ id }) => id === decision.id);
      if (now && holds(now)) throw error;
      return false;
    }
    // It counts, whatever becomes of the next look at the profile.
    const { about } = this;
    const lifted_at = new SvelteDate().toISOString();
    this.about = about && {
      ...about,
      decisions: about.decisions.map((one) =>
        one.id === decision.id ? { ...one, lifted_at } : one,
      ),
    };
    return true;
  }

  get #last(): string {
    return this.about!.last_decision;
  }

  async #send(desk: Desk, sent: Sent): Promise<Outcome> {
    const { decision, last } = sent;
    const before = this.about!;
    this.#unsure = sent;
    try {
      await this.cases.work(desk, (bearer) =>
        api.decideAlone(bearer, decision.path, decision.body, last),
      );
    } catch (error) {
      // Closing the login changes nothing.
      if (error instanceof DOMException) this.#unsure = undefined;
      if (!isFailure(error, "refused", "missing", "denied")) throw error;
      this.#unsure = undefined;
      await this.load(desk);
      if (state(before) !== state(this.about!)) {
        return { made: 0, newer: "changed" };
      }
      if (decision.body.type === "disable" && (await this.grown(desk))) {
        return { made: 0, newer: "reach" };
      }
      throw error;
    }
    this.#unsure = undefined;
    this.clear();
    return { made: 1 };
  }

  /** Whether an unanswered decision is among those on the page */
  #arrived({ decision, last }: Sent): boolean {
    const { type, text = "", user_id = null } = decision.body;
    return this.about!.decisions.some(
      (one) =>
        Number(one.id) > Number(last) &&
        one.decided_by_self &&
        !one.report_id &&
        one.type === type &&
        one.text === text &&
        one.user_id === user_id,
    );
  }

  #found(before: Sent, now: Decided): Outcome {
    if (JSON.stringify(before.decision) !== JSON.stringify(now)) {
      return { made: 0, newer: "arrived" };
    }
    this.clear();
    return { made: 1 };
  }
}

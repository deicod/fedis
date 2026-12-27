import { answer } from "../api/alerts.ts";
import type { Connection } from "../api/connection.svelte.ts";
import type { Account, Relationship } from "../api/entities.ts";
import { Failure, isFailure } from "../api/failure.ts";
import type { Live } from "../api/live.svelte.ts";
import { relationships } from "../api/reading.ts";
import { type Command, relate } from "../api/relating.ts";
import { notices } from "../shell/notices.svelte.ts";
import { preferences } from "../shell/preferences.svelte.ts";
import { explain } from "../words/failures.ts";
import { relating as words } from "../words/relating.ts";
import { exact } from "../words/time.ts";

/** Whom a command is about. It outlives the page, because of the undo. */
export type Person = Pick<Account, "id" | "acct" | "locked">;

/** Another server often answers a request within seconds. Look this often. */
const LOOKS = [2000, 8000];

export const until = (end: string | null | undefined) =>
  end ? exact(end, preferences.language) : undefined;

/**
 * The commands for other people. Each says what it has done and offers to undo
 * exactly that. Every page then shows what follows from it.
 */
export class Relating {
  readonly #api: Connection;
  readonly #live: Live | undefined;
  readonly #profile: string;

  constructor(api: Connection, live: Live | undefined) {
    this.#api = api;
    this.#live = live;
    this.#profile = api.session!.acting!.account.acct;
  }

  /** Why this member cannot do it. Muting needs the same right as blocking. */
  refusal(
    right: "manage_follows" | "manage_blocks" | "submit_reports",
  ): string | undefined {
    return this.#api.allows(right)
      ? undefined
      : explain(new Failure("denied"), preferences.language, {
          profile: this.#profile,
        });
  }

  async follow(person: Person, notify?: boolean): Promise<void> {
    const now = await this.#run(
      person,
      { name: "follow", ...(notify !== undefined && { notify }) },
      ({ following }) => words().did[following ? "follow" : "ask"](person.acct),
      () => this.unfollow(person),
    );
    if (now?.requested && !person.locked) void this.#await(person);
  }

  /** End a follow or withdraw a request. */
  async unfollow(person: Person): Promise<void> {
    const before = this.#now(person);
    const again = () => this.follow(person, before?.notifying);
    await this.#run(
      person,
      { name: "unfollow" },
      () =>
        words().did[before?.requested ? "withdraw" : "unfollow"](person.acct),
      // Whoever approves followers would have to do that again.
      before?.requested || !person.locked ? again : undefined,
    );
  }

  /** Get an alert about each new post of somebody, or no more. */
  async alert(person: Person, on: boolean): Promise<void> {
    await this.#run(
      person,
      { name: "follow", notify: on },
      () => words().did[on ? "alert" : "quiet"](person.acct),
      () => this.alert(person, !on),
    );
  }

  /** Seconds. Zero means until it is taken back. */
  async mute(
    person: Person,
    duration: number,
    notifications = true,
  ): Promise<void> {
    await this.#run(
      person,
      { name: "mute", duration, notifications },
      ({ muting_expires_at: end }) => words().did.mute(person.acct, until(end)),
      () => this.unmute(person),
    );
  }

  async unmute(person: Person): Promise<void> {
    const before = this.#now(person);
    const again = () => {
      const end = before?.muting_expires_at;
      // A mute that would have ended by now must not become one without an end.
      const left = end ? Math.ceil((Date.parse(end) - Date.now()) / 1000) : 0;
      return this.mute(
        person,
        end ? Math.max(1, left) : 0,
        before?.muting_notifications,
      );
    };
    await this.#run(
      person,
      { name: "unmute" },
      () => words().did.unmute(person.acct),
      again,
    );
  }

  async block(person: Person): Promise<void> {
    await this.#run(
      person,
      { name: "block" },
      () => words().did.block(person.acct),
      () => this.unblock(person),
    );
  }

  async unblock(person: Person): Promise<void> {
    await this.#run(
      person,
      { name: "unblock" },
      () => words().did.unblock(person.acct),
      () => this.block(person),
    );
  }

  /** End a follow by somebody. Only that person can begin it again. */
  async remove(person: Person): Promise<void> {
    await this.#run(person, { name: "remove_from_followers" }, () =>
      words().did.remove(person.acct),
    );
  }

  /** Answer the open request of somebody. It can be gone by now. */
  async answer(
    { id, acct }: Person,
    decision: "authorize" | "reject",
  ): Promise<void> {
    try {
      await answer(this.#api, id, decision);
      const { approved, rejected } = words();
      notices.show((decision === "authorize" ? approved : rejected)(acct));
    } catch (reason) {
      if (!isFailure(reason, "missing")) return this.#fail(reason);
      await relationships(this.#api, [id]).catch(() => {});
      notices.show(words().closed(acct));
    }
    this.#live?.related();
  }

  #now({ id }: Person): Relationship | undefined {
    return this.#api.store.relationship(id);
  }

  async #run(
    person: Person,
    command: Command,
    said: (now: Relationship) => string,
    undo?: () => unknown,
  ): Promise<Relationship | undefined> {
    let now: Relationship | undefined;
    try {
      now = await relate(this.#api, person, command);
    } catch (reason) {
      this.#fail(reason);
      return undefined;
    }
    if (!now) return undefined;
    notices.show(said(now), undo && (() => void undo()));
    this.#live?.related();
    return now;
  }

  #fail(reason: unknown): void {
    notices.fail(reason, { profile: this.#profile, about: "profile" });
  }

  /** No event tells that somebody elsewhere has accepted a request. */
  async #await(person: Person): Promise<void> {
    const { store } = this.#api;
    for (const pause of LOOKS) {
      await new Promise((done) => setTimeout(done, pause));
      if (this.#api.store !== store || !this.#now(person)?.requested) return;
      await relationships(this.#api, [person.id]).catch(() => {});
      if (this.#now(person)?.following) return this.#live?.related();
    }
  }
}

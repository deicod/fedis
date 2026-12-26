import type { Connection, Options } from "../api/connection.svelte.ts";
import { isFailure } from "../api/failure.ts";
import { latest } from "../api/latest.ts";
import * as api from "../api/team.ts";
import { now } from "../shell/clock.ts";
import type { Access } from "./access.svelte.ts";

type Wanted = api.Change extends infer One
  ? One extends unknown
    ? Omit<One, "profile">
    : never
  : never;
export type { Wanted };

/**
 * The people who act for the acting profile, and the invitations of the person
 * who has signed in. The first needs a login of the last five minutes and the role
 * of an owner, the second any login.
 */
export class Team {
  /** Undefined until an owner has signed in recently */
  roster = $state.raw<api.Roster>();
  #offers = $state.raw<api.Offer[]>();
  readonly access: Access;
  readonly #api: Connection;
  /** Undefined for people without a profile */
  readonly #profile: string | undefined;
  readonly #reading = latest();

  constructor(connection: Connection, access: Access) {
    this.#api = connection;
    this.access = access;
    this.#profile = connection.mine?.account.id;
  }

  /** Whether this member may see the others. A colleague can change that. */
  get owns(): boolean {
    return this.#api.mine?.role === "owner";
  }

  get me(): api.Member | undefined {
    return this.roster?.members.find(({ current }) => current);
  }

  /** Those that can still be accepted. Undefined without a login. */
  get offers(): api.Offer[] | undefined {
    return this.#offers?.filter(isOpen);
  }

  get invitations(): api.Invitation[] {
    return this.roster?.invitations.filter(isOpen) ?? [];
  }

  /** Read whatever the last login permits. It asks for no other one. */
  async read(options: Options = {}): Promise<void> {
    const current = this.#reading();
    // This also ends the login of anybody else.
    const known = await this.access.read(options);
    const own = this.access.own(options);
    const permitted = <T>(answer: Promise<T>) =>
      answer.catch((error: unknown) => {
        if (isFailure(error, "denied")) return undefined;
        throw error;
      });
    const [offers, roster] = known
      ? await Promise.all([
          permitted(api.inbox(own)),
          this.owns && this.access.fresh
            ? permitted(api.list(this.#profile!, own))
            : undefined,
        ])
      : [];
    if (!current()) return;
    this.#offers = offers;
    // A login that has become too old only stops changes.
    if (roster || !known || !this.owns) this.roster = roster;
  }

  /** Look for changes by others as long as that needs no question. */
  async look(options: Options = {}): Promise<void> {
    if (this.access.fresh) await this.read(options);
  }

  /** Ask for a login if necessary and read everything. */
  async open(options: Options = {}): Promise<void> {
    await this.access.run(async () => {}, options);
    await this.read(options);
  }

  preview(wanted: Wanted, options: Options = {}): Promise<api.Effect> {
    const change = this.#about(wanted);
    return this.access.run((own) => api.preview(change, own), options);
  }

  apply(wanted: Wanted, options: Options = {}): Promise<api.Effect> {
    const change = this.#about(wanted);
    return this.access.run((own) => api.apply(change, own), options);
  }

  withdraw(invitation: string, options: Options = {}): Promise<void> {
    return this.access.run(
      (own) => api.withdraw(this.#profile!, invitation, own),
      options,
    );
  }

  /** The profile joins those of this person. The acting one stays. */
  async accept(offer: api.Offer, options: Options = {}): Promise<void> {
    await this.access.run((own) => api.accept(offer.id, own), options);
    // Without an answer the profile appears with the next renewal.
    await this.#api.update().catch(() => {});
  }

  #about(wanted: Wanted): api.Change {
    return { ...wanted, profile: this.#profile! } as api.Change;
  }
}

const isOpen = ({ expires_at }: { expires_at: string }) =>
  Date.parse(expires_at) > now();

import type { Connection, Options } from "./connection.svelte.ts";
import type { Account } from "./entities.ts";
import { isFailure } from "./failure.ts";
import { type Answer, send } from "./send.ts";
import { protect } from "./signing-in.ts";
import type { Store } from "./store.ts";

/** What staff change about the instance */
export interface Settings {
  title: string;
  description: string;
  extended_description: string;
  privacy_policy: string;
  contact_email: string;
  /** The handle of a local profile without its server */
  contact_account: string;
  languages: string[];
  registrations: boolean;
}

export interface Page extends Settings {
  /** It grows with every change of a setting, also with one by SQL. */
  revision: number;
  updated_at: string | null;
  /** Empty after a change by SQL or if this person is no longer staff */
  updated_by: Account | null;
  /** Without it nobody can sign up. */
  mail_delivery: boolean;
}

export interface Rule {
  id: string;
  text: string;
  revision: number;
}

/**
 * The staff bearers of this tab. Another profile, a sign-in and a sign-out
 * bring another store, so nobody else finds one here.
 */
const bearers = new WeakMap<Store, string>();

/**
 * The way to the staff API. Its bearer follows a login of the last five
 * minutes, ends after half an hour and is never renewed without another login.
 */
export class Desk {
  readonly #store: Store;
  readonly #membership: string;
  readonly #ask: () => Promise<boolean>;

  /** `ask` repeats the login, calls `enter` and tells whether that worked. */
  constructor(api: Connection, ask: () => Promise<boolean>) {
    this.#store = api.store;
    this.#membership = api.session!.acting!.membership;
    this.#ask = ask;
  }

  /** False if the last login is too old or belongs to somebody without rights */
  async enter(options: Options = {}): Promise<boolean> {
    if (bearers.has(this.#store)) return true;
    try {
      const { access_token } = await protect<{ access_token: string }>(
        "/browser",
        { action: "elevate", membership: this.#membership },
        options,
      );
      bearers.set(this.#store, access_token);
      return true;
    } catch (error) {
      if (isFailure(error, "denied")) return false;
      throw error;
    }
  }

  /**
   * Repeat the login first if that is necessary, then go on. A page that has
   * just been opened stays `quiet` instead of asking.
   */
  async run<T>(
    work: (bearer: string) => Promise<T>,
    { signal, quiet = false }: Options & { quiet?: boolean } = {},
  ): Promise<T> {
    for (let again = false; ; again = true) {
      if (!(await this.enter({ signal })) && (quiet || !(await this.#ask()))) {
        throw new DOMException("The login was not repeated", "AbortError");
      }
      signal?.throwIfAborted();
      const bearer = bearers.get(this.#store)!;
      try {
        return await work(bearer);
      } catch (error) {
        if (!isFailure(error, "expired")) throw error;
        // Fedis has refused it before doing anything.
        if (bearers.get(this.#store) === bearer) {
          bearers.delete(this.#store);
        }
        if (again) throw error;
      }
    }
  }
}

type Method = "GET" | "POST" | "PUT" | "PATCH" | "DELETE";

/** One request to the staff API with everything that Fedis answers */
export const request = <T>(
  bearer: string,
  method: Method,
  path: string,
  { signal }: Options = {},
  body?: object,
  headers: Record<string, string> = {},
) =>
  send<T, Answer<T>>(
    `/api/v1/admin${path}`,
    { method, body, headers, bearer, signal },
    (answer) => answer,
  );

export const ask = async <T>(...args: Parameters<typeof request>) =>
  (await request<T>(...args)).body;

export const settings = (bearer: string, options?: Options) =>
  ask<Page>(bearer, "GET", "/instance", options);

/** A change of an older revision than the current one fails as `refused`. */
export const change = (
  bearer: string,
  values: Partial<Settings>,
  revision: number,
) =>
  ask<Page>(bearer, "PATCH", "/instance", {}, values, {
    "X-Instance-Revision": String(revision),
  });

export const rules = (bearer: string, options?: Options) =>
  ask<Rule[]>(bearer, "GET", "/rules", options);

export const addRule = (bearer: string, text: string) =>
  ask<Rule>(bearer, "POST", "/rules", {}, { text });

type Known = Pick<Rule, "id" | "revision">;
const guard = ({ revision }: Known) => ({
  "X-Rule-Revision": String(revision),
});

export const editRule = (bearer: string, rule: Known, text: string) =>
  ask<Rule>(bearer, "PATCH", `/rules/${rule.id}`, {}, { text }, guard(rule));

/** Reports can no longer name it. Cases keep its words. */
export const retireRule = (bearer: string, rule: Known) =>
  ask<Rule>(bearer, "DELETE", `/rules/${rule.id}`, {}, undefined, guard(rule));

import type { Credentials, Profile } from "./entities.ts";
import { Failure, isFailure } from "./failure.ts";
import { type Answer, type Attempt, send } from "./send.ts";
import { Store } from "./store.ts";
import type { Rights } from "./team.ts";

const ATTEMPTS = 3;
/** Wait at most this many seconds before a read reports the server's limit. */
const PATIENCE = 5;
/** Without one of these a member must not see what has been read before. */
const READING = ["read_followers_only", "read_direct"];

/** Who uses this browser. Without `acting` the person has to choose. */
export interface Session {
  profiles: Profile[];
  acting?: { membership: string; account: Credentials };
}

/** An owner has changed what the person can do for the acting profile. */
export interface Changed {
  profile: string;
  before: Rights;
  after: Rights;
}

export interface Options {
  /** Abort it when its page is left. */
  signal?: AbortSignal | undefined;
}

export interface Received<T> extends Answer<T> {
  store: Store;
  asOf: number;
}

interface Opened {
  profiles: Profile[];
  membership?: string;
  account?: Credentials;
  access_token?: string;
  expires_in?: number;
}

/** Everything that belongs to one acting profile and ends with it */
class Scope {
  readonly store = new Store();
  readonly leave = new AbortController();
  /** For the interface. Requests read only the plain fields below. */
  session = $state.raw<Session>();
  membership: string | undefined;
  bearer: { token: string; renewAt: number } | undefined;
  renewal: Promise<string> | undefined;
  /** Why the previous profile ended, unless somebody asked for it */
  readonly reason: Failure | undefined;

  constructor(opened?: Opened, reason?: Failure) {
    this.reason = reason;
    if (opened) this.accept(opened);
    this.store.hold(() => {
      const acting = this.session?.acting;
      return acting ? { people: [acting.account.id] } : {};
    });
  }

  accept(opened: Opened): void {
    const { profiles, membership, account, access_token, expires_in } = opened;
    if (!membership || !account || !access_token || !expires_in) {
      this.session = { profiles };
      return;
    }
    this.session = { profiles, acting: { membership, account } };
    this.membership = membership;
    // Renew early. A write is sent once and must not meet an old bearer.
    const renewAt = Date.now() + expires_in * 900;
    this.bearer = { token: access_token, renewAt };
  }

  /** The acting profile with the role of this member */
  get mine(): Profile | undefined {
    const { profiles, acting } = this.session ?? {};
    return profiles?.find(
      ({ membership }) => membership === acting?.membership,
    );
  }

  adopt(account: Credentials): void {
    const { profiles, acting } = this.session!;
    this.session = {
      profiles: profiles.map((one) =>
        one.membership === acting!.membership ? { ...one, account } : one,
      ),
      acting: { ...acting!, account },
    };
  }
}

/**
 * The only way to the API. It holds the bearer in memory, renews it and
 * discards everything once the acting profile changes.
 */
export class Connection {
  #scope = $state.raw(new Scope());
  #changing: AbortController | undefined;
  /** Hears of a change that somebody else has made */
  onrights: ((changed: Changed) => void) | undefined;

  /** Undefined for visitors */
  get session(): Session | undefined {
    return this.#scope.session;
  }

  /** The acting profile with the role and the permissions of this member */
  get mine(): Profile | undefined {
    return this.#scope.mine;
  }

  /** Whether the role of this member allows it. Fedis checks each request again. */
  allows(permission: string): boolean {
    return this.mine?.permissions.includes(permission) ?? false;
  }

  /** Another profile, a sign-in and a sign-out each bring a new one. */
  get store(): Store {
    return this.#scope.store;
  }

  /** Take over what an answer says about the acting profile. */
  adopt(account: Credentials): void {
    this.#scope.adopt(account);
  }

  /** Why the person has to sign in or choose again */
  get reason(): Failure | undefined {
    return this.#scope.reason;
  }

  /**
   * Act for a profile, or for the only one. The previous profile stays until
   * the server has answered. A profile out of reach fails as `missing`.
   */
  open(membership?: string): Promise<Session | undefined> {
    return this.#change(async (signal) => {
      try {
        return await send<Opened | undefined, Session | undefined>(
          "/browser",
          { ...opening(membership), signal },
          ({ body }) => this.#replace(body),
        );
      } catch (error) {
        if (signal.aborted || !isFailure(error, "denied")) throw error;
        return this.#replace(undefined, new Failure("signed-out"));
      }
    });
  }

  /** Ask again which profiles there are and what this member can do. */
  async update(): Promise<void> {
    const scope = this.#scope;
    if (!scope.membership) return void (await this.open());
    // One that is on its way may not know about the change yet.
    await scope.renewal?.catch(() => {});
    if (this.#scope !== scope) return;
    scope.bearer = undefined;
    await this.#bearer(scope);
  }

  /** Discard everything because this browser was signed out elsewhere. */
  end(): void {
    this.#changing?.abort();
    this.#replace(undefined, new Failure("signed-out"));
  }

  /** Sign this browser out. Nothing is discarded if that fails. */
  forget(): Promise<void> {
    return this.#change((signal) =>
      send(
        "/browser",
        {
          method: "POST",
          body: { action: "forget" },
          cookies: true,
          signal,
        },
        () => {
          this.#replace();
        },
      ),
    );
  }

  /** Whether `open` or `forget` wait for an answer. The next call cancels it. */
  get changing(): boolean {
    return this.#changing !== undefined;
  }

  /** Read and repeat the request while that can help. */
  async read<T, R>(
    path: string,
    { signal, as }: Options & Pick<Attempt, "as">,
    keep: (received: Received<T>) => R,
  ): Promise<R> {
    const scope = this.#scope;
    const stop = AbortSignal.any([
      scope.leave.signal,
      ...(signal ? [signal] : []),
    ]);
    for (let attempt = 1; ; attempt++) {
      try {
        return await this.#attempt(scope, path, { as, signal: stop }, keep);
      } catch (error) {
        const wait = attempt < ATTEMPTS ? delay(error, attempt) : undefined;
        if (stop.aborted || wait === undefined) throw error;
        // Hidden tabs slow even the shortest timer down.
        if (wait > 0) {
          await until(new Promise((done) => setTimeout(done, wait)), stop);
        }
      }
    }
  }

  /** Send a change once. Whether to repeat it is up to the person. */
  async write<T, R>(
    path: string,
    attempt: Omit<Attempt, "bearer" | "cookies">,
    keep: (received: Received<T>) => R,
  ): Promise<R> {
    const scope = this.#scope;
    const signal = AbortSignal.any([
      scope.leave.signal,
      ...(attempt.signal ? [attempt.signal] : []),
    ]);
    return this.#attempt(scope, path, { ...attempt, signal }, keep);
  }

  /** Open the stream of the acting profile. No address contains the bearer. */
  async stream(signal: AbortSignal): Promise<WebSocket> {
    const scope = this.#scope;
    const stop = AbortSignal.any([scope.leave.signal, signal]);
    const bearer = await until(this.#bearer(scope), stop);
    const origin = location.origin.replace("http", "ws");
    return new WebSocket(`${origin}/api/v1/streaming?stream=user`, bearer);
  }

  async #attempt<T, R>(
    scope: Scope,
    path: string,
    attempt: Attempt & { signal: AbortSignal },
    keep: (received: Received<T>) => R,
  ): Promise<R> {
    const bearer = scope.membership
      ? await until(this.#bearer(scope), attempt.signal)
      : undefined;
    const { store } = scope;
    const asOf = store.begin();
    try {
      return await send<T, R>(path, { ...attempt, bearer }, (answer) =>
        keep({ ...answer, store, asOf }),
      );
    } catch (error) {
      if (error instanceof Failure) error.asOf = asOf;
      // Another request may have renewed it already.
      if (isFailure(error, "expired") && scope.bearer?.token === bearer) {
        scope.bearer = undefined;
      }
      throw error;
    } finally {
      store.end(asOf);
    }
  }

  async #bearer(scope: Scope): Promise<string> {
    if (scope.bearer && Date.now() < scope.bearer.renewAt) {
      return scope.bearer.token;
    }
    scope.renewal ??= this.#renew(scope).finally(() => {
      scope.renewal = undefined;
    });
    return scope.renewal;
  }

  /** Obtain the next bearer for the same profile and keep what was read. */
  async #renew(scope: Scope): Promise<string> {
    const { signal } = scope.leave;
    try {
      return await send<Opened | undefined, string>(
        "/browser",
        { ...opening(scope.membership), signal },
        ({ body }) => {
          if (!body) throw new Failure("denied");
          if (!body.access_token) throw new Failure("missing");
          const before = scope.mine;
          scope.accept(body);
          this.#compare(before, scope.mine, body);
          return body.access_token;
        },
      );
    } catch (error) {
      if (signal.aborted) throw error;
      if (isFailure(error, "denied")) {
        this.#replace(undefined, new Failure("signed-out"));
      } else if (isFailure(error, "missing")) {
        const rest = scope.session!.profiles.filter(
          ({ membership }) => membership !== scope.membership,
        );
        this.#replace({ profiles: rest }, new Failure("removed"));
      }
      // Waiting requests report the reason instead of the renewal's answer.
      throw signal.aborted ? signal.reason : error;
    }
  }

  /**
   * Every change of the rights ends the bearer, so its renewal finds out. What
   * was read with a right that is gone goes at once. Drafts have their own place.
   */
  #compare(
    before: Profile | undefined,
    after: Profile | undefined,
    opened: Opened,
  ) {
    if (!before || !after) return;
    const lost = before.permissions.filter(
      (one) => !after.permissions.includes(one),
    );
    if (
      !lost.length &&
      before.role === after.role &&
      before.permissions.length === after.permissions.length
    ) {
      return;
    }
    if (READING.some((one) => lost.includes(one))) this.#replace(opened);
    this.onrights?.({ profile: after.account.acct, before, after });
  }

  /** Let only the last choice of a profile count. */
  async #change<T>(work: (signal: AbortSignal) => Promise<T>): Promise<T> {
    this.#changing?.abort();
    const mine = (this.#changing = new AbortController());
    try {
      return await work(mine.signal);
    } finally {
      if (this.#changing === mine) this.#changing = undefined;
    }
  }

  #replace(opened?: Opened, reason?: Failure): Session | undefined {
    const old = this.#scope;
    this.#scope = new Scope(opened, reason);
    old.leave.abort(reason);
    old.store.clear();
    old.bearer = undefined;
    old.session = undefined;
    return this.#scope.session;
  }
}

const opening = (membership?: string): Attempt => ({
  method: "POST",
  body: { action: "open", membership },
  cookies: true,
});

/** Milliseconds before another read, or undefined if it cannot help */
function delay(error: unknown, attempt: number): number | undefined {
  if (isFailure(error, "expired")) return 0;
  if (!isFailure(error, "unreachable", "limited")) return undefined;
  if (error.retryAfter !== undefined) {
    return error.retryAfter <= PATIENCE ? error.retryAfter * 1000 : undefined;
  }
  return error.kind === "unreachable"
    ? Math.random() * 1000 * 2 ** (attempt - 1)
    : undefined;
}

/** Follow the promise until the signal aborts. */
function until<T>(promise: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise((resolve, reject) => {
    const stop = () => reject(signal.reason);
    promise
      .then(resolve, reject)
      .finally(() => signal.removeEventListener("abort", stop));
    if (signal.aborted) stop();
    else signal.addEventListener("abort", stop, { once: true });
  });
}

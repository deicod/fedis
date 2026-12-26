import * as api from "../api/access.ts";
import type { Options } from "../api/connection.svelte.ts";
import { isFailure } from "../api/failure.ts";
import { type Protected, session } from "../api/signing-in.ts";

/** What a login has to offer for a change */
interface Needs {
  /** Seconds it must still permit changes. Steps with a device take a while. */
  seconds?: number;
  /** Only a passkey permits a new password. */
  passkey?: boolean;
}

const CANCELLED = "AbortError";

/** The question for another login. `Confirm` shows it while it is open. */
export class Asking {
  open = $state.raw<{
    passkey: boolean;
    answer: (confirmed: boolean) => void;
  }>();

  readonly ask = (passkey: boolean): Promise<boolean> =>
    new Promise((answer) => {
      // Only one question fits on the screen.
      this.open?.answer(false);
      this.open = { passkey, answer };
    });

  readonly close = (confirmed: boolean): void => {
    const { answer } = this.open!;
    this.open = undefined;
    answer(confirmed);
  };
}

/**
 * What the person has and how to change it. Fedis permits changes for five
 * minutes after a complete login. `ask` repeats the login and tells whether
 * that worked.
 */
export class Access {
  /** Undefined until the person is known */
  listed = $state.raw<api.Listed>();
  readonly #ask: (passkey: boolean) => Promise<boolean>;
  /**
   * The session that belongs to `listed`. If somebody signs in beside this page,
   * for example to approve an app, the next change fails instead of reaching them.
   */
  #token: string | undefined;
  #login: { passkey: boolean; until: number } | undefined;
  #asked = 0;
  /** The latest request whose answer has arrived */
  #known = 0;

  constructor(ask: (passkey: boolean) => Promise<boolean>) {
    this.#ask = ask;
  }

  /** False if this person has to sign in again. Fedis ends any other login. */
  async read(options: Options = {}): Promise<boolean> {
    const number = ++this.#asked;
    const { token, complete } = await session(options);
    const asked = performance.now();
    let listed: api.Listed | undefined;
    if (complete) {
      try {
        listed = await api.list({ ...options, token });
      } catch (error) {
        if (!isFailure(error, "denied")) throw error;
      }
    }
    // A slow answer never replaces a later one.
    if (number < this.#known) return !!listed;
    this.#known = number;
    this.#login = undefined;
    if (!listed) return false;
    this.#token = token;
    if (listed.confirmed) {
      const { passkey, seconds } = listed.confirmed;
      this.#login = { passkey, until: asked + seconds * 1000 };
    }
    this.listed = listed;
    return true;
  }

  /** Whether a change is possible right now without another login */
  get fresh(): boolean {
    return this.#fresh({});
  }

  /** Whoever `listed` is about. For requests that need no fresh login. */
  own(options: Options = {}): Protected {
    return { ...options, token: this.#token };
  }

  /** The number of ways to sign in that work without each other */
  get ways(): number {
    const { passkeys = [], password } = this.listed ?? {};
    return passkeys.length + (password ? 1 : 0);
  }

  /** Fedis keeps ten passkeys and security keys at most. */
  get full(): boolean {
    const { passkeys = [], security_keys: keys = [] } = this.listed ?? {};
    return passkeys.length + keys.length >= 10;
  }

  #fresh({ seconds = 5, passkey = false }: Needs): boolean {
    const login = this.#login;
    return (
      !!login &&
      (login.passkey || !passkey) &&
      login.until - performance.now() > seconds * 1000
    );
  }

  /**
   * Repeat the login first if that is necessary, then go on. Leave out whatever
   * asks a device, because a denied request runs twice.
   */
  async run<T>(
    work: (own: Protected) => Promise<T>,
    options: Options = {},
    needs: Needs = {},
  ): Promise<T> {
    for (let again = false; ; again = true) {
      // Perhaps there was a login in another tab.
      if (
        !this.#fresh(needs) &&
        !((await this.read(options)) && this.#fresh(needs)) &&
        !(await this.#ask(needs.passkey ?? false))
      ) {
        throw new DOMException("The login was not repeated", CANCELLED);
      }
      options.signal?.throwIfAborted();
      try {
        return await work({ ...options, token: this.#token });
      } catch (error) {
        if (again || !isFailure(error, "denied")) throw error;
        this.#login = undefined;
      }
    }
  }

  change(change: api.Change, options: Options = {}): Promise<void> {
    return this.run((own) => api.change(change, own), options);
  }

  codes(options: Options = {}): Promise<string[]> {
    return this.run(api.codes, options);
  }

  /** Fails as `denied` if the device takes too long. */
  async addPasskey(name: string, options: Options = {}): Promise<void> {
    const offer = await this.run(
      (own) => api.offerPasskey(this.listed!.email, own),
      options,
      { seconds: 60 },
    );
    const own = { ...options, token: this.#token };
    await this.#named(name, own, () => api.addPasskey(offer, own));
  }

  /**
   * Take a new password and keep it back until one of the steps below. They
   * fail as `denied` once the five minutes are over. Then stage it again.
   */
  stage(password: string, options: Options = {}): Promise<void> {
    return this.run((own) => api.stage(password, own), options, {
      seconds: 180,
      passkey: true,
    });
  }

  enroll(options: Options = {}): Promise<api.Enrollment> {
    return api.enroll({ ...options, token: this.#token });
  }

  confirm(code: string, options: Options = {}): Promise<void> {
    return api.confirm(code, { ...options, token: this.#token });
  }

  addSecurityKey(name: string, options: Options = {}): Promise<void> {
    const own = { ...options, token: this.#token };
    return this.#named(name, own, () => api.addSecurityKey(own));
  }

  /** The key exists before its name. Without an answer it stays unnamed. */
  async #named(
    name: string,
    own: Protected,
    add: () => Promise<void>,
  ): Promise<void> {
    const known = this.#keys();
    await add();
    try {
      if (!(await this.read(own)) || !name.trim()) return;
      const key = this.#keys().find((id) => !known.includes(id));
      if (!key) return;
      await api.change({ action: "name_key", key, name }, own);
      await this.read(own);
    } catch (error) {
      if (!isFailure(error, "denied", "unreachable", "limited")) throw error;
    }
  }

  #keys(): string[] {
    const { passkeys = [], security_keys: keys = [] } = this.listed ?? {};
    return [...passkeys, ...keys].map(({ id }) => id);
  }
}

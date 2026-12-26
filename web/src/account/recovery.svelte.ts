import { create } from "../api/access.ts";
import type { Options } from "../api/connection.svelte.ts";
import { isFailure } from "../api/failure.ts";
import * as api from "../api/recovering.ts";
import {
  begin,
  type Challenge,
  finish,
  prove,
  session,
} from "../api/signing-in.ts";

export const RECOVER = "/recover";

/**
 * Holds until when this browser may create a new passkey and nothing else.
 * Whoever closes the tab goes on here, because the recovery code is used up.
 */
const KEY = "fedis-recovery";
/** As long as Fedis permits it after both codes */
const PERIOD = 5 * 60_000;

/** The passkey exists before `use`. Only that step ends everything else. */
type Step = "ask" | "prove" | "create" | "use" | "done";

export class Recovery {
  step = $state.raw<Step>(open() ? "create" : "ask");
  /** Everything else may have ended, but the answer did not arrive. */
  unsure = $state(false);
  /** The session in which the answer to both codes got lost */
  #lost: string | undefined;
  #challenge: Challenge | undefined;

  async ask(email: string, options: Options = {}): Promise<void> {
    await begin(options);
    await api.request(email, options);
    // Fedis ends whatever earlier codes have begun.
    this.#lost = undefined;
    keep();
    this.step = "prove";
  }

  /** Both codes work only once, so never burn another one without need. */
  async prove(
    email: string,
    link: string,
    code: string,
    options: Options = {},
  ): Promise<void> {
    await begin(options);
    const { token } = await session(options);
    // Only codes that were right replace the session.
    if (this.#lost === undefined || this.#lost === token) {
      // The tab may close before the answer arrives.
      keep(Date.now() + PERIOD);
      this.#lost = token;
      try {
        await api.redeem(email, plain(link), plain(code), {
          ...options,
          token,
        });
      } catch (error) {
        if (
          error !== options.signal?.reason &&
          !isFailure(error, "unreachable")
        ) {
          this.#lost = undefined;
          keep();
        }
        throw error;
      }
    }
    this.#lost = undefined;
    this.step = "create";
  }

  /** Changes nothing yet. Whoever comes too late begins again. */
  async create(options: Options = {}): Promise<void> {
    const offer = await api.replace(options).catch((error: unknown) => {
      if (isFailure(error, "denied")) this.#restart();
      throw error;
    });
    this.#challenge = await create<Challenge>(offer, options);
    this.step = "use";
  }

  /** Ends every other way in. Somebody who cancels can try again. */
  async use(options: Options = {}): Promise<void> {
    const signature = await prove(this.#challenge!, options);
    try {
      await finish(signature, options);
    } catch (error) {
      // Fedis takes no second signature for a challenge that it has refused.
      if (isFailure(error, "denied")) this.step = "create";
      if (isFailure(error, "unreachable")) this.unsure = true;
      throw error;
    }
    keep();
    this.unsure = false;
    this.step = "done";
  }

  async cancel(options: Options = {}): Promise<void> {
    await api.forget(options);
    this.#restart();
  }

  #restart(): void {
    keep();
    this.step = "ask";
  }
}

/** People type these codes from paper and copy them with spaces around them. */
const plain = (code: string) => code.replace(/\s/g, "").toLowerCase();

function open(): boolean {
  try {
    const left = Number(localStorage.getItem(KEY)) - Date.now();
    return left > 0 && left <= PERIOD;
  } catch {
    return false;
  }
}

function keep(until?: number): void {
  try {
    if (until === undefined) localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, `${until}`);
  } catch {
    // A browser that stores nothing has to finish in one tab.
  }
}

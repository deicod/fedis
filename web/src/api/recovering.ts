import type { Offer } from "./access.ts";
import type { Options } from "./connection.svelte.ts";
import { type Protected, protect } from "./signing-in.ts";

/**
 * Ask for the email. Fedis answers every address alike, so nobody learns which
 * one belongs to somebody. It ends the email from before.
 */
export const request = (email: string, options?: Options) =>
  protect<void>("/recovery", { action: "link", email }, options);

/** Uses up both codes. The session then permits a new passkey for five minutes. */
export const redeem = (
  email: string,
  link: string,
  code: string,
  own: Protected,
) => protect<void>("/recovery", { action: "redeem", email, link, code }, own);

/** Finishing the new key brings the challenge that it has to sign. */
export const replace = (options?: Options) =>
  protect<Offer>("/passkeys", { action: "replace" }, options);

/** Give up. This also ends the session that permits a new passkey. */
export const forget = (options?: Options) =>
  protect<void>("/browser", { action: "forget" }, options);

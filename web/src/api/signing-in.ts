import type { Options } from "./connection.svelte.ts";
import { isFailure } from "./failure.ts";
import { send } from "./send.ts";

/**
 * Sign in with the session cookie. The first call starts a session, so wait
 * until somebody chooses to sign in. A wrong credential fails as `denied`.
 */
async function protect<T>(
  path: string,
  body: object,
  { signal }: Options = {},
): Promise<T> {
  const token = await formToken(signal);
  return send<T, T>(
    path,
    {
      method: "POST",
      body,
      headers: { "X-CSRF-Token": token },
      cookies: true,
      signal,
    },
    (answer) => answer.body,
  );
}

/** The token changes with every completed login. */
async function formToken(signal?: AbortSignal): Promise<string> {
  const read = () =>
    send<string, string>(
      "/session",
      { cookies: true, as: "text", signal },
      ({ body }) => body.match(/name="csrf" value="([^"]+)"/)?.[1] ?? "",
    );
  return read().catch((error: unknown) => {
    // An expired session answers once and clears its cookie.
    if (isFailure(error, "denied")) return read();
    throw error;
  });
}

interface Challenge {
  publicKey: PublicKeyCredentialRequestOptionsJSON;
}

export const passkey = (options?: Options) =>
  protect<Challenge>("/passkeys", { action: "login" }, options);

/** Needs one of the second steps below afterwards. */
export const password = (email: string, password: string, options?: Options) =>
  protect<void>("/password", { action: "verify", email, password }, options);

export const code = (code: string, options?: Options) =>
  protect<void>("/totp", { action: "complete", code }, options);

export const securityKey = (options?: Options) =>
  protect<Challenge>("/passkeys", { action: "use_key" }, options);

/** Answer the challenge of a passkey or a security key. */
export const finish = (
  credential: AuthenticationResponseJSON,
  options?: Options,
) => protect<void>("/passkeys", { action: "finish", credential }, options);

/** Keep this browser signed in after a login. Then open the connection. */
export const remember = (options?: Options) =>
  protect<void>("/browser", { action: "remember" }, options);

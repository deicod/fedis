import type { Options } from "./connection.svelte.ts";
import { isFailure } from "./failure.ts";
import { send } from "./send.ts";

export interface Protected extends Options {
  /** Names the session somebody has checked before. By default the current one. */
  token?: string | undefined;
}

/**
 * Use the session cookie. The first call starts a session, so wait until
 * somebody chooses to sign in. A wrong credential fails as `denied`, and so
 * does a token once another login has replaced its session.
 */
export async function protect<T>(
  path: string,
  body: object,
  { signal, token }: Protected = {},
): Promise<T> {
  token ??= (await session({ signal })).token;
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

interface Session {
  /** It changes with every completed login. */
  token: string;
  /** Whether both steps are done */
  complete: boolean;
}

export async function session({ signal }: Options = {}): Promise<Session> {
  const read = () =>
    send<string, Session>(
      "/session",
      { cookies: true, as: "text", signal },
      ({ body }) => ({
        token: body.match(/name="csrf" value="([^"]+)"/)?.[1] ?? "",
        complete: body.startsWith("<p>Signed in<"),
      }),
    );
  return read().catch((error: unknown) => {
    // An expired session answers once and clears its cookie.
    if (isFailure(error, "denied")) return read();
    throw error;
  });
}

/**
 * End a login that is still open, for example after approving an app. It would
 * refuse the credentials of anybody else.
 */
export async function begin(options: Options = {}): Promise<void> {
  if ((await session(options)).complete) {
    await protect<void>("/browser", { action: "forget" }, options);
  }
}

/** Whether a login has been completed since this token was current */
export async function renewed(before: string, options?: Options) {
  const { token, complete } = await session(options);
  return complete && token !== before;
}

export interface Challenge {
  publicKey: PublicKeyCredentialRequestOptionsJSON;
}

// Older browsers cannot read the server's options.
export const passkeys =
  typeof PublicKeyCredential === "function" &&
  "parseRequestOptionsFromJSON" in PublicKeyCredential;

/** Ask the browser for a signature. It fails if the person cancels. */
export async function prove(
  { publicKey }: Challenge,
  options: Options = {},
): Promise<AuthenticationResponseJSON> {
  const credential = await navigator.credentials.get({
    publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey),
    ...(options.signal && { signal: options.signal }),
  });
  return (
    credential as PublicKeyCredential
  ).toJSON() as AuthenticationResponseJSON;
}

export const passkey = (options?: Options) =>
  protect<Challenge>("/passkeys", { action: "login" }, options);

/** Needs one of the second steps below afterwards. */
export const password = (
  email: string,
  password: string,
  options?: Protected,
) => protect<void>("/password", { action: "verify", email, password }, options);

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

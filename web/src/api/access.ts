import {
  type Challenge,
  finish,
  type Protected,
  protect,
  prove,
} from "./signing-in.ts";

/** What one person has, whichever profile they act for */
export interface Listed {
  email: string;
  /** How long the last complete login still permits changes */
  confirmed: { passkey: boolean; seconds: number } | null;
  browsers: Browser[];
  passkeys: Key[];
  security_keys: Key[];
  password: boolean;
  authenticator: boolean;
  /** Number of unused codes */
  recovery_codes: number;
  apps: App[];
  more_apps: boolean;
}

export interface Browser {
  id: string;
  name: string | null;
  used_at: string;
  current: boolean;
}

export interface Key {
  id: string;
  name: string | null;
  created_at: string | null;
}

export interface App {
  app: string;
  membership: string;
  name: string;
  username: string;
  scopes: string[];
  used_at: string | null;
}

/** Everything but `list` needs a login of the last five minutes. */
export type Change =
  | { action: "name_key"; key: string; name: string }
  | { action: "remove_key"; key: string }
  | { action: "remove_authenticator" | "remove_password" }
  | { action: "end_browser"; browser: string }
  | { action: "end_browsers" | "revoke_apps" }
  | { action: "revoke_app"; app: string; membership: string };

export const list = (own: Protected) =>
  protect<Listed>("/access", { action: "list" }, own);

export const change = (change: Change, own: Protected) =>
  protect<void>("/access", change, own);

/** Whether this browser can create passkeys from the server's options */
export const creates =
  typeof PublicKeyCredential === "function" &&
  "parseCreationOptionsFromJSON" in PublicKeyCredential;

/** What a device needs to create a key */
export interface Offer {
  publicKey: PublicKeyCredentialCreationOptionsJSON;
}

/** Ask the device for a key and hand it to Fedis. */
export async function create<T>(
  { publicKey }: Offer,
  own: Protected,
): Promise<T> {
  const created = (await navigator.credentials.create({
    publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey),
    ...(own.signal && { signal: own.signal }),
  })) as PublicKeyCredential;
  const credential = created.toJSON() as RegistrationResponseJSON;
  return protect<T>("/passkeys", { action: "finish", credential }, own);
}

export const offerPasskey = (email: string, own: Protected) =>
  protect<Offer>("/passkeys", { action: "register", email }, own);

export const addPasskey = (offer: Offer, own: Protected) =>
  create<void>(offer, own);

/** Confirms the staged password. The new key has to sign once more. */
export async function addSecurityKey(own: Protected): Promise<void> {
  const register = { action: "register_key" };
  const offer = await protect<Offer>("/passkeys", register, own);
  await finish(await prove(await create<Challenge>(offer, own), own), own);
}

/**
 * It opens nothing before a second step has confirmed it. An unfit password
 * fails as `refused`.
 */
export const stage = (password: string, own: Protected) =>
  protect<void>("/password", { action: "stage", password }, own);

export interface Enrollment {
  secret: string;
  /** The rows of a QR code with `1` for a dark module */
  qr: string[];
}

export const enroll = (own: Protected) =>
  protect<Enrollment>("/totp", { action: "enroll" }, own);

/** Confirms the staged password. A wrong code fails as `refused`. */
export const confirm = (code: string, own: Protected) =>
  protect<void>("/totp", { action: "confirm", code }, own);

/** Replaces all codes from before. Nobody can read them again. */
export const codes = async (own: Protected) =>
  (await protect<{ codes: string[] }>("/recovery", { action: "codes" }, own))
    .codes;

import type { Kind } from "./cases.ts";
import type { Options } from "./connection.svelte.ts";
import type { Category } from "./reporting.ts";
import { send } from "./send.ts";

/**
 * A decision as the affected person reads it. Fedis never says who has decided
 * or reported something.
 */
export interface Notice {
  /** Also the ID of the decision */
  id: string;
  /** The local profile that it is about, or through which a login was frozen */
  username: string;
  action: Kind;
  /** What the case is about, or `moderation` without one */
  reason: Category | "moderation";
  /** In the words that the case began with */
  rules: { id: number; description: string }[];
  created_at: string;
  lifted_at: string | null;
  deadline: string;
  /** Whether the clock of Fedis still permits the only appeal */
  can_appeal: boolean;
  submitted_at: string | null;
  /** Only for the owner who wrote the appeal */
  message: string | null;
  /** Null until somebody has answered */
  approved: boolean | null;
  status_id?: string;
  /** Fedis has asked other servers to delete their copies. */
  copies_deleted?: boolean;
}

/** Fedis sends this many at once. */
export const PAGE = 10;

const post = <T>(body: object, { signal }: Options = {}) =>
  send<T, T>("/appeals", { method: "POST", body, signal }, (got) => got.body);

/** Ask for the email. Fedis answers every address alike. */
export const request = (email: string, options?: Options) =>
  post<void>({ action: "link", email }, options);

/** The newest decisions or those before another one. A wrong or old code is `missing`. */
export const notices = (proof: string, before?: string, options?: Options) =>
  post<Notice[]>(
    { action: "inbox", proof, ...(before && { before }) },
    options,
  );

/** Counts once for each decision. Everything that prevents it is `missing`. */
export const submit = (
  proof: string,
  id: string,
  message: string,
  options?: Options,
) => post<void>({ action: "submit", proof, id, message }, options);

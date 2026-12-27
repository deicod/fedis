import type { Connection } from "./connection.svelte.ts";

/** What can be wrong, in the words of the API */
export const CATEGORIES = ["violation", "spam", "legal", "other"] as const;
export type Category = (typeof CATEGORIES)[number];

/** Fedis accepts this many posts and this many rules. */
export const MOST = 20;
/** Fedis refuses longer comments, in characters. */
export const LONGEST_COMMENT = 1000;

/** Exactly what the page has shown. Everything is named, even what is empty. */
export interface Sending {
  account_id: string;
  category: Category;
  rule_ids: string[];
  status_ids: string[];
  comment: string;
  /** Send it to the server of a remote person as well. */
  forward: boolean;
}

/**
 * Report somebody to the staff of this server. The answer says whether the
 * report is on its way to the other server.
 */
export const report = (api: Connection, sending: Sending): Promise<boolean> =>
  api.write<{ forwarded: boolean }, boolean>(
    "/api/v1/reports",
    { method: "POST", body: { ...sending } },
    ({ body }) => body.forwarded,
  );

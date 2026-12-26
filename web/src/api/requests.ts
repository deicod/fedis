import type { Connection, Options } from "./connection.svelte.ts";
import type { Account, Status } from "./entities.ts";
import type { Page } from "./reading.ts";

/** Somebody whose entries wait until a member decides */
export interface Request {
  /** Names the request until then. A later one has another ID. */
  id: string;
  person: string;
  /** Fedis stops counting at this many. */
  count: number;
  /** The latest post, if it still exists */
  post: string | undefined;
}
export const COUNTED = 100;

interface NotificationRequest {
  id: string;
  notifications_count: string;
  account: Account;
  last_status: Status | null;
}

const PATH = "/api/v1/notifications/requests";

/** Load a page of requests. `keep` gets them before the page counts. */
export const requests = (
  api: Connection,
  path: string,
  keep: (found: Request[]) => void,
  options: Options = {},
): Promise<Page> =>
  api.read<NotificationRequest[], Page>(path, options, (received) => {
    const { body, store, asOf, partial, older, newer } = received;
    const found = body.map(
      ({ id, account, notifications_count, last_status }) => {
        store.keepAccount(account, asOf);
        if (last_status) store.keepPost(last_status, asOf);
        return {
          id,
          person: account.id,
          count: Number(notifications_count),
          post: last_status?.id,
        };
      },
    );
    keep(found);
    return { ids: found.map(({ id }) => id), partial, older, newer };
  });

export const newest = (limit: number) => `${PATH}?limit=${limit}`;

export type Decision = "accept" | "dismiss";

/** Decide for the whole profile about everything that waits in a request. */
export const decide = (api: Connection, id: string, decision: Decision) =>
  api.write<unknown, void>(
    `${PATH}/${encodeURIComponent(id)}/${decision}`,
    { method: "POST" },
    () => {},
  );

/** What happens to the entries of some people */
export const ACTIONS = ["accept", "filter", "drop"] as const;
export type Action = (typeof ACTIONS)[number];
export const RULES = [
  "for_not_following",
  "for_not_followers",
  "for_new_accounts",
  "for_private_mentions",
  "for_limited_accounts",
  "for_bots",
] as const;
export type Rule = (typeof RULES)[number];
export type Policy = Record<Rule, Action>;

const POLICY = "/api/v2/notifications/policy";

export const policy = (api: Connection, options: Options = {}) =>
  api.read<Policy, Policy>(POLICY, options, ({ body }) => body);

/** Change one rule and learn what all of them say now. */
export const setRule = (api: Connection, rule: Rule, action: Action) =>
  api.write<Policy, Policy>(
    POLICY,
    { method: "PATCH", body: { [rule]: action } },
    ({ body }) => body,
  );

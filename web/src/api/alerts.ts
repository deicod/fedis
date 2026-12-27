import type { Connection, Options } from "./connection.svelte.ts";
import type {
  Account,
  AlertGroup,
  AlertType,
  Relationship,
  Status,
} from "./entities.ts";
import { Failure, isFailure } from "./failure.ts";
import { type Page, relationships } from "./reading.ts";

/** One entry of the inbox as Fedis sent it. A later copy has an ID of its own. */
export interface Alert {
  /** The latest event. A marker with this ID covers the entry. */
  id: string;
  /** Stays the same while events join the group */
  key: string;
  type: AlertType;
  count: number;
  /** Those the entry names, the latest first */
  people: string[];
  post: string | undefined;
  /** What was decided about the own profile */
  warning: string | undefined;
  /** The case in the staff queue */
  report?: string;
  at: string;
  asOf: number;
}

/** An entry names this many people and counts the others. */
const NAMED = 2;

interface Grouped {
  accounts: Account[];
  statuses: Status[];
  notification_groups: AlertGroup[];
}

/** Load a page of the inbox. `keep` gets its entries before the page counts. */
export const alerts = (
  api: Connection,
  path: string,
  keep: (alerts: Alert[]) => void,
  options: Options = {},
): Promise<Page> =>
  api.read<Grouped, Page>(path, options, (received) => {
    const { body, store, asOf, partial, older, newer } = received;
    for (const account of body.accounts) store.keepAccount(account, asOf);
    for (const status of body.statuses) store.keepPost(status, asOf);
    const found = body.notification_groups.map((group) => ({
      id: group.most_recent_notification_id,
      key: group.group_key,
      type: group.type,
      count: group.notifications_count,
      people: [...new Set(group.sample_account_ids)].slice(0, NAMED),
      post: group.status_id,
      warning: group.moderation_warning?.action,
      ...(group.report && { report: group.report.id }),
      at: group.latest_page_notification_at,
      asOf,
    }));
    keep(found);
    return { ids: found.map(({ id }) => id), partial, older, newer };
  });

/**
 * The key of the group that has a certain event. Fedis begins another group for the
 * same post after some hours, so nothing else names it. Ask for that event alone.
 * It fails as `missing` if this member has it no more.
 */
export function groupOf(
  api: Connection,
  id: string,
  options: Options = {},
): Promise<string> {
  const only = new URLSearchParams({
    limit: "1",
    since_id: String(BigInt(id) - 1n),
    max_id: String(BigInt(id) + 1n),
  });
  return api.read<Grouped, string>(
    `/api/v2/notifications?${only}`,
    options,
    ({
      body: {
        notification_groups: [group],
      },
    }) => {
      if (!group) throw new Failure("missing");
      return group.group_key;
    },
  );
}

/** Remove an entry for this member. One that is gone already is a success. */
export async function dismiss(api: Connection, key: string): Promise<void> {
  try {
    await api.write<unknown, void>(
      `/api/v2/notifications/${encodeURIComponent(key)}/dismiss`,
      { method: "POST" },
      () => {},
    );
  } catch (error) {
    if (!isFailure(error, "missing")) throw error;
  }
}

/** Remove everything that is in the inbox by now, for this member. */
export const clear = (api: Connection) =>
  api.write<unknown, void>(
    "/api/v2/notifications/clear",
    { method: "POST" },
    () => {},
  );

/** Up to where this member has read the inbox, on all devices */
export interface Marker {
  id: string;
  version: number;
}

type Markers = {
  notifications?: { last_read_id: string; version: number };
};
const position = ({ notifications }: Markers): Marker => ({
  id: notifications?.last_read_id ?? "0",
  version: notifications?.version ?? 0,
});

export const marker = (api: Connection, options: Options = {}) =>
  api.read<Markers, Marker>(
    "/api/v1/markers?timeline[]=notifications",
    options,
    ({ body }) => position(body),
  );

/**
 * Move the marker from the position that is known. Undefined if another tab or
 * device was faster. Read it again then.
 */
export async function mark(
  api: Connection,
  id: string,
  { version }: Marker,
): Promise<Marker | undefined> {
  try {
    return await api.write<Markers, Marker>(
      "/api/v1/markers",
      {
        method: "POST",
        body: { notifications: { last_read_id: id, version } },
      },
      ({ body }) => position(body),
    );
  } catch (error) {
    if (isFailure(error, "refused")) return undefined;
    throw error;
  }
}

/**
 * Approve or reject the follow request of a person. An entry of the inbox shows
 * one certain request. Fedis numbers them, and the entry goes together with its
 * request. If it is still there after the number was read, that number belongs
 * to it. Everything else fails as `missing`, so nobody approves another request
 * by accident. Without an entry the one that is open now counts.
 * It succeeds if the person follows by now, for example after a lost answer.
 */
export async function answer(
  api: Connection,
  person: string,
  decision: "authorize" | "reject",
  entry?: Pick<Alert, "id">,
): Promise<void> {
  const path = `/api/v1/follow_requests/${encodeURIComponent(person)}`;
  try {
    const request = await api.read<{ requested_by_id: string }, string>(
      path,
      {},
      ({ body }) => body.requested_by_id,
    );
    if (entry) {
      const alert = `/api/v1/notifications/${entry.id}`;
      await api.read<unknown, void>(alert, {}, () => {});
    }
    await api.write<Relationship, void>(
      `${path}/${decision}?${new URLSearchParams({ request_id: request })}`,
      { method: "POST" },
      ({ body, store }) => store.settle(body),
    );
  } catch (error) {
    if (decision === "reject" || !isFailure(error, "missing")) throw error;
    const { store } = api;
    await relationships(api, [person]).catch(() => {
      throw error;
    });
    if (!store.relationship(person)?.followed_by) throw error;
  }
}

/** Whether an alert came after another one. Its ID is a decimal number. */
export const later = (id: string, than: string) => BigInt(id) > BigInt(than);

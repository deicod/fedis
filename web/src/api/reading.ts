import type { Connection, Options, Received } from "./connection.svelte.ts";
import type {
  Account,
  Instance,
  Relationship,
  Revision,
  Status,
} from "./entities.ts";
import { isFailure } from "./failure.ts";

/** One page of a list, newest first. It can be short or empty. */
export interface Page {
  ids: string[];
  /** The server is still preparing this list. Ask again later. */
  partial: boolean;
  /**
   * Addresses for `page`. At the end of a list an empty page has none, so keep
   * the last ones. With them a search for older posts goes on.
   */
  older: string | undefined;
  newer: string | undefined;
}

export function page(
  api: Connection,
  path: string,
  options: Options = {},
): Promise<Page> {
  return api.read<Status[], Page>(path, options, (received) => ({
    ids: keepAll(received.body, received),
    partial: received.partial,
    older: received.older,
    newer: received.newer,
  }));
}

export const home = (api: Connection, options?: Options) =>
  page(api, "/api/v1/timelines/home", options);

export const localPosts = (api: Connection, options?: Options) =>
  page(api, "/api/v1/timelines/public?local=true", options);

/** Public posts of all servers that this one knows */
export const knownPosts = (api: Connection, options?: Options) =>
  page(api, "/api/v1/timelines/public", options);

export const hashtagPosts =
  (name: string) =>
  (api: Connection, options?: Options): Promise<Page> =>
    page(api, `/api/v1/timelines/tag/${encodeURIComponent(name)}`, options);

/** The newest addition first, whenever the post itself was written */
export const savedPosts = (api: Connection, options?: Options) =>
  page(api, "/api/v1/bookmarks", options);

export const likedPosts = (api: Connection, options?: Options) =>
  page(api, "/api/v1/favourites", options);

const PARTS = {
  posts: "?exclude_replies=true",
  replies: "",
  media: "?only_media=true",
  /** Without boosts, which are the words of others */
  written: "?exclude_reblogs=true",
};

export const profilePosts = (
  api: Connection,
  id: string,
  part: keyof typeof PARTS,
  options?: Options,
) => page(api, `${profilePath(id)}/statuses${PARTS[part]}`, options);

/** Load a post into the store. One that is gone leaves it. */
export async function post(
  api: Connection,
  id: string,
  options: Options = {},
): Promise<void> {
  await orGone(api, id, () =>
    api.read<Status, void>(postPath(id), options, (received) => {
      keepAll([received.body], received);
    }),
  );
}

async function orGone<T>(
  { store }: Connection,
  id: string,
  read: () => Promise<T>,
): Promise<T> {
  try {
    return await read();
  } catch (error) {
    if (isFailure(error, "missing")) store.removePost(id, error.asOf);
    throw error;
  }
}

/** What surrounds a post in its conversation */
export interface Context {
  /** From the oldest to the one that the post answers */
  ancestors: string[];
  /** The replies to each post that has some */
  replies: Map<string, Pick<Status, "id" | "visibility">[]>;
}

/** Load the posts around one. If that one is gone, it leaves the store. */
export async function context(
  api: Connection,
  id: string,
  options: Options = {},
): Promise<Context> {
  const path = `${postPath(id)}/context`;
  type Answer = { ancestors: Status[]; descendants: Status[] };
  return orGone(api, id, () =>
    api.read<Answer, Context>(path, options, (received) => {
      const { ancestors, descendants } = received.body;
      const kept = new Set(keepAll(descendants, received));
      const replies: Context["replies"] = new Map();
      for (const { id, visibility, in_reply_to_id: parent } of descendants) {
        if (!parent || !kept.has(id)) continue;
        replies.set(parent, [
          ...(replies.get(parent) ?? []),
          { id, visibility },
        ]);
      }
      return { ancestors: keepAll(ancestors, received), replies };
    }),
  );
}

/** What the author has written. Only members who may edit the post see it. */
export interface Source {
  text: string;
  spoiler_text: string;
}

export const source = (api: Connection, id: string, options: Options = {}) =>
  api.read<Source, Source>(`${postPath(id)}/source`, options, body);

export const history = (api: Connection, id: string, options: Options = {}) =>
  api.read<Revision[], Revision[]>(`${postPath(id)}/history`, options, body);

export const profile = (api: Connection, id: string, options: Options = {}) =>
  api.read<Account, string>(profilePath(id), options, keepProfile);

/** Find a profile by the handle in its address. The answer has no bio. */
export const lookup = (
  api: Connection,
  handle: string,
  options: Options = {},
) =>
  api.read<Account, string>(
    `/api/v1/accounts/lookup?${new URLSearchParams({ acct: handle })}`,
    options,
    ({ body, store, asOf }) => {
      store.keepAccount(body, asOf, false);
      return body.id;
    },
  );

/** Find people whose handle or name begins like this. */
export const people = (api: Connection, q: string, options: Options = {}) =>
  api.read<Account[], Account[]>(
    `/api/v1/accounts/search?${new URLSearchParams({ q, limit: "5" })}`,
    options,
    body,
  );

/**
 * Find somebody by the whole handle. Fedis asks the other server if it does
 * not know this person yet.
 */
export const person = (
  api: Connection,
  handle: string,
  options: Options = {},
) =>
  api.read<Account[], Account | undefined>(
    `/api/v1/accounts/search?${new URLSearchParams({ q: `@${handle}`, limit: "5", resolve: "true" })}`,
    options,
    ({ body }) =>
      body.find(({ acct }) => acct.toLowerCase() === handle.toLowerCase()),
  );

/** Find hashtags that begin like this. */
export const hashtags = (api: Connection, q: string, options: Options = {}) =>
  api.read<{ hashtags: { name: string }[] }, string[]>(
    `/api/v2/search?${new URLSearchParams({ q, type: "hashtags", limit: "5" })}`,
    options,
    ({ body }) => body.hashtags.map(({ name }) => name),
  );

/** Load the relationships to at most 80 people into the store. */
export const relationships = (
  api: Connection,
  ids: string[],
  options: Options = {},
) =>
  api.read<Relationship[], void>(
    `/api/v1/accounts/relationships?${new URLSearchParams(ids.map((id) => ["id[]", id]))}`,
    options,
    ({ body, store, asOf }) =>
      body.forEach((one) => store.keepRelationship(one, asOf)),
  );

/**
 * One page of the people who have something to do with the acting profile, with
 * their relationships. Its IDs name people.
 */
export async function peoplePage(
  api: Connection,
  path: string,
  options: Options = {},
): Promise<Page> {
  const { store } = api;
  // Until the list has them, only this page needs these people.
  const arriving = new AbortController();
  try {
    const page = await api.read<Account[], Page>(path, options, (received) => {
      const { body, asOf, partial, older, newer } = received;
      for (const account of body) store.keepAccount(account, asOf);
      const ids = body.map(({ id }) => id);
      store.hold(() => ({ people: ids }), arriving.signal);
      return { ids, partial, older, newer };
    });
    if (page.ids.length) await relationships(api, page.ids, options);
    return page;
  } finally {
    arriving.abort();
  }
}

export const instance = (api: Connection, options: Options = {}) =>
  api.read<Instance, Instance>("/api/v2/instance", options, body);

/** One of the long texts about the instance. Without one it is empty. */
export interface Long {
  /** HTML of Fedis from a plain text */
  content: string;
  updated_at: string | null;
}

export const introduction = (api: Connection, options: Options = {}) =>
  api.read<Long, Long>("/api/v1/instance/extended_description", options, body);

export const privacyPolicy = (api: Connection, options: Options = {}) =>
  api.read<Long, Long>("/api/v1/instance/privacy_policy", options, body);

/** How many entries of the inbox nobody has read yet, up to 100 */
export const unread = (api: Connection, options: Options = {}) =>
  api.read<{ count: number }, number>(
    "/api/v2/notifications/unread_count",
    options,
    ({ body }) => body.count,
  );

/** Fetch a file that needs the bearer. */
export const file = (api: Connection, url: string, options: Options = {}) =>
  api.read<Blob, Blob>(new URL(url).pathname, { ...options, as: "blob" }, body);

const postPath = (id: string) => `/api/v1/statuses/${encodeURIComponent(id)}`;
const profilePath = (id: string) =>
  `/api/v1/accounts/${encodeURIComponent(id)}`;

const body = <T>(received: Received<T>): T => received.body;

const keepAll = (statuses: Status[], { store, asOf }: Received<unknown>) =>
  statuses.filter((status) => store.keepPost(status, asOf)).map(({ id }) => id);

const keepProfile = ({ body, store, asOf }: Received<Account>) => {
  store.keepAccount(body, asOf, true);
  return body.id;
};

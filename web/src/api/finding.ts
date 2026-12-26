import type { Connection, Options } from "./connection.svelte.ts";
import type { Account, Status, Tag } from "./entities.ts";
import { type Page, relationships } from "./reading.ts";

export const KINDS = ["accounts", "hashtags", "statuses"] as const;
export type Kind = (typeof KINDS)[number];

/** IDs of people and posts and the names of hashtags, best or newest first */
export type Found = Record<Kind, string[]>;

export interface Question {
  q: string;
  limit: number;
  /** Everything, unless one kind is named */
  type?: Kind | undefined;
  /** Members only, like `resolve` */
  offset?: number | undefined;
  /** Ask another server about a whole handle or an address. */
  resolve?: boolean | undefined;
}

/** Fedis refuses longer texts, counted in UTF-8. */
export const LONGEST = 1024;
/** One page of a kind */
export const STEP = 40;
/** Fedis goes no further than this. */
const LAST = 1000;

/** Search and keep what was found, with the relationships of a member. */
export async function search(
  api: Connection,
  question: Question,
  options: Options = {},
): Promise<Found> {
  const { store, session } = api;
  type Answer = { accounts: Account[]; statuses: Status[]; hashtags: Tag[] };
  // Until the page has them, only this request needs these.
  const arriving = new AbortController();
  const params = Object.entries(question)
    .filter(([, value]) => value !== undefined)
    .map(([name, value]) => [name, String(value)]);
  try {
    const found = await api.read<Answer, Found>(
      `/api/v2/search?${new URLSearchParams(params)}`,
      options,
      ({ body, asOf }) => {
        for (const account of body.accounts) {
          store.keepAccount(account, asOf, false);
        }
        for (const status of body.statuses) store.keepPost(status, asOf);
        const people = body.accounts.map(({ id }) => id);
        const posts = body.statuses.map(({ id }) => id);
        store.hold(() => ({ people, posts }), arriving.signal);
        const hashtags = body.hashtags.map(({ name }) => name);
        return { accounts: people, hashtags, statuses: posts };
      },
    );
    const me = session?.acting?.account.id;
    const others = found.accounts.filter((id) => id !== me);
    if (me && others.length) {
      // Without them a result still leads to the profile.
      await relationships(api, others, options).catch(() => {});
    }
    return found;
  } finally {
    arriving.abort();
  }
}

/**
 * Fedis counts results instead of linking their pages. A list needs addresses
 * for both neighbors, so the ones beyond either end are empty.
 */
export const results = (type: Kind, q: string) => {
  const at = (offset: number) => `${type}:${offset}`;
  const page = async (
    api: Connection,
    address: string,
    options?: Options,
  ): Promise<Page> => {
    const offset = Number(address.split(":")[1]);
    const none = {
      ids: [],
      partial: false,
      older: undefined,
      newer: undefined,
    };
    if (offset < 0 || offset > LAST) return none;
    const member = !!api.session?.acting;
    const question = { q, type, limit: STEP, offset: offset || undefined };
    const { [type]: ids } = await search(api, question, options);
    if (!ids.length) return none;
    // Visitors get the first page only.
    const more = member && ids.length === STEP;
    return {
      ids,
      partial: false,
      older: at(more ? offset + STEP : LAST + 1),
      newer: at(offset - STEP),
    };
  };
  const first = (api: Connection, options: Options) =>
    page(api, at(0), options);
  return { page, first };
};

const path = (name: string) => `/api/v1/tags/${encodeURIComponent(name)}`;

export const hashtag = (api: Connection, name: string, options: Options = {}) =>
  api.read<Tag, Tag>(path(name), options, ({ body }) => body);

export const followHashtag = (api: Connection, name: string, on: boolean) =>
  api.write<Tag, Tag>(
    `${path(name)}/${on ? "follow" : "unfollow"}`,
    { method: "POST" },
    ({ body }) => body,
  );

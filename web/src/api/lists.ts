import type { Connection, Options } from "./connection.svelte.ts";
import type { Account } from "./entities.ts";
import { page, type Page } from "./reading.ts";

/** Whose replies a list shows: to its members, to everybody followed, or none */
export const RULES = ["list", "followed", "none"] as const;
export type Rule = (typeof RULES)[number];

export interface Settings {
  title: string;
  replies_policy: Rule;
  /** Its members leave home. */
  exclusive: boolean;
}

export interface List extends Settings {
  id: string;
}

/** Fedis refuses longer titles. */
export const LONGEST_TITLE = 100;

const path = (id: string) => `/api/v1/lists/${encodeURIComponent(id)}`;

/**
 * All lists of the acting profile, or only those with this person on them, by
 * title. There are few, so nobody has to page through them.
 */
export async function lists(
  api: Connection,
  person?: string,
  options: Options = {},
): Promise<List[]> {
  const all: List[] = [];
  let next: string | undefined = person
    ? `/api/v1/accounts/${encodeURIComponent(person)}/lists?limit=40`
    : "/api/v1/lists?limit=40";
  while (next) {
    next = await api.read<List[], string | undefined>(
      next,
      options,
      ({ body, older }) => {
        all.push(...body);
        return body.length ? older : undefined;
      },
    );
  }
  return all.sort((a, b) => a.title.localeCompare(b.title));
}

export const list = (api: Connection, id: string, options: Options = {}) =>
  api.read<List, List>(path(id), options, ({ body }) => body);

/** Create a list, or change the one with this ID. */
export const saveList = (api: Connection, settings: Settings, id?: string) =>
  api.write<List, List>(
    id ? path(id) : "/api/v1/lists",
    { method: id ? "PUT" : "POST", body: settings },
    ({ body }) => body,
  );

export const deleteList = (api: Connection, id: string) =>
  api.write<unknown, void>(path(id), { method: "DELETE" }, () => {});

/** Put somebody whom the acting profile follows on a list, or take them off. */
export const putOnList = (
  api: Connection,
  id: string,
  person: string,
  on: boolean,
) =>
  api.write<unknown, void>(
    `${path(id)}/accounts`,
    { method: on ? "POST" : "DELETE", body: { account_ids: [person] } },
    () => {},
  );

/** Whether somebody is on a list, wherever they stand among its people */
export const isOnList = (
  api: Connection,
  id: string,
  person: string,
  options: Options = {},
) =>
  // The first list with this person below the next ID can only be this one.
  api.read<List[], boolean>(
    `/api/v1/accounts/${encodeURIComponent(person)}/lists?limit=1&max_id=${BigInt(id) + 1n}`,
    options,
    ({ body }) => body[0]?.id === id,
  );

/** Find people whom the acting profile follows by the beginning of a name. */
export const followedPeople = (
  api: Connection,
  q: string,
  options: Options = {},
) =>
  api.read<Account[], Account[]>(
    `/api/v1/accounts/search?${new URLSearchParams({ q, following: "true", limit: "5" })}`,
    options,
    ({ body }) => body,
  );

export const listPosts =
  (id: string) =>
  (api: Connection, options?: Options): Promise<Page> =>
    page(api, `/api/v1/timelines/list/${encodeURIComponent(id)}`, options);

export const membersPath = (id: string) => `${path(id)}/accounts?limit=40`;

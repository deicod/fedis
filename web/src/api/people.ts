import type { Case, Decision, Subject } from "./cases.ts";
import type { Options } from "./connection.svelte.ts";
import { ask, request } from "./staff.ts";

/** Where profiles are from. `server` is one other server. */
export type From = "everywhere" | "here" | "elsewhere" | "server";
export const FROM: readonly From[] = [
  ...(["everywhere", "here", "elsewhere", "server"] as const),
];

/** Whom staff look for */
export interface Wanted {
  /** The start of a handle or of any word in the name, or a whole handle */
  words: string;
  from: From;
  /** Only with `server` */
  server: string;
  /** Only those whom anything limits */
  restricted: boolean;
}

export interface Page<T> {
  rows: T[];
  /** Where the next ones are */
  older: string | undefined;
}

/** Profiles on a page. Fedis records the ID of each. */
const ROWS = 40;

/** A server as handles name it, also from a pasted address */
export function hostOf(text: string): string {
  const address = text.includes("://") ? text : `https://${text}`;
  return URL.parse(address)?.host || text;
}

/** The request for these people. `own` is this server. */
export function searchAddress(
  { words, from, server, restricted }: Wanted,
  own: string,
): string {
  const query = new URLSearchParams();
  const on = (host: string) =>
    host === own ? query.set("origin", "local") : query.set("by_domain", host);
  const text = words.trim().replace(/\s+/g, " ");
  const [, handle, host] = /^@?([^\s@]+)@([^\s@]+)$/.exec(text) ?? [];
  // A whole handle says where somebody is from.
  if (host) on(hostOf(host));
  else if (from === "server" && server.trim()) on(hostOf(server.trim()));
  else if (from === "here") query.set("origin", "local");
  else if (from === "elsewhere") query.set("origin", "remote");
  if (handle) query.set("username", handle);
  else if (/^@[^\s@]+$/.test(text)) query.set("username", text.slice(1));
  else if (text) query.set("q", text);
  if (restricted) query.set("status", "restricted");
  query.set("limit", String(ROWS));
  return `/api/v2/admin/accounts?${query}`;
}

const page = async <T>(
  bearer: string,
  path: string,
  options?: Options,
): Promise<Page<T>> => {
  const { body, older } = await request<T[]>(bearer, "GET", path, options);
  return { rows: body, older };
};

export const find = page<Subject>;

/** Open and closed cases about one profile, newest first */
export const casesAbout = (
  bearer: string,
  id: string,
  older?: string,
  options?: Options,
) =>
  page<Case>(
    bearer,
    older ?? `/reports?target_account_id=${id}&resolved=true&unresolved=true`,
    options,
  );

/**
 * Decide about a profile without a case. It fails as `refused` after a newer
 * decision than `last`. Repeating it word for word changes nothing.
 */
export const decideAlone = (
  bearer: string,
  path: string,
  body: object,
  last: string,
) =>
  ask<{ id: string }>(
    ...([bearer, "POST", `${path}/action`, {}, body] as const),
    { "X-Last-Decision": last },
  );

/** Take back one decision. It fails as `missing` if that has happened before. */
export const lift = (
  bearer: string,
  profile: string,
  { id, status_id }: Decision,
) => {
  const path = status_id ? `/statuses/${status_id}` : `/accounts/${profile}`;
  const body = { type: "reverse", decision_id: id };
  return ask<{ id: string }>(bearer, "POST", `${path}/action`, {}, body);
};

import type { Connection, Options } from "../api/connection.svelte.ts";
import { type Found, search } from "../api/finding.ts";
import type { Store } from "../api/store.ts";
import { personAddress, postAddress } from "./links.ts";

/** What a text names if it is not just words */
export type Target =
  /** A profile, post or hashtag that this client shows without a search */
  | { page: string }
  /** A whole handle without the first sign */
  | { handle: string }
  /** The address of a person or post on another server */
  | { address: string };

type Here = Pick<Location, "origin" | "host">;

/** Nothing else opens by itself. The identities lead to these pages. */
const PAGES =
  /^\/(@[^/@]+(@[^/@]+)?\/\d+|@[^/@]+|tags\/[^/]+|users\/\w+(\/statuses\/\d+)?)$/;
const HANDLE = /^(?:acct:)?@?([\w.-]{1,64})@([^\s@/:?#\\]+\.[^\s@/:?#\\]+)$/i;

/** Find out whether a text names one person, post or page. */
export function target(text: string, here: Here): Target | undefined {
  const typed = text.trim();
  const url = /^https:\/\/\S+$/i.test(typed) ? URL.parse(typed) : null;
  if (url && !url.username && !url.password) {
    if (url.origin !== here.origin) {
      url.hash = "";
      return { address: url.href };
    }
    if (PAGES.test(url.pathname)) return { page: url.pathname };
    // The page of somebody from another server. Fedis may not know them yet.
    return target(url.pathname.replace(/^\/(?=@[^/]+@[^/]+$)/, ""), here);
  }
  const [, name, host] = HANDLE.exec(typed) ?? [];
  // It writes other alphabets the way handles do.
  const server = host && URL.parse(`https://${host}`)?.host;
  return server ? { handle: `${name}@${server}`.toLowerCase() } : undefined;
}

/** What to ask Fedis for. It compares addresses letter by letter. */
const question = (text: string, aim: Target | undefined) =>
  !aim || "page" in aim
    ? text
    : "handle" in aim
      ? `@${aim.handle}`
      : aim.address;

/**
 * The page of whoever or whatever the text named. A post that only mentions
 * the address or somebody with a similar handle does not count.
 */
export function leads(
  aim: Target | undefined,
  { accounts, statuses }: Found,
  store: Store,
  here: Here,
): string | undefined {
  if (!aim) return undefined;
  if ("page" in aim) return aim.page;
  const people = accounts.flatMap((id) => store.account(id) ?? []);
  if ("handle" in aim) {
    const { acct } =
      people.find(({ acct }) => {
        const whole = acct.includes("@") ? acct : `${acct}@${here.host}`;
        return whole.toLowerCase() === aim.handle;
      }) ?? {};
    return acct && personAddress(acct);
  }
  const { host } = new URL(aim.address);
  const there = ({ uri }: { uri: string }) => URL.parse(uri)?.host === host;
  const [person] = people.filter(there);
  if (person) return personAddress(person.acct);
  const [post] = statuses.flatMap((id) => store.post(id) ?? []).filter(there);
  const author = post && store.account(post.account);
  return author && postAddress(author.acct, post.id);
}

/**
 * Search for a text. Only members can ask another server, and only about what
 * the text names. Whoever is known already opens without that server.
 */
export async function find(
  api: Connection,
  text: string,
  aim: Target | undefined,
  limit: number,
  options: Options,
): Promise<Found> {
  const q = question(text, aim);
  const member = !!api.session?.acting;
  const handle = !!aim && "handle" in aim;
  if (!aim || !member || handle) {
    const found = await search(api, { q, limit }, options);
    if (!aim || !member || leads(aim, found, api.store, location)) return found;
  }
  return search(api, { q, limit, resolve: true }, options);
}

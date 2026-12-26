import type { Connection, Options } from "../api/connection.svelte.ts";
import { type Found, search } from "../api/finding.ts";
import type { Account, Post } from "../api/entities.ts";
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

/** What a search found and the page of whoever or whatever the text named */
export interface Answer {
  found: Found;
  page?: string | undefined;
}

type Named = Pick<Account | Post, "uri" | "url">;

/**
 * Somebody with a similar handle or a profile that only mentions the address
 * does not count. Once Fedis has resolved an address, it returns nothing else.
 */
function leads(
  aim: Target,
  { accounts, statuses }: Found,
  store: Store,
  here: Here,
  resolved: boolean,
): string | undefined {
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
  const same = ({ uri, url }: Named) =>
    resolved || [uri, url].includes(aim.address);
  const person = people.find(same);
  if (person) return personAddress(person.acct);
  const post = statuses.flatMap((id) => store.post(id) ?? []).find(same);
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
): Promise<Answer> {
  const q = question(text, aim);
  if (!aim) return { found: await search(api, { q, limit }, options) };
  const member = !!api.session?.acting;
  const ask = async (resolve?: true): Promise<Answer> => {
    const found = await search(api, { q, limit, resolve }, options);
    const page = leads(aim, found, api.store, location, !!resolve);
    return { found, page };
  };
  if (!member || "handle" in aim) {
    const known = await ask();
    if (!member || known.page) return known;
  }
  return ask(true);
}

import type { Account, Post } from "../api/entities.ts";
import type { Store } from "../api/store.ts";
import { entries } from "../shell/entries.ts";

export interface Link {
  href: string;
  text: string;
  /** Where the link leads unless its text or this client says so */
  host?: string;
}

export const personAddress = (acct: string) => `/@${acct}`;
export const postAddress = (acct: string, id: string) => `/@${acct}/${id}`;
export const hashtagAddress = (name: string) =>
  `/tags/${encodeURIComponent(name)}`;
export const listAddress = (id: string) => `${entries.lists}/${id}`;
/** Public posts of all known servers and of this one alone */
export const PUBLIC = "/public";
export const LOCAL = "/public/local";
/** What the instance says about itself */
export const ABOUT = "/about";
/** Results of one kind, or the best of all */
export const resultsAddress = (q: string, type?: string) =>
  `${entries.search}?${new URLSearchParams({ q, ...(type && { type }) })}`;
export const replyAddress = (id: string) => `${entries.write}?reply=${id}`;
export const quoteAddress = (id: string) => `${entries.write}?quote=${id}`;
export const editAddress = (id: string) => `${entries.write}?edit=${id}`;

/** Whether a text has anything to see. Marks and invisible characters do not. */
export const visible = (text: string) =>
  /[^\p{C}\p{Z}\p{M}\p{Default_Ignorable_Code_Point}]/u.test(text);

/** What to call a person without a name that anybody can see */
export const nameOf = ({
  display_name,
  username,
}: Pick<Account, "display_name" | "username">) =>
  visible(display_name) ? display_name : username;

/** An address on the web. Every other scheme and relative ones are refused. */
export function web(address: string | null): URL | undefined {
  const url = address ? URL.parse(address) : null;
  return url && /^https?:$/.test(url.protocol) ? url : undefined;
}

/**
 * Decide where a link in a post leads and what it says. People, hashtags and
 * posts that are already loaded open in this client. The names of people come
 * from Fedis, because the author could write any other.
 */
export function lead(
  address: string | null,
  text: string,
  { mentions, tags }: Pick<Post, "mentions" | "tags">,
  store: Store,
): Link | undefined {
  const url = web(address);
  if (!url) return undefined;
  const { href, host } = url;
  const word = text.trim().toLowerCase();
  const known = store.find(href);
  const acct =
    mentions.find((one) => {
      const theirs = web(one.url);
      const names = [`@${one.username}`, `@${one.acct}`];
      return (
        theirs?.href === href ||
        (theirs?.host === host &&
          names.some((name) => name.toLowerCase() === word))
      );
    })?.acct ??
    (known && !known.post ? store.account(known.account)?.acct : undefined);
  if (acct) return { href: personAddress(acct), text: `@${acct}` };

  const tag = tags.find(
    ({ name, url }) =>
      word === `#${name.toLowerCase()}` || web(url)?.href === href,
  );
  if (tag) {
    return {
      href: hashtagAddress(tag.name),
      text: word === `#${tag.name.toLowerCase()}` ? text : `#${tag.name}`,
    };
  }

  const honest =
    !visible(text) ||
    [text, `https://${text}`].some((typed) => web(typed.trim())?.href === href);
  const shown = honest ? { text: short(url) } : { text, host };
  const author = known?.post && store.account(known.account)?.acct;
  return { href: author ? postAddress(author, known.post!) : href, ...shown };
}

function short({ host, pathname, search, hash }: URL): string {
  const rest = pathname + search + hash;
  if (rest === "/") return host;
  return host + (rest.length > 30 ? `${rest.slice(0, 29)}…` : rest);
}

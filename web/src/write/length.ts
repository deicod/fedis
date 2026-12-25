import type { Instance } from "../api/entities.ts";

type Limits = Instance["configuration"]["statuses"];

/** The schemes that Fedis counts as links, in lower case only */
const LINK = /^(?:https?:\/\/|xmpp:)/;

/** Unicode scalar values, as Fedis counts them. An emoji can have several. */
export const scalars = (text: string) => [...text].length;

/** Fedis refuses a text of nothing but white space. */
export const blank = (text: string) => /^\p{White_Space}*$/u.test(text);

/**
 * How many characters still fit into a text. Every white space counts as one
 * and a long link as less than it has. Such links must not hide more bytes
 * than the longest text without any, at most four per character.
 */
export function remaining(text: string, limits: Limits): number {
  const { max_characters: max, characters_reserved_per_url: link } = limits;
  // Words and the white space between them take turns.
  const used = text
    .split(/(\p{White_Space})/u)
    .map((part) =>
      LINK.test(part) ? Math.min(scalars(part), link) : scalars(part),
    )
    .reduce((sum, count) => sum + count, 0);
  const bytes = new TextEncoder().encode(text).length;
  return Math.min(max - used, Math.floor((4 * max - bytes) / 4));
}

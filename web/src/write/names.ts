/** What Fedis accepts before and behind a name, as in fedis.private_names */
const BEFORE = String.raw`(?<=^|[ \t-\r([{<"'“‘,;:!?])`;
const BEHIND = String.raw`(?=[.!?…]*(?:$|[ \t-\r)\]}>"'”’,;:!?]))`;
const NAME = new RegExp(
  String.raw`${BEFORE}@([a-z0-9_]+(?:[.-]+[a-z0-9_]+)*)(?:@([a-z0-9-]+(?:\.[a-z0-9-]+)*))?${BEHIND}`,
  "gi",
);
/** The beginning of a name or a hashtag right before the caret */
const BEGUN = new RegExp(
  String.raw`${BEFORE}(?:@([a-z0-9_][a-z0-9_.-]*(?:@[a-z0-9.-]*)?)|[#＃]([\p{L}\p{M}\p{N}_]+))$`,
  "iu",
);
/** Searching begins with this many characters. */
const ENOUGH = 2;

/** Without the own server, which people here are not written with */
const short = (name: string, home: string) => {
  const lower = name.toLowerCase();
  return lower.endsWith(`@${home}`) ? lower.slice(0, -home.length - 1) : lower;
};

/** Everybody a text names, each once and in lower case */
export function namesIn(text: string, home: string): string[] {
  const names = [...text.matchAll(NAME)].map(([, name, host]) =>
    short(host ? `${name}@${host}` : name!, home),
  );
  return [...new Set(names)];
}

export const sameName = (one: string, other: string) =>
  one.toLowerCase() === other.toLowerCase();

/** What somebody is writing at the caret */
export interface Begun {
  kind: "person" | "hashtag";
  /** Where its sign stands */
  start: number;
  /** Without the sign */
  query: string;
}

export function begunAt(text: string, caret: number): Begun | undefined {
  // In the middle of a word nobody is writing a new one.
  if (/^[\p{L}\p{M}\p{N}_]/u.test(text.slice(caret))) return undefined;
  // No name or hashtag of a post is longer. Long texts stay fast.
  const near = text.slice(Math.max(0, caret - 400), caret);
  const [all, person, hashtag] = BEGUN.exec(near) ?? [];
  const query = person ?? hashtag;
  if (!query || query.length < ENOUGH) return undefined;
  return {
    kind: person ? "person" : "hashtag",
    start: caret - all!.length,
    query,
  };
}

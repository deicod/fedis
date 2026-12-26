/**
 * The unsent texts of this tab, each under the membership that wrote it. They
 * survive a reload. No other profile or person ever sees them.
 */
const KEY = "fedis-drafts";
type Drafts = Record<string, unknown>;

/** Who wrote a draft. Somebody who loses the profile keeps the text. */
export interface Writer {
  /** The handle of the profile */
  profile: string;
  /** All memberships of the person. Each belongs to one person for good. */
  memberships: string[];
}

/** A text for a profile that its writer can no longer use */
export interface LeftBehind {
  membership: string;
  profile: string;
  text: string;
}

/** What the browser did not store. It lasts until the page is left. */
let unsaved: Drafts | undefined;

export const draftOf = (membership: string): unknown => read()[membership];

/** Without a draft this one is forgotten. */
export function keepDraft(membership: string, draft?: unknown): void {
  const drafts = { ...read() };
  if (draft === undefined) delete drafts[membership];
  else drafts[membership] = draft;
  write(drafts);
}

export const hasDrafts = () => Object.keys(read()).length > 0;

/**
 * Forget the texts of everybody else, or all of them. One for a lost profile
 * stays if its writer had one of these memberships as well.
 */
export function dropDrafts(mine: string[] = []): void {
  write(
    Object.fromEntries(
      Object.entries(read()).filter(([membership, draft]) =>
        [membership, ...(writer(draft)?.memberships ?? [])].some((one) =>
          mine.includes(one),
        ),
      ),
    ),
  );
}

/** What this person has written for profiles that are not among these */
export function leftBehind(mine: string[]): LeftBehind[] {
  return Object.entries(read()).flatMap(([membership, draft]) => {
    const profile = writer(draft)?.profile;
    if (!profile || mine.includes(membership)) return [];
    return [{ membership, profile, text: typed(draft as Partial<Written>) }];
  });
}

/** Whatever somebody has typed into a draft, one below the other */
export interface Written {
  warned: boolean;
  warning: string;
  text: string;
  asked: boolean;
  question: { choices: string[] };
}
export const typed = (draft: Partial<Written>): string => {
  const { warned, warning, text, asked, question } = draft;
  return [warned && warning, text, ...((asked && question?.choices) || [])]
    .filter((part) => part && part.trim())
    .join("\n\n");
};

const writer = (draft: unknown) =>
  (draft as { writer?: Writer } | undefined)?.writer;

function read(): Drafts {
  if (unsaved) return unsaved;
  try {
    return (JSON.parse(sessionStorage.getItem(KEY)!) as Drafts | null) ?? {};
  } catch {
    return {};
  }
}

function write(drafts: Drafts): void {
  try {
    const json = JSON.stringify(drafts);
    if (json === "{}") sessionStorage.removeItem(KEY);
    else sessionStorage.setItem(KEY, json);
    unsaved = undefined;
  } catch {
    unsaved = drafts;
  }
}

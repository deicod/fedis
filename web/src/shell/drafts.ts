/**
 * The unsent texts of this tab, each under the membership that wrote it. They
 * survive a reload. No other profile or person ever sees them.
 */
const KEY = "fedis-drafts";
type Drafts = Record<string, unknown>;

export const draftOf = (membership: string): unknown => read()[membership];

/** Without a draft this one is forgotten. */
export function keepDraft(membership: string, draft?: unknown): void {
  write({ ...read(), [membership]: draft });
}

export const hasDrafts = () => Object.keys(read()).length > 0;

/** Forget the texts of everybody else, or all of them. */
export function dropDrafts(except: string[] = []): void {
  write(
    Object.fromEntries(
      Object.entries(read()).filter(([membership]) =>
        except.includes(membership),
      ),
    ),
  );
}

function read(): Drafts {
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
  } catch {
    // A browser that stores nothing keeps a text until the page is left.
  }
}

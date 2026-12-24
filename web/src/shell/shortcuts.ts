import type { shell } from "../words/shell.ts";
import { preferences } from "./preferences.svelte.ts";

export interface Shortcut {
  name: keyof ReturnType<typeof shell>["keys"];
  /** Single keys such as "/" and sequences such as "g h" */
  keys: string[];
  /** Repeat it while the key is held. */
  held?: boolean;
  /** Return `false` to leave the key to the browser. */
  run: (event: KeyboardEvent) => unknown;
}

/** How long the second key of a sequence may take, in milliseconds */
const PAUSE = 1000;
const TYPING =
  "input:not([type=checkbox], [type=radio]), select, textarea, [contenteditable]";

/**
 * Listen for shortcuts, but never while somebody types, a dialog is open or
 * the person turned them off.
 */
export function listen(all: Shortcut[]): (event: KeyboardEvent) => void {
  const actions = new Map(
    all.flatMap((shortcut) => shortcut.keys.map((key) => [key, shortcut])),
  );
  let first = { key: "", at: -PAUSE };
  return (event) => {
    if (
      !preferences.keys ||
      event.defaultPrevented ||
      event.ctrlKey ||
      event.metaKey ||
      event.altKey ||
      event.isComposing ||
      (event.repeat && !actions.get(event.key)?.held) ||
      (event.target as Element).closest?.(TYPING) ||
      document.querySelector(":modal")
    ) {
      return;
    }
    const sequence = `${first.key} ${event.key}`;
    const known = event.timeStamp - first.at < PAUSE && actions.has(sequence);
    first = known
      ? { key: "", at: -PAUSE }
      : { key: event.key, at: event.timeStamp };
    const action = actions.get(known ? sequence : event.key);
    if (!action || action.run(event) === false) return;
    // The key must not end up in the field that the action opens.
    event.preventDefault();
  };
}

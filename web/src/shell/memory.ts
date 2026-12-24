/** Missing in older browsers. There each link loads a page as usual. */
export const navigation = (globalThis as { navigation?: Navigation })
  .navigation;

/**
 * The posts on screen and how far each was from the upper edge. The one with
 * the focus comes first.
 */
export type Seen = [id: string, offset: number][];

/** Where a list of posts was left. It holds no more than IDs and addresses. */
export interface Position {
  /** The profile that was reading. Nobody else continues there. */
  reader: string | undefined;
  /** A page of the list that has the first of these posts */
  from: string | undefined;
  /** The newest post on offer and the address of whatever follows it */
  head: { id: string; newer: string };
  seen: Seen;
}

/** What a history entry knows about its page */
export interface Memory {
  /** The list a detail was chosen from */
  list?: string | undefined;
  position?: Position | undefined;
  /** Where the posts of a profile were left. A list can stand next to them. */
  detail?: Position | undefined;
  /** Where a conversation was left */
  seen?: Seen | undefined;
}

/**
 * The memory of an entry, or of the current one. The destination of a
 * navigation does not know later updates in WebKit. Take the entry instead.
 */
export function recall(entry = navigation?.currentEntry): Memory {
  const state = navigation ? entry?.getState() : history.state;
  return (state as Memory | null | undefined) ?? {};
}

export function remember(memory: Memory): void {
  const state = { ...recall(), ...memory };
  if (!navigation) history.replaceState(state, "");
  // Firefox can have lost it in a tab with more than 50 entries.
  else if (navigation.currentEntry) navigation.updateCurrentEntry({ state });
  // The browser must not move a page that returns to a post by itself.
  history.scrollRestoration = state.position ? "manual" : "auto";
}

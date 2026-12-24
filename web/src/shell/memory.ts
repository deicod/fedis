/** Missing in older browsers. There each link loads a page as usual. */
export const navigation = (globalThis as { navigation?: Navigation })
  .navigation;

/** Where a list of posts was left. It holds no more than IDs and addresses. */
export interface Position {
  /** The profile that was reading. Nobody else continues there. */
  reader: string | undefined;
  /** A page of the list that has the first of these posts */
  from: string | undefined;
  /** The newest post on offer and the address of whatever follows it */
  head: { id: string; newer: string };
  /** The posts on screen and how far each was from the upper edge */
  seen: [id: string, offset: number][];
}

/** What a history entry knows about its page */
export interface Memory {
  /** The list a detail was chosen from */
  list?: string | undefined;
  position?: Position | undefined;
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
  if (navigation) navigation.updateCurrentEntry({ state });
  else history.replaceState(state, "");
  // The browser must not move a page that returns to a post by itself.
  history.scrollRestoration = state.position ? "manual" : "auto";
}

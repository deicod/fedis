/** The pages of a member in the bar and the rail */
export const entries = {
  home: "/home",
  search: "/search",
  inbox: "/notifications",
  lists: "/lists",
  write: "/publish",
  saved: "/bookmarks",
  liked: "/favourites",
} as const;

/** Those with an icon of their own. The menu behind "You" has the others. */
export type Entry = Exclude<keyof typeof entries, "saved" | "liked">;

export const orders: Record<"bar" | "rail", Entry[]> = {
  bar: ["home", "search", "write", "inbox"],
  rail: ["home", "search", "inbox", "lists", "write"],
};

/** Decisions about somebody's profiles and login, which they read without signing in */
export const APPEAL = "/appeal";

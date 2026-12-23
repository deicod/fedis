/** The pages of a member in the bar and the rail */
export const entries = {
  home: "/home",
  search: "/search",
  inbox: "/notifications",
  lists: "/lists",
  write: "/publish",
} as const;

export type Entry = keyof typeof entries;

export const orders: Record<"bar" | "rail", Entry[]> = {
  bar: ["home", "search", "write", "inbox"],
  rail: ["home", "search", "inbox", "lists", "write"],
};

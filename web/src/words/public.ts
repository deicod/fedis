import { catalog } from "./catalog.ts";

export const publicPosts = catalog({
  en: {
    title: "Public posts",
    parts: "Whose public posts",
    local: "This server",
    known: "All known servers",
    localText: "Public posts by people on this server.",
    knownText:
      "Public posts that this server knows, from here and from other servers.",
    refresh: "Refresh",
    none: "There are no public posts yet.",
    look: "Look around",
  },
  de: {
    title: "Öffentliche Beiträge",
    parts: "Wessen öffentliche Beiträge",
    local: "Dieser Server",
    known: "Alle bekannten Server",
    localText: "Öffentliche Beiträge von Personen auf diesem Server.",
    knownText:
      "Öffentliche Beiträge, die dieser Server kennt, von hier und von anderen Servern.",
    refresh: "Aktualisieren",
    none: "Es gibt noch keine öffentlichen Beiträge.",
    look: "Umsehen",
  },
});

import { catalog } from "./catalog.ts";

export const posts = catalog({
  en: {
    fresh: (count: number, more: boolean) =>
      count === 1 && !more
        ? "Show 1 new post"
        : `Show ${count}${more ? "+" : ""} new posts`,
    end: "No older posts",
    emptyHome: "Follow someone to fill this page. Search by name or handle.",
  },
  de: {
    fresh: (count: number, more: boolean) =>
      count === 1 && !more
        ? "1 neuen Beitrag zeigen"
        : `${count}${more ? "+" : ""} neue Beiträge zeigen`,
    end: "Keine älteren Beiträge",
    emptyHome:
      "Folg jemandem, um diese Seite zu füllen. Such nach Name oder Handle.",
  },
});

import { catalog } from "./catalog.ts";

export const posts = catalog({
  en: {
    fresh: (count: number, more: boolean) =>
      count === 1 && !more
        ? "Show 1 new post"
        : `Show ${count}${more ? "+" : ""} new posts`,
    end: "No older posts",
    emptyHome: "Follow someone to fill this page. Search by name or handle.",
    none: {
      saved: (profile: string) =>
        `Posts you save appear here. Only people who act for @${profile} see them.`,
      liked: () =>
        "Posts you like appear here. Their authors learn who likes them.",
    },
  },
  de: {
    fresh: (count: number, more: boolean) =>
      count === 1 && !more
        ? "1 neuen Beitrag zeigen"
        : `${count}${more ? "+" : ""} neue Beiträge zeigen`,
    end: "Keine älteren Beiträge",
    emptyHome:
      "Folg jemandem, um diese Seite zu füllen. Such nach Name oder Handle.",
    none: {
      saved: (profile: string) =>
        `Hier erscheinen Beiträge, die du speicherst. Nur wer für @${profile} handelt, sieht sie.`,
      liked: () =>
        "Hier erscheinen Beiträge, die du likst. Wer sie geschrieben hat, erfährt davon.",
    },
  },
});

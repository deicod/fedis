import { catalog } from "./catalog.ts";

/** The lists of people that belong to the acting profile */
export const people = catalog({
  en: {
    parts: "Lists of people",
    link: {
      followers: "Followers",
      following: "Following",
      requests: "Requests",
      muted: "Muted",
      blocked: "Blocked",
    },
    title: {
      followers: "Followers",
      following: "Following",
      requests: "Follow requests",
      muted: "Muted people",
      blocked: "Blocked people",
    },
    none: {
      followers: (profile: string) => `Nobody follows @${profile} yet.`,
      following: (profile: string) => `@${profile} doesn't follow anybody yet.`,
      requests: () => "There are no open requests.",
      muted: (profile: string) => `@${profile} hasn't muted anybody.`,
      blocked: (profile: string) => `@${profile} hasn't blocked anybody.`,
    },
    /** Followers and following of another profile */
    hidden: (profile: string) =>
      `Only people who act for @${profile} see this.`,
    fresh: (count: number, more: boolean) =>
      count === 1 && !more
        ? "Show 1 new person"
        : `Show ${count}${more ? "+" : ""} new people`,
    end: "No more people",
  },
  de: {
    parts: "Listen von Personen",
    link: {
      followers: "Follower",
      following: "Gefolgt",
      requests: "Anfragen",
      muted: "Stumm",
      blocked: "Blockiert",
    },
    title: {
      followers: "Follower",
      following: "Gefolgte Personen",
      requests: "Follow-Anfragen",
      muted: "Stummgeschaltete Personen",
      blocked: "Blockierte Personen",
    },
    none: {
      followers: (profile: string) => `Noch folgt niemand @${profile}.`,
      following: (profile: string) => `@${profile} folgt noch niemandem.`,
      requests: () => "Es gibt keine offenen Anfragen.",
      muted: (profile: string) => `@${profile} hat niemanden stummgeschaltet.`,
      blocked: (profile: string) => `@${profile} hat niemanden blockiert.`,
    },
    hidden: (profile: string) => `Das sieht nur, wer für @${profile} handelt.`,
    fresh: (count: number, more: boolean) =>
      count === 1 && !more
        ? "1 neue Person zeigen"
        : `${count}${more ? "+" : ""} neue Personen zeigen`,
    end: "Keine weiteren Personen",
  },
});

import type { Action, Rule } from "../api/requests.ts";
import { COUNTED } from "../api/requests.ts";
import { catalog } from "./catalog.ts";

interface Texts {
  waiting: string;
  every: string;
  about: (profile: string) => string;
  policy: string;
  wrote: (count: number) => string;
  wordless: string;
  accept: string;
  dismiss: string;
  accepted: (name: string) => string;
  dismissed: (name: string) => string;
  closed: (name: string) => string;
  /** The role allows decisions, but not to read all that is at stake. */
  hidden: string;
  fresh: (count: number, more: boolean) => string;
  none: string;
  end: string;

  scope: (profile: string) => string;
  gone: string;
  order: string;
  alone: string;
  rules: Record<Rule, string>;
  hints: Partial<Record<Rule, string>>;
  actions: Record<Action, string>;
  saved: string;
}

/** People who wait for a decision and the rules that make them wait */
export const requests = catalog<Texts>({
  en: {
    waiting: "Waiting for your decision",
    every: "Show all requests",
    about: (profile) =>
      `These people wait until you decide, and nobody tells them. Accept brings their entries to the inbox, now and in future. Dismiss removes the entries that wait here. Both count for everybody who acts for @${profile}.`,
    policy: "Who can notify you",
    wrote: (count) =>
      count >= COUNTED
        ? `wrote to you at least ${COUNTED} times`
        : count === 1
          ? "wrote to you"
          : `wrote to you ${count} times`,
    wordless: "Post without text",
    accept: "Accept",
    dismiss: "Dismiss",
    accepted: (name) =>
      `Accepted. Entries from @${name} now go to the inbox, also those that have waited.`,
    dismissed: (name) =>
      `Dismissed. If @${name} writes to you again, that makes a new request.`,
    closed: (name) =>
      `This request from @${name} is no longer open. A new one appears as a new request.`,
    hidden:
      "Your role doesn't let you read everything in this request. Ask an owner to decide.",
    fresh: (count, more) =>
      count === 1 && !more
        ? "Show 1 new request"
        : `Show ${count}${more ? "+" : ""} new requests`,
    none: "Nobody is waiting for a decision.",
    end: "No older requests",

    scope: (profile) =>
      `This counts for everybody who acts for @${profile}, and only for what arrives from now on.`,
    gone: "What is dropped is gone for good. You don't hear about it, and no later change brings it back.",
    order:
      "If several sentences fit, the strictest one counts. People whose request you have accepted always reach the inbox.",
    alone:
      "Likes, boosts and follows make no request of their own. They wait until the person mentions or quotes you.",
    rules: {
      for_not_following: "Entries from people you don't follow",
      for_not_followers: "Entries from people who don't follow you",
      for_new_accounts: "Entries from new accounts you don't follow",
      for_private_mentions: "Private mentions from people you don't follow",
      for_limited_accounts:
        "Entries from people you don't follow and the moderators have limited",
      for_bots: "Entries from bots you don't follow",
    },
    hints: {
      for_not_followers: "Also from those who follow you for less than 3 days",
      for_new_accounts: "Fedis has known them for less than 30 days.",
      for_private_mentions:
        "Answers to your own private mentions always arrive.",
    },
    actions: {
      accept: "go to the inbox",
      filter: "wait as a request",
      drop: "are dropped for good",
    },
    saved: "Saved. This counts from now on.",
  },
  de: {
    waiting: "Warten auf deine Entscheidung",
    every: "Alle Anfragen zeigen",
    about: (profile) =>
      `Diese Personen warten, bis du entscheidest, und niemand sagt es ihnen. Annehmen bringt ihre Einträge in den Eingang, jetzt und in Zukunft. Verwerfen entfernt die Einträge, die hier warten. Beides gilt für alle, die für @${profile} handeln.`,
    policy: "Wer dich benachrichtigen darf",
    wrote: (count) =>
      count >= COUNTED
        ? `hat dir mindestens ${COUNTED}-mal geschrieben`
        : count === 1
          ? "hat dir geschrieben"
          : `hat dir ${count}-mal geschrieben`,
    wordless: "Beitrag ohne Text",
    accept: "Annehmen",
    dismiss: "Verwerfen",
    accepted: (name) =>
      `Angenommen. Einträge von @${name} kommen jetzt in den Eingang, auch die, die gewartet haben.`,
    dismissed: (name) =>
      `Verworfen. Wenn dir @${name} noch einmal schreibt, wird daraus eine neue Anfrage.`,
    closed: (name) =>
      `Diese Anfrage von @${name} ist nicht mehr offen. Eine neue erscheint als neue Anfrage.`,
    hidden:
      "Mit deiner Rolle kannst du nicht alles in dieser Anfrage lesen. Bitte eine Person mit Besitzrechten, zu entscheiden.",
    fresh: (count, more) =>
      count === 1 && !more
        ? "1 neue Anfrage zeigen"
        : `${count}${more ? "+" : ""} neue Anfragen zeigen`,
    none: "Niemand wartet auf eine Entscheidung.",
    end: "Keine älteren Anfragen",

    scope: (profile) =>
      `Das gilt für alle, die für @${profile} handeln, und nur für das, was ab jetzt ankommt.`,
    gone: "Was verworfen wird, ist endgültig weg. Du erfährst nichts davon, und keine spätere Änderung bringt es zurück.",
    order:
      "Passen mehrere Sätze, zählt der strengste. Wessen Anfrage du angenommen hast, erreicht den Eingang immer.",
    alone:
      "Likes, geteilte Beiträge und Follows ergeben allein keine Anfrage. Sie warten, bis die Person dich erwähnt oder zitiert.",
    rules: {
      for_not_following: "Einträge von Personen, denen du nicht folgst,",
      for_not_followers: "Einträge von Personen, die dir nicht folgen,",
      for_new_accounts: "Einträge von neuen Konten, denen du nicht folgst,",
      for_private_mentions:
        "Private Erwähnungen von Personen, denen du nicht folgst,",
      for_limited_accounts:
        "Einträge von Personen, denen du nicht folgst und die die Moderation eingeschränkt hat,",
      for_bots: "Einträge von Bots, denen du nicht folgst,",
    },
    hints: {
      for_not_followers:
        "Auch von denen, die dir seit weniger als 3 Tagen folgen",
      for_new_accounts: "Fedis kennt sie seit weniger als 30 Tagen.",
      for_private_mentions:
        "Antworten auf deine eigenen privaten Erwähnungen kommen immer an.",
    },
    actions: {
      accept: "kommen in den Eingang",
      filter: "warten als Anfrage",
      drop: "werden endgültig verworfen",
    },
    saved: "Gespeichert. Das gilt ab jetzt.",
  },
});

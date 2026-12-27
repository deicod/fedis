import type { AlertType } from "../api/entities.ts";
import { catalog } from "./catalog.ts";

/** What several people can do together, and what else a mention can be */
type Sentence =
  | Exclude<AlertType, Together | "moderation_warning">
  | "reply"
  | "direct"
  | "quoteRequest";
type Together = "follow" | "favourite" | "reblog" | "admin.sign_up";

interface Texts {
  parts: string;
  all: string;
  mentions: string;
  requests: string;
  fresh: (count: number, more: boolean) => string;
  /** Follows the names of those who did it */
  did: Record<Sentence, string> & Record<Together, (one: boolean) => string>;
  /** A decision about the own profile, by the name that the reference gives it */
  warned: Record<string, string>;
  /** One that has no sentence here */
  decided: string;
  read: string;
  openCase: string;
  openPeople: string;
  and: string;
  others: (count: number) => string;
  new: string;
  wordless: string;
  dismiss: string;
  /** Withdrawn, replaced or answered by somebody else */
  answered: (name: string) => string;
  clear: string;
  ask: string;
  final: (profile: string) => string;
  cleared: string;
  end: string;
  none: string;
  noMentions: string;
}

export const inbox = catalog<Texts>({
  en: {
    parts: "Parts of the inbox",
    all: "Everything",
    mentions: "Mentions",
    requests: "Requests",
    fresh: (count, more) =>
      count === 1 && !more
        ? "Show 1 new entry"
        : `Show ${count}${more ? "+" : ""} new entries`,
    did: {
      follow: (one) => (one ? "follows you" : "follow you"),
      follow_request: "wants to follow you",
      mention: "mentioned you",
      reply: "replied to you",
      direct: "sent you a private mention",
      status: "published a new post",
      quote: "quoted your post",
      quoteRequest: "wants to quote your post",
      reblog: () => "boosted your post",
      favourite: () => "liked your post",
      "admin.report": "New report",
      "admin.sign_up": () => "signed up",
    },
    warned: {
      none: "This profile has received a warning.",
      mark_statuses_as_sensitive: "Media in one of your posts are covered.",
      delete_statuses: "One of your posts was removed.",
      sensitive: "All media of this profile are covered.",
      silence: "This profile is limited.",
    },
    decided: "There is a decision about this profile.",
    read: "Read the decision and appeal",
    openCase: "Open the case",
    openPeople: "Open the people queue",
    and: "and",
    others: (count) => (count === 1 ? "1 other" : `${count} others`),
    new: "New",
    wordless: "Your post without text",
    dismiss: "Dismiss",
    answered: (name) =>
      `This request from @${name} is no longer open. A new one appears as a new entry.`,
    clear: "Clear inbox",
    ask: "Clear the whole inbox?",
    final: (profile) =>
      `All entries go for good, also those you haven't seen yet and those that wait as a request. Posts and follow requests stay. Nothing changes for others who act for @${profile}.`,
    cleared: "Inbox cleared.",
    end: "No older entries",
    none: "Nothing here yet. Mentions, follows, likes and boosts appear on this page.",
    noMentions: "Nobody has mentioned you yet.",
  },
  de: {
    parts: "Teile des Eingangs",
    all: "Alles",
    mentions: "Erwähnungen",
    requests: "Anfragen",
    fresh: (count, more) =>
      count === 1 && !more
        ? "1 neuen Eintrag zeigen"
        : `${count}${more ? "+" : ""} neue Einträge zeigen`,
    did: {
      follow: (one) => (one ? "folgt dir" : "folgen dir"),
      follow_request: "möchte dir folgen",
      mention: "hat dich erwähnt",
      reply: "hat dir geantwortet",
      direct: "hat dich privat erwähnt",
      status: "hat einen neuen Beitrag veröffentlicht",
      quote: "hat deinen Beitrag zitiert",
      quoteRequest: "möchte deinen Beitrag zitieren",
      reblog: (one) =>
        one ? "hat deinen Beitrag geteilt" : "haben deinen Beitrag geteilt",
      favourite: (one) =>
        one ? "hat deinen Beitrag gelikt" : "haben deinen Beitrag gelikt",
      "admin.report": "Neue Meldung",
      "admin.sign_up": (one) =>
        one ? "hat sich registriert" : "haben sich registriert",
    },
    warned: {
      none: "Dieses Profil wurde verwarnt.",
      mark_statuses_as_sensitive:
        "Medien in einem deiner Beiträge sind verdeckt.",
      delete_statuses: "Einer deiner Beiträge wurde entfernt.",
      sensitive: "Alle Medien dieses Profils sind verdeckt.",
      silence: "Dieses Profil ist eingeschränkt.",
    },
    decided: "Es gibt eine Entscheidung zu diesem Profil.",
    read: "Entscheidung lesen und Einspruch erheben",
    openCase: "Fall öffnen",
    openPeople: "Personenliste öffnen",
    and: "und",
    others: (count) => (count === 1 ? "1 weitere Person" : `${count} weitere`),
    new: "Neu",
    wordless: "Dein Beitrag ohne Text",
    dismiss: "Entfernen",
    answered: (name) =>
      `Diese Anfrage von @${name} ist nicht mehr offen. Eine neue erscheint als neuer Eintrag.`,
    clear: "Eingang leeren",
    ask: "Den ganzen Eingang leeren?",
    final: (profile) =>
      `Alle Einträge verschwinden endgültig, auch die, die du noch nicht gesehen hast oder die als Anfrage warten. Beiträge und Follow-Anfragen bleiben. Für andere, die für @${profile} handeln, ändert sich nichts.`,
    cleared: "Eingang geleert.",
    end: "Keine älteren Einträge",
    none: "Hier ist noch nichts. Auf dieser Seite erscheinen Erwähnungen, Follows, Likes und geteilte Beiträge.",
    noMentions: "Bisher hat dich niemand erwähnt.",
  },
});

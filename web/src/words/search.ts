import { catalog } from "./catalog.ts";

/** Each example with what it finds. Fedis understands the English words only. */
const operators = {
  en: [
    ['"good morning"', "exactly these words next to each other"],
    ["-rain", "without this word"],
    ["#garden", "with this hashtag"],
    ["from:me from:@dave", "written by you or somebody else"],
    ["in:library", "yours, or that you liked, boosted, saved or voted on"],
    ["in:public", "public posts whose authors want to be found"],
    ["has:image has:video has:audio", "with such a file"],
    ["has:poll has:link", "with a poll or a link"],
    [
      "is:reply is:quote is:sensitive",
      "answers, quotes or posts with a warning",
    ],
    ["language:de", "in this language"],
    ["before:2026-12-24 after: during:", "from that time"],
  ],
  de: [
    ['"guten Morgen"', "genau diese Wörter nebeneinander"],
    ["-regen", "ohne dieses Wort"],
    ["#garten", "mit diesem Hashtag"],
    ["from:me from:@dave", "von dir oder jemand anderem"],
    [
      "in:library",
      "deine, oder die du gelikt, geboostet, gespeichert oder bei denen du abgestimmt hast",
    ],
    ["in:public", "öffentliche Beiträge von allen, die gefunden werden wollen"],
    ["has:image has:video has:audio", "mit so einer Datei"],
    ["has:poll has:link", "mit einer Umfrage oder einem Link"],
    [
      "is:reply is:quote is:sensitive",
      "Antworten, Zitate oder Beiträge mit Warnung",
    ],
    ["language:de", "in dieser Sprache"],
    ["before:2026-12-24 after: during:", "aus dieser Zeit"],
  ],
} as const;

export const search = catalog({
  en: {
    label: "Names, handles, addresses, hashtags or words",
    submit: "Search",
    title: (q: string) => `Search for ${q}`,
    parts: "Kinds of results",
    everything: "Everything",
    accounts: "People",
    hashtags: "Hashtags",
    statuses: "Posts",
    all: {
      accounts: "All people",
      hashtags: "All hashtags",
      statuses: "All posts",
    },
    operators: operators.en as readonly (readonly [string, string])[],
    narrow: "Find posts more precisely",
    combine:
      "Combine these with a word. Only from:me and in:library work alone.",
    none: (q: string) => `Fedis found nothing for “${q}”.`,
    unknown: (name: string) =>
      `Fedis can't find ${name}. Check it for mistakes. The other server may also be out of reach or blocked here.`,
    refused:
      "Fedis doesn't understand this search. Quotation marks come in pairs, and operators need a word next to them.",
    long: "This is too long for a search. Try fewer words.",
    visitor: "Sign in to find posts, more results and people on other servers.",
    end: "No more results",
    handover: "Open from another server",
    nothing: "This link names no person and no post.",
    instead: "Search instead",
  },
  de: {
    label: "Namen, Handles, Adressen, Hashtags oder Wörter",
    submit: "Suchen",
    title: (q: string) => `Suche nach ${q}`,
    parts: "Arten von Ergebnissen",
    everything: "Alles",
    accounts: "Personen",
    hashtags: "Hashtags",
    statuses: "Beiträge",
    all: {
      accounts: "Alle Personen",
      hashtags: "Alle Hashtags",
      statuses: "Alle Beiträge",
    },
    operators: operators.de as readonly (readonly [string, string])[],
    narrow: "Beiträge genauer finden",
    combine:
      "Kombinier das mit einem Wort. Nur from:me und in:library gehen allein.",
    none: (q: string) => `Fedis hat nichts zu „${q}“ gefunden.`,
    unknown: (name: string) =>
      `Fedis kann ${name} nicht finden. Prüf es auf Fehler. Vielleicht ist der andere Server auch nicht erreichbar oder hier blockiert.`,
    refused:
      "Fedis versteht diese Suche nicht. Anführungszeichen gehören paarweise, und Operatoren brauchen ein Wort daneben.",
    long: "Das ist zu lang für eine Suche. Versuch es mit weniger Wörtern.",
    visitor:
      "Melde dich an, um Beiträge, mehr Ergebnisse und Personen auf anderen Servern zu finden.",
    end: "Keine weiteren Ergebnisse",
    handover: "Von einem anderen Server öffnen",
    nothing: "Dieser Link nennt weder eine Person noch einen Beitrag.",
    instead: "Stattdessen suchen",
  },
});

export const hashtags = catalog({
  en: {
    follow: "Follow",
    unfollow: "Unfollow",
    about:
      "Public posts that Fedis knows. You see those of others here even if you don't follow them.",
    followed: (name: string) =>
      `You follow #${name} now. Public posts with it appear in Home.`,
    unfollowed: (name: string) =>
      `You no longer follow #${name}. Posts leave Home unless you follow their authors.`,
    none: (name: string) => `Fedis knows no public post with #${name} yet.`,
    invalid:
      "This can't be a hashtag. It needs a letter and no spaces or signs.",
  },
  de: {
    follow: "Folgen",
    unfollow: "Entfolgen",
    about:
      "Öffentliche Beiträge, die Fedis kennt. Du siehst sie hier auch, wenn du den Personen nicht folgst.",
    followed: (name: string) =>
      `Du folgst jetzt #${name}. Öffentliche Beiträge damit erscheinen auf dem Start.`,
    unfollowed: (name: string) =>
      `Du folgst #${name} nicht mehr. Beiträge verschwinden vom Start, wenn du den Personen nicht folgst.`,
    none: (name: string) =>
      `Fedis kennt noch keinen öffentlichen Beitrag mit #${name}.`,
    invalid:
      "Das kann kein Hashtag sein. Es braucht einen Buchstaben und keine Leer- oder Sonderzeichen.",
  },
});

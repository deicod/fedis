import type { Category } from "../api/reporting.ts";
import type { Step } from "../api/cases.ts";
import { catalog } from "./catalog.ts";

/** The queue and its cases. Names are whole handles without the first @. */
export const cases = catalog({
  en: {
    /** Behind the last page nobody has counted. */
    waiting: (count: string) =>
      count === "1" ? "1 case is waiting." : `${count} cases are waiting.`,
    none: "No case is waiting.",
    noneClosed: "No case has been closed yet.",
    showClosed: "Closed cases",
    showWaiting: "Waiting cases",
    more: "Show more cases",
    denied:
      "You aren't appointed to read reports. Ask whoever runs this server.",
    ended:
      "Your login for staff work has ended. This page stays as it was until you confirm that it's you.",
    posts: (count: number) => (count === 1 ? "1 post" : `${count} posts`),
    you: "You",
    colleague: "A colleague",

    case: "Case",
    about: (name: string) => `Case about @${name}`,
    queue: "All waiting cases",
    missing: "This case is gone, or your staff rights don't cover it.",
    open: "Open. Nobody has taken this case.",
    yours: "Open. You have taken this case.",
    theirs: "Open. A colleague has taken this case.",
    closed: (when: string, by?: "you" | "colleague") =>
      by === undefined
        ? `Closed ${when}`
        : `Closed ${when} by ${by === "you" ? "you" : "a colleague"}`,
    steps: {
      assign_to_self: "Take",
      unassign: "Release",
      resolve: "Close case",
      reopen: "Reopen",
    } satisfies Record<Step, string>,
    done: "Case closed.",
    last: "Case closed. No other case is waiting for you.",
    reopened: "Case reopened.",
    closing: "Nobody is notified. You can reopen the case later.",
    unsaved: "Save the reason first, or cancel the correction.",
    newer: "Someone else changed this case. This is its current state.",

    suspended: "This profile is suspended.",
    limited: "This profile is limited.",
    covered: "All media of this profile are covered.",
    fromHere: (when: string) => `Reported by someone on this server, ${when}`,
    from: (host: string, when: string) => `Reported by ${host}, ${when}`,
    comment: "Comment",
    noComment: "The report has no comment.",
    signals: {
      duplicate: "The same text was sent several times.",
      mention_burst: "Many people were mentioned within a short time.",
    } as Record<string, string>,

    reason: "Reason",
    reasons: {
      violation: "Breaks a rule",
      spam: "Spam",
      legal: "Breaks the law",
      other: "Something else",
    } satisfies Record<Category, string>,
    correct: "Correct",
    rules: "Rules",
    rulesMissing: "The rules of this server can't be loaded.",
    save: "Save reason",
    saved: "Reason saved.",
    reasonNewer: (reason: string) =>
      `Someone else has corrected this case since you began. It now says: ${reason}. If you save again, your choice replaces theirs.`,

    reported: "Reported posts",
    noPosts: "The report is about the profile and names no post.",
    recorded:
      "Not everyone can read some of these posts. Fedis records who opens which one, so open only what you need.",
    /** The number of a post without anything else to call it */
    hidden: (at: number) => `Post ${at}, not public or gone`,
    look: "Open and record",
    edited: "Edited since the report.",
    lookAtFirst: "Open the reported version and record",
    lookAtOriginal: "Open the saved original and record",
    kept: "This is the post as it was reported.",
    noText: "This post has no text.",
    boosted: (name: string) => `Boost of a post by @${name}`,
    boost: "Boost of another post",
    original: "Original post",
    quoted: (name: string) => `Quotes @${name}`,
    file: "File without a description",
    files: "The files themselves can't be opened here.",
    lost: "Fedis has kept nothing of this post, or your staff rights don't cover it.",
  },
  de: {
    waiting: (count: string) =>
      count === "1" ? "1 Fall wartet." : `${count} Fälle warten.`,
    none: "Es wartet kein Fall.",
    noneClosed: "Noch ist kein Fall abgeschlossen.",
    showClosed: "Abgeschlossene Fälle",
    showWaiting: "Wartende Fälle",
    more: "Weitere Fälle zeigen",
    denied:
      "Du bist nicht dafür eingesetzt, Meldungen zu lesen. Frag die Person, die diesen Server betreibt.",
    ended:
      "Deine Anmeldung für die Moderation ist abgelaufen. Diese Seite bleibt, wie sie war, bis du bestätigst, dass du es bist.",
    posts: (count: number) => (count === 1 ? "1 Beitrag" : `${count} Beiträge`),
    you: "Du",
    colleague: "Jemand anderes",

    case: "Fall",
    about: (name: string) => `Fall zu @${name}`,
    queue: "Alle wartenden Fälle",
    missing:
      "Diesen Fall gibt es nicht mehr, oder deine Rechte in der Moderation reichen dafür nicht.",
    open: "Offen. Niemand hat diesen Fall übernommen.",
    yours: "Offen. Du hast diesen Fall übernommen.",
    theirs: "Offen. Jemand anderes hat diesen Fall übernommen.",
    closed: (when: string, by?: "you" | "colleague") =>
      by === undefined
        ? `Abgeschlossen ${when}`
        : `Abgeschlossen ${when} von ${by === "you" ? "dir" : "jemand anderem"}`,
    steps: {
      assign_to_self: "Übernehmen",
      unassign: "Freigeben",
      resolve: "Fall abschließen",
      reopen: "Wieder öffnen",
    },
    done: "Fall abgeschlossen.",
    last: "Fall abgeschlossen. Kein anderer Fall wartet auf dich.",
    reopened: "Fall wieder geöffnet.",
    closing:
      "Niemand wird benachrichtigt. Du kannst den Fall später wieder öffnen.",
    unsaved: "Speichere erst den Grund, oder brich die Korrektur ab.",
    newer:
      "Jemand anderes hat diesen Fall geändert. Das ist der aktuelle Stand.",

    suspended: "Dieses Profil ist gesperrt.",
    limited: "Dieses Profil ist eingeschränkt.",
    covered: "Alle Medien dieses Profils sind verdeckt.",
    fromHere: (when: string) =>
      `Gemeldet von jemandem auf diesem Server, ${when}`,
    from: (host: string, when: string) => `Gemeldet von ${host}, ${when}`,
    comment: "Kommentar",
    noComment: "Die Meldung hat keinen Kommentar.",
    signals: {
      duplicate: "Derselbe Text wurde mehrmals gesendet.",
      mention_burst: "In kurzer Zeit wurden viele Personen erwähnt.",
    } as Record<string, string>,

    reason: "Grund",
    reasons: {
      violation: "Verstößt gegen eine Regel",
      spam: "Spam",
      legal: "Verstößt gegen das Gesetz",
      other: "Etwas anderes",
    },
    correct: "Korrigieren",
    rules: "Regeln",
    rulesMissing: "Die Regeln dieses Servers lassen sich nicht laden.",
    save: "Grund speichern",
    saved: "Grund gespeichert.",
    reasonNewer: (reason: string) =>
      `Jemand anderes hat diesen Fall korrigiert, seit du angefangen hast. Jetzt steht dort: ${reason}. Speicherst du noch einmal, ersetzt deine Auswahl diese.`,

    reported: "Gemeldete Beiträge",
    noPosts: "Die Meldung betrifft das Profil und nennt keinen Beitrag.",
    recorded:
      "Einige dieser Beiträge können nicht alle lesen. Fedis hält fest, wer welchen öffnet. Öffne also nur, was du brauchst.",
    hidden: (at: number) => `Beitrag ${at}, nicht öffentlich oder gelöscht`,
    look: "Öffnen und festhalten",
    edited: "Seit der Meldung bearbeitet.",
    lookAtFirst: "Gemeldete Fassung öffnen und festhalten",
    lookAtOriginal: "Gespeicherten Originalbeitrag öffnen und festhalten",
    kept: "So sah der Beitrag aus, als er gemeldet wurde.",
    noText: "Dieser Beitrag hat keinen Text.",
    boosted: (name: string) => `Geteilter Beitrag von @${name}`,
    boost: "Geteilter Beitrag",
    original: "Originalbeitrag",
    quoted: (name: string) => `Zitiert @${name}`,
    file: "Datei ohne Beschreibung",
    files: "Die Dateien selbst lassen sich hier nicht öffnen.",
    lost: "Fedis hat von diesem Beitrag nichts aufbewahrt, oder deine Rechte in der Moderation reichen dafür nicht.",
  },
});

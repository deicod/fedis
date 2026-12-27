import type { Category } from "../api/reporting.ts";
import type { Kind, Step } from "../api/cases.ts";
import { catalog } from "./catalog.ts";

/** The queue and its cases. Names are whole handles without the first @. */
export const cases = catalog({
  en: {
    /** Behind the last page nobody has counted. */
    waiting: (count: string) =>
      count === "1" ? "1 case is waiting." : `${count} cases are waiting.`,
    list: "Cases",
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
    removed: "Staff have removed this post.",
    at: (at: number) => `Post ${at}`,

    earlier: "Earlier decisions",
    noDecisions: "Nobody has decided anything about this profile yet.",
    all: (count: number) => `Show all ${count} decisions`,
    noHistory: "The earlier decisions can't be loaded.",
    past: {
      none: "Warned",
      mark_as_sensitive: "Media in a post covered",
      delete: "Post removed",
      sensitive: "All media covered",
      silence: "Limited",
      suspend: "Suspended",
      disable: "Login frozen",
    } satisfies Record<Kind, string>,
    byYou: "by you",
    byColleague: "by a colleague",
    lifted: (when: string) => `lifted ${when}`,
    here: "in this case",
    elsewhere: "Open that case",

    decision: "Decision",
    choices: {
      close: "Only close the case",
      none: "Warn",
      mark_as_sensitive: "Cover media in posts",
      delete: "Remove posts",
      sensitive: "Cover all media",
      silence: "Limit",
      suspend: "Suspend",
      disable: "Freeze a login",
    } satisfies Record<Kind | "close", string>,
    barred: "Your staff rights cover no decision about the profile itself.",
    /** What a decision does. `host` is the server of a remote profile. */
    effects: {
      none: () =>
        "The owners receive a notice with the reason and rules of this case. Nothing else changes.",
      mark_as_sensitive: () =>
        "Images and videos in the post stay hidden until somebody opens them.",
      delete: (host) =>
        host
          ? `Nobody can read the post here any more. This is final, because Fedis won't accept it again. It stays on ${host}.`
          : "Nobody can read the post any more. Fedis asks other servers to delete their copies, and those don't come back.",
      sensitive: () =>
        "Images and videos in all posts of this profile stay hidden until somebody opens them, also in new posts.",
      silence: () =>
        "Search and public feeds hide the profile. Followers keep seeing it. People have to approve its new follows.",
      suspend: (host) =>
        host
          ? `The profile and its posts disappear from this server. They stay on ${host}.`
          : "The profile and its posts disappear. Its members can no longer use it, but keep their other profiles.",
      disable: () =>
        "This person is signed out everywhere and can't sign in again. What the profiles have published stays.",
    } satisfies Record<Kind, (host: string | null) => string>,
    toldOwners:
      "The owners can appeal for 20 days. They learn neither who decided nor who reported this.",
    toldPerson:
      "This person can appeal for 20 days, but learns neither who decided nor who reported this.",
    toldNobody: "Nobody is notified, neither the profile nor its server.",
    twice:
      "This already applies. With a second decision it lasts until both have been lifted.",
    which: "Which posts",
    login: "Which login",
    loginName: (role: string, id: string) => `${role}, login ${id}`,
    shut: "can't sign in",
    frozenLogin: "A login of this profile is frozen.",
    reach: (count: number) =>
      count === 1
        ? "This login acts for one profile:"
        : `This login acts for ${count} profiles and ends for all of them:`,
    noReach:
      "Your staff rights don't cover every profile of this login, so you can't freeze it.",
    note: "Private note",
    noteHint: "Only staff can read it.",
    choosePost: "Choose at least one post first.",
    chooseLogin: "Choose a login first and read which profiles it acts for.",
    take: {
      none: () => "Warn and close case",
      mark_as_sensitive: () => "Cover media and close case",
      delete: (count) =>
        `Remove ${count === 1 ? "post" : `${count || ""} posts`.trim()} and close case`,
      sensitive: () => "Cover all media and close case",
      silence: () => "Limit and close case",
      suspend: () => "Suspend and close case",
      disable: () => "Freeze login and close case",
    } satisfies Record<Kind, (count: number) => string>,
    taken: {
      none: (name) => `@${name} warned.`,
      mark_as_sensitive: (_, count) =>
        count === 1
          ? "Media in 1 post covered."
          : `Media in ${count} posts covered.`,
      delete: (_, count) =>
        count === 1 ? "Post removed." : `${count} posts removed.`,
      sensitive: (name) => `All media of @${name} covered.`,
      silence: (name) => `@${name} limited.`,
      suspend: (name) => `@${name} suspended.`,
      disable: () => "Login frozen.",
    } satisfies Record<Kind, (name: string, count: number) => string>,
    partly: (taken: string, why: string) =>
      `${taken} The case is still open. ${why}`,
    confirmFirst: "Closing it needs a fresh login.",
    nothing: "Nothing was decided.",
    arrived: "Your last decision has arrived after all. Check it and go on.",
    changed:
      "This case or this profile has changed since you read it. Check it and go on.",
    reachNewer:
      "This login acts for other profiles now. Check the list and go on.",
    uncovered:
      "Your staff rights don't cover this decision, or somebody else was faster.",
    unknown:
      "Fedis hasn't confirmed this decision. Try again. It counts only once.",
  },
  de: {
    waiting: (count: string) =>
      count === "1" ? "1 Fall wartet." : `${count} Fälle warten.`,
    list: "Fälle",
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
    removed: "Die Moderation hat diesen Beitrag entfernt.",
    at: (at: number) => `Beitrag ${at}`,

    earlier: "Frühere Entscheidungen",
    noDecisions: "Zu diesem Profil hat noch niemand etwas entschieden.",
    all: (count: number) => `Alle ${count} Entscheidungen zeigen`,
    noHistory: "Die früheren Entscheidungen lassen sich nicht laden.",
    past: {
      none: "Verwarnt",
      mark_as_sensitive: "Medien in einem Beitrag verdeckt",
      delete: "Beitrag entfernt",
      sensitive: "Alle Medien verdeckt",
      silence: "Eingeschränkt",
      suspend: "Gesperrt",
      disable: "Anmeldung eingefroren",
    },
    byYou: "von dir",
    byColleague: "von jemand anderem",
    lifted: (when: string) => `aufgehoben ${when}`,
    here: "in diesem Fall",
    elsewhere: "Diesen Fall öffnen",

    decision: "Entscheidung",
    choices: {
      close: "Den Fall nur abschließen",
      none: "Verwarnen",
      mark_as_sensitive: "Medien in Beiträgen verdecken",
      delete: "Beiträge entfernen",
      sensitive: "Alle Medien verdecken",
      silence: "Einschränken",
      suspend: "Sperren",
      disable: "Eine Anmeldung einfrieren",
    },
    barred:
      "Deine Rechte in der Moderation reichen für keine Entscheidung über das Profil selbst.",
    effects: {
      none: () =>
        "Wer Besitzrechte hat, bekommt eine Nachricht mit dem Grund und den Regeln dieses Falls. Sonst ändert sich nichts.",
      mark_as_sensitive: () =>
        "Bilder und Videos in dem Beitrag bleiben verdeckt, bis jemand sie öffnet.",
      delete: (host) =>
        host
          ? `Hier kann niemand den Beitrag mehr lesen. Das ist endgültig, denn Fedis nimmt ihn nicht wieder an. Auf ${host} bleibt er.`
          : "Niemand kann den Beitrag mehr lesen. Fedis bittet andere Server, ihre Kopien zu löschen, und die kommen nicht zurück.",
      sensitive: () =>
        "Bilder und Videos in allen Beiträgen dieses Profils bleiben verdeckt, bis jemand sie öffnet, auch in neuen Beiträgen.",
      silence: () =>
        "Suche und öffentliche Seiten zeigen das Profil nicht mehr. Wer ihm folgt, sieht es weiter. Neuen Folgeanfragen des Profils müssen andere erst zustimmen.",
      suspend: (host) =>
        host
          ? `Das Profil und seine Beiträge verschwinden von diesem Server. Auf ${host} bleiben sie.`
          : "Das Profil und seine Beiträge verschwinden. Seine Mitglieder können es nicht mehr nutzen, behalten aber ihre anderen Profile.",
      disable: () =>
        "Diese Person wird überall abgemeldet und kann sich nicht mehr anmelden. Was die Profile veröffentlicht haben, bleibt.",
    },
    toldOwners:
      "Wer Besitzrechte hat, kann 20 Tage lang Einspruch erheben, erfährt aber weder, wer entschieden hat, noch, wer das gemeldet hat.",
    toldPerson:
      "Diese Person kann 20 Tage lang Einspruch erheben, erfährt aber weder, wer entschieden hat, noch, wer das gemeldet hat.",
    toldNobody:
      "Niemand wird benachrichtigt, weder das Profil noch sein Server.",
    twice:
      "Das gilt schon. Mit einer zweiten Entscheidung gilt es, bis beide aufgehoben sind.",
    which: "Welche Beiträge",
    login: "Welche Anmeldung",
    loginName: (role: string, id: string) => `${role}, Anmeldung ${id}`,
    shut: "kann sich nicht anmelden",
    frozenLogin: "Eine Anmeldung dieses Profils ist eingefroren.",
    reach: (count: number) =>
      count === 1
        ? "Diese Anmeldung handelt für ein Profil:"
        : `Diese Anmeldung handelt für ${count} Profile und endet für alle:`,
    noReach:
      "Deine Rechte in der Moderation reichen nicht für jedes Profil dieser Anmeldung. Deshalb kannst du sie nicht einfrieren.",
    note: "Interne Notiz",
    noteHint: "Nur die Moderation kann sie lesen.",
    choosePost: "Wähle erst mindestens einen Beitrag.",
    chooseLogin:
      "Wähle erst eine Anmeldung, und lies, für welche Profile sie handelt.",
    take: {
      none: () => "Verwarnen und Fall abschließen",
      mark_as_sensitive: () => "Medien verdecken und Fall abschließen",
      delete: (count) =>
        `${count === 1 ? "Beitrag" : `${count || ""} Beiträge`.trim()} entfernen und Fall abschließen`,
      sensitive: () => "Alle Medien verdecken und Fall abschließen",
      silence: () => "Einschränken und Fall abschließen",
      suspend: () => "Sperren und Fall abschließen",
      disable: () => "Anmeldung einfrieren und Fall abschließen",
    },
    taken: {
      none: (name) => `@${name} verwarnt.`,
      mark_as_sensitive: (_, count) =>
        count === 1
          ? "Medien in 1 Beitrag verdeckt."
          : `Medien in ${count} Beiträgen verdeckt.`,
      delete: (_, count) =>
        count === 1 ? "Beitrag entfernt." : `${count} Beiträge entfernt.`,
      sensitive: (name) => `Alle Medien von @${name} verdeckt.`,
      silence: (name) => `@${name} eingeschränkt.`,
      suspend: (name) => `@${name} gesperrt.`,
      disable: () => "Anmeldung eingefroren.",
    },
    partly: (taken: string, why: string) =>
      `${taken} Der Fall ist noch offen. ${why}`,
    confirmFirst: "Zum Abschließen musst du dich noch einmal anmelden.",
    nothing: "Es wurde nichts entschieden.",
    arrived:
      "Deine letzte Entscheidung ist doch angekommen. Sieh sie dir an, und mach dann weiter.",
    changed:
      "Dieser Fall oder dieses Profil hat sich geändert, seit du es gelesen hast. Sieh es dir an, und mach dann weiter.",
    reachNewer:
      "Diese Anmeldung handelt jetzt für andere Profile. Sieh dir die Liste an, und mach dann weiter.",
    uncovered:
      "Deine Rechte in der Moderation reichen für diese Entscheidung nicht, oder jemand anderes war schneller.",
    unknown:
      "Fedis hat diese Entscheidung nicht bestätigt. Versuch es noch einmal. Sie zählt nur einmal.",
  },
});

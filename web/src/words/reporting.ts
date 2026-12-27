import type { Category } from "../api/reporting.ts";
import { catalog } from "./catalog.ts";

/** Reporting somebody. Names are whole handles without the first @. */
export const reporting = catalog({
  en: {
    title: (name: string) => `Report @${name}`,
    about: (name: string) =>
      `This goes to the moderators of this server. Nobody tells @${name}.`,
    reason: "What is wrong?",
    reasons: {
      violation: "It breaks a rule of this server",
      spam: "It is spam",
      legal: "It breaks the law",
      other: "Something else",
    } satisfies Record<Category, string>,
    noReason: "Choose what is wrong.",
    rules: "Which rule?",
    noRule: "Choose at least one rule.",
    /** The rules did not arrive. */
    rulesMissing: "The rules of this server can't be loaded.",

    posts: "Posts",
    postsHint:
      "The moderators can read the posts you select, whoever else can see them.",
    choose: (name: string) => `Choose posts by @${name}`,
    older: "Show older posts",
    noMore: (name: string) => `Fedis knows no more posts by @${name}.`,
    selected: (count: number, most: number) => `${count} of ${most} selected`,
    files: (count: number) => (count === 1 ? "1 file" : `${count} files`),
    poll: "Poll",
    /** Selected posts that the report cannot contain any more */
    gone: (count: number) =>
      count === 1
        ? "A post you selected is gone or no longer visible to you. The report doesn't contain it any more."
        : `${count} posts you selected are gone or no longer visible to you. The report doesn't contain them any more.`,

    comment: "Comment",
    commentHint: "What else should the moderators know? This can stay empty.",
    forward: (host: string) => `Also send it to ${host}`,
    forwardHint: (host: string) =>
      `${host} then gets your comment and the selected posts, but not your name. Both can still show who sent the report.`,
    send: "Send report",

    changed: "Nothing was sent. Check the report and send it again.",
    unsure:
      "Fedis hasn't confirmed the report. It may have arrived. If you send it again, the moderators can get it twice.",

    sent: "Report sent",
    received: "The moderators of this server have your report.",
    forwarded: (host: string) => `It is on its way to ${host} as well.`,
    notForwarded: (host: string) =>
      `It can't be sent to ${host}, so only the moderators here have it.`,
    now: (name: string) => `Do you want to see less of @${name}?`,
    done: "Done",
  },
  de: {
    title: (name: string) => `@${name} melden`,
    about: (name: string) =>
      `Das geht an die Moderation dieses Servers. @${name} erfährt nichts davon.`,
    reason: "Was ist das Problem?",
    reasons: {
      violation: "Verstößt gegen eine Regel dieses Servers",
      spam: "Ist Spam",
      legal: "Verstößt gegen das Gesetz",
      other: "Etwas anderes",
    },
    noReason: "Wähl aus, was das Problem ist.",
    rules: "Welche Regel?",
    noRule: "Wähl mindestens eine Regel.",
    rulesMissing: "Die Regeln dieses Servers lassen sich nicht laden.",

    posts: "Beiträge",
    postsHint:
      "Die Moderation kann die ausgewählten Beiträge lesen, egal wer sie sonst sieht.",
    choose: (name: string) => `Beiträge von @${name} auswählen`,
    older: "Ältere Beiträge zeigen",
    noMore: (name: string) =>
      `Fedis kennt keine weiteren Beiträge von @${name}.`,
    selected: (count: number, most: number) =>
      `${count} von ${most} ausgewählt`,
    files: (count: number) => (count === 1 ? "1 Datei" : `${count} Dateien`),
    poll: "Umfrage",
    gone: (count: number) =>
      count === 1
        ? "Ein ausgewählter Beitrag ist weg oder für dich nicht mehr sichtbar. Die Meldung enthält ihn nicht mehr."
        : `${count} ausgewählte Beiträge sind weg oder für dich nicht mehr sichtbar. Die Meldung enthält sie nicht mehr.`,

    comment: "Kommentar",
    commentHint:
      "Was sollte die Moderation noch wissen? Das kann leer bleiben.",
    forward: (host: string) => `Auch an ${host} senden`,
    forwardHint: (host: string) =>
      `${host} bekommt dann deinen Kommentar und die ausgewählten Beiträge, aber nicht deinen Namen. Beides kann trotzdem zeigen, von wem die Meldung ist.`,
    send: "Meldung senden",

    changed:
      "Es wurde nichts gesendet. Prüf die Meldung und sende sie noch einmal.",
    unsure:
      "Fedis hat die Meldung nicht bestätigt. Vielleicht ist sie angekommen. Wenn du sie noch einmal sendest, bekommt die Moderation sie womöglich doppelt.",

    sent: "Meldung gesendet",
    received: "Die Moderation dieses Servers hat deine Meldung.",
    forwarded: (host: string) => `Sie ist auch auf dem Weg zu ${host}.`,
    notForwarded: (host: string) =>
      `An ${host} lässt sie sich nicht senden. Sie liegt nur bei der Moderation hier.`,
    now: (name: string) => `Möchtest du weniger von @${name} sehen?`,
    done: "Fertig",
  },
});

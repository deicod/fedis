import type { Outcome } from "../account/appealing.svelte.ts";
import type { Notice } from "../api/appealing.ts";
import type { Kind } from "../api/cases.ts";
import { catalog } from "./catalog.ts";

/**
 * For the person that a decision is about. The texts never mention that others
 * have reported or decided anything. Names are handles without the @.
 */
export const appealing = catalog({
  en: {
    title: "Decisions and appeals",

    about:
      "If this server has restricted your profile, your login or a post, you can read why and appeal here. You don't have to sign in for that.",
    ask: "Send me a code",
    notAsked: "Fedis didn't accept this address. Check it and try again.",
    have: "I have the code already",
    sent: "If there are decisions for this address, an email is on its way. Only the newest one works, for 15 minutes.",
    code: "Code from the email",
    wrong:
      "This code doesn't work. Only the newest email counts, for 15 minutes.",
    another: "Send me another code",
    expired:
      "Your code no longer works, so this page may be out of date. With another one you can go on.",
    copyDraft: "Copy any unsent text before requesting another code.",

    none: "There are no decisions for you here. If you no longer own a profile, its owners read what concerns it.",
    list: "Decisions",
    older: "Show older decisions",

    names: {
      none: (name) => `Warning for @${name}`,
      mark_as_sensitive: (name) => `Media in a post by @${name} covered`,
      delete: (name) => `Post by @${name} removed`,
      sensitive: (name) => `All media of @${name} covered`,
      silence: (name) => `@${name} limited`,
      suspend: (name) => `@${name} suspended`,
      disable: () => "Your login frozen",
    } satisfies Record<Kind, (name: string) => string>,
    post: (when: string) => `This is about your post of ${when}.`,
    open: "Open the post",
    reasons: {
      violation: "Reason: a rule of this server",
      spam: "Reason: spam",
      legal: "Reason: the law",
      other: "Reason: something else",
      moderation: "No reason was given.",
    } satisfies Record<Notice["reason"], string>,
    rules: "Reason: these rules",
    effects: {
      none: "A warning restricts nothing.",
      mark_as_sensitive:
        "This decision covers images and videos in the post until somebody opens them.",
      delete:
        "This decision hides the post. Fedis has asked other servers to delete their copies, and those don't come back.",
      sensitive:
        "This decision covers images and videos in all posts of this profile until somebody opens them, including new posts.",
      silence:
        "This decision hides the profile from search and public feeds. Followers keep seeing it. People have to approve its new follows.",
      suspend:
        "This decision hides the profile and its posts. It removes access to this profile for every member.",
      disable:
        "This decision signs you out everywhere and prevents sign-in. Your published posts stay up.",
    } satisfies Record<Kind, string>,

    deadline: (when: string) => `The appeal deadline is ${when}.`,
    closed: "The time to appeal is over.",
    lifted: (when: string) =>
      `Lifted on ${when}. This decision no longer applies.`,
    waiting: (own: boolean) =>
      `${own ? "You have" : "Another owner has"} appealed. The answer will appear here.`,
    approved: "The appeal was approved.",
    rejected: "The appeal was rejected.",
    yours: "Your appeal",

    appeal: "Appeal",
    why: "Why should this decision change?",
    once: "Each decision can be appealed only once, and nobody can change the text later.",
    shared:
      "This appeal counts for every owner of the profile. They can all see its outcome. Only you can read your text here.",
    send: "Send appeal",
    cancel: "Cancel",
    empty: "Write why this decision should change.",
    long: "Use 2,000 characters or fewer.",
    refused: {
      unconfirmed:
        "Fedis hasn't confirmed your appeal. Try again. It counts only once.",
      expired:
        "Fedis hasn't confirmed your appeal. Request another code to check it.",
      taken:
        "Another owner has already appealed this decision. Your text wasn't sent.",
      late: "The time to appeal is over. Your text wasn't sent.",
      gone: "You no longer own this profile, so you can't appeal. Your text wasn't sent.",
    } satisfies Record<Exclude<Outcome, "sent">, string>,
  },
  de: {
    title: "Entscheidungen und Einsprüche",

    about:
      "Hat dieser Server dein Profil, deine Anmeldung oder einen Beitrag eingeschränkt, liest du hier den Grund und kannst Einspruch erheben. Dafür musst du dich nicht anmelden.",
    ask: "Code anfordern",
    notAsked:
      "Fedis hat diese Adresse nicht angenommen. Prüf sie und versuch es noch einmal.",
    have: "Ich habe den Code schon",
    sent: "Wenn es Entscheidungen zu dieser Adresse gibt, ist eine E-Mail unterwegs. Nur die neueste gilt, und zwar 15 Minuten.",
    code: "Code aus der E-Mail",
    wrong:
      "Dieser Code funktioniert nicht. Nur die neueste E-Mail gilt, und zwar 15 Minuten.",
    another: "Neuen Code anfordern",
    expired:
      "Dein Code gilt nicht mehr. Diese Seite ist deshalb vielleicht veraltet. Mit einem neuen geht es weiter.",
    copyDraft:
      "Kopiere ungesendeten Text, bevor du einen neuen Code anforderst.",

    none: "Für dich gibt es hier keine Entscheidungen. Gehört dir ein Profil nicht mehr, lesen andere, was es betrifft.",
    list: "Entscheidungen",
    older: "Ältere Entscheidungen zeigen",

    names: {
      none: (name) => `Verwarnung für @${name}`,
      mark_as_sensitive: (name) =>
        `Medien in einem Beitrag von @${name} verdeckt`,
      delete: (name) => `Beitrag von @${name} entfernt`,
      sensitive: (name) => `Alle Medien von @${name} verdeckt`,
      silence: (name) => `@${name} eingeschränkt`,
      suspend: (name) => `@${name} gesperrt`,
      disable: () => "Deine Anmeldung eingefroren",
    },
    post: (when: string) => `Es geht um deinen Beitrag vom ${when}.`,
    open: "Beitrag öffnen",
    reasons: {
      violation: "Grund: eine Regel dieses Servers",
      spam: "Grund: Spam",
      legal: "Grund: das Gesetz",
      other: "Grund: etwas anderes",
      moderation: "Ein Grund wurde nicht genannt.",
    },
    rules: "Grund: diese Regeln",
    effects: {
      none: "Eine Verwarnung schränkt nichts ein.",
      mark_as_sensitive:
        "Diese Entscheidung verdeckt Bilder und Videos in dem Beitrag, bis jemand sie öffnet.",
      delete:
        "Diese Entscheidung verbirgt den Beitrag. Fedis hat andere Server gebeten, ihre Kopien zu löschen, und die kommen nicht zurück.",
      sensitive:
        "Diese Entscheidung verdeckt Bilder und Videos in allen Beiträgen dieses Profils, bis jemand sie öffnet, auch in neuen Beiträgen.",
      silence:
        "Diese Entscheidung verbirgt das Profil in der Suche und auf öffentlichen Seiten. Wer ihm folgt, sieht es weiter. Neuen Folgeanfragen des Profils müssen andere erst zustimmen.",
      suspend:
        "Diese Entscheidung verbirgt das Profil und seine Beiträge. Sie entzieht allen Mitgliedern den Zugriff auf dieses Profil.",
      disable:
        "Diese Entscheidung meldet dich überall ab und verhindert die Anmeldung. Deine veröffentlichten Beiträge bleiben sichtbar.",
    },

    deadline: (when: string) =>
      `Die Frist für einen Einspruch endet am ${when}.`,
    closed: "Die Frist für einen Einspruch ist abgelaufen.",
    lifted: (when: string) =>
      `Aufgehoben am ${when}. Diese Entscheidung gilt nicht mehr.`,
    waiting: (own: boolean) =>
      own
        ? "Du hast Einspruch erhoben. Die Antwort erscheint hier."
        : "Jemand anderes, dem das Profil gehört, hat Einspruch erhoben. Die Antwort erscheint hier.",
    approved: "Der Einspruch wurde angenommen.",
    rejected: "Der Einspruch wurde abgelehnt.",
    yours: "Dein Einspruch",

    appeal: "Einspruch erheben",
    why: "Warum soll sich diese Entscheidung ändern?",
    once: "Gegen jede Entscheidung gibt es nur einen Einspruch, und niemand kann den Text später ändern.",
    shared:
      "Dieser Einspruch zählt für alle, denen das Profil gehört. Sie können alle die Antwort sehen. Deinen Text kannst hier nur du lesen.",
    send: "Einspruch senden",
    cancel: "Abbrechen",
    empty: "Schreib, warum sich diese Entscheidung ändern soll.",
    long: "Verwende höchstens 2.000 Zeichen.",
    refused: {
      unconfirmed:
        "Fedis hat deinen Einspruch nicht bestätigt. Versuch es noch einmal. Er zählt nur einmal.",
      expired:
        "Fedis hat deinen Einspruch nicht bestätigt. Fordere einen neuen Code an, um nachzusehen.",
      taken:
        "Jemand anderes, dem das Profil gehört, hat schon Einspruch erhoben. Dein Text wurde nicht gesendet.",
      late: "Die Zeit für einen Einspruch ist vorbei. Dein Text wurde nicht gesendet.",
      gone: "Dieses Profil gehört dir nicht mehr, deshalb kannst du keinen Einspruch erheben. Dein Text wurde nicht gesendet.",
    },
  },
});

import { catalog } from "./catalog.ts";

/** Appeals in the queue. Names are handles without the first @. */
export const appeals = catalog({
  en: {
    list: "Appeals",
    waiting: (count: string) =>
      count === "1" ? "1 appeal is waiting." : `${count} appeals are waiting.`,
    none: "No appeal is waiting.",
    noneClosed: "No appeal has been answered yet.",
    showClosed: "Answered appeals",
    showWaiting: "Waiting appeals",
    more: "Show more appeals",
    denied:
      "You aren't appointed to review appeals. Ask whoever runs this server.",

    appeal: "Appeal",
    about: (name: string) => `Appeal about @${name}`,
    missing:
      "This appeal is gone, or your staff rights don't cover every profile that it is about.",
    open: "Nobody has answered this appeal yet.",
    approved: (when: string, own: boolean) =>
      `Approved ${when} by ${own ? "you" : "a colleague"}`,
    rejected: (when: string, own: boolean) =>
      `Rejected ${when} by ${own ? "you" : "a colleague"}`,
    own: "You made this decision yourself. Let a colleague answer the appeal if you can.",
    ownDecision: "Your own decision",
    lifted: "Already lifted",

    message: "What the affected person says",
    decision: "The decision",
    alone: "Decided without a case",
    because: "The affected person knows this reason:",
    acts: (count: number) =>
      count === 1
        ? "This login acts for one profile:"
        : `This login acts for ${count} profiles:`,
    noProfile: "This login acts for no profile any more.",

    answer: "Your answer",
    approve: "Approve",
    reject: "Reject",
    approving: "Approve this appeal?",
    rejecting: "Reject this appeal?",
    warning: "The warning no longer counts. It restricted nothing.",
    noEffect:
      "This decision was lifted already. Approving the appeal changes nothing else.",
    copies: "Copies on other servers don't come back.",
    stays: "The decision stays in force. Staff can still lift it later.",
    warningStays: "The warning stays.",
    liftedStays:
      "This decision was lifted already, and it stays lifted. Rejecting the appeal changes nothing else.",
    told: "The affected person reads your answer, but not who has given it. Nobody can change it or appeal this decision again.",
    done: { approve: "Appeal approved.", reject: "Appeal rejected." },
    newer: "This appeal had been answered already. This is its current state.",
    unconfirmed: "Fedis hasn't confirmed your answer. Try again.",
  },
  de: {
    list: "Einsprüche",
    waiting: (count: string) =>
      count === "1" ? "1 Einspruch wartet." : `${count} Einsprüche warten.`,
    none: "Kein Einspruch wartet.",
    noneClosed: "Noch kein Einspruch wurde beantwortet.",
    showClosed: "Beantwortete Einsprüche",
    showWaiting: "Wartende Einsprüche",
    more: "Mehr Einsprüche zeigen",
    denied:
      "Du bist nicht dafür eingesetzt, Einsprüche zu prüfen. Frag die Person, die diesen Server betreibt.",

    appeal: "Einspruch",
    about: (name: string) => `Einspruch zu @${name}`,
    missing:
      "Diesen Einspruch gibt es nicht mehr, oder deine Rechte in der Moderation reichen nicht für jedes Profil, um das es geht.",
    open: "Noch niemand hat diesen Einspruch beantwortet.",
    approved: (when: string, own: boolean) =>
      `Angenommen ${when} von ${own ? "dir" : "jemand anderem"}`,
    rejected: (when: string, own: boolean) =>
      `Abgelehnt ${when} von ${own ? "dir" : "jemand anderem"}`,
    own: "Du hast das selbst entschieden. Lass den Einspruch wenn möglich jemand anderen beantworten.",
    ownDecision: "Deine eigene Entscheidung",
    lifted: "Schon aufgehoben",

    message: "Was die betroffene Person sagt",
    decision: "Die Entscheidung",
    alone: "Ohne Fall entschieden",
    because: "Die betroffene Person kennt diesen Grund:",
    acts: (count: number) =>
      count === 1
        ? "Diese Anmeldung handelt für ein Profil:"
        : `Diese Anmeldung handelt für ${count} Profile:`,
    noProfile: "Diese Anmeldung handelt für kein Profil mehr.",

    answer: "Deine Antwort",
    approve: "Annehmen",
    reject: "Ablehnen",
    approving: "Diesen Einspruch annehmen?",
    rejecting: "Diesen Einspruch ablehnen?",
    warning: "Die Verwarnung zählt nicht mehr. Sie hat nichts eingeschränkt.",
    noEffect:
      "Diese Entscheidung wurde schon aufgehoben. Den Einspruch anzunehmen ändert sonst nichts.",
    copies: "Kopien auf anderen Servern kommen nicht zurück.",
    stays:
      "Die Entscheidung gilt weiter. Das Team kann sie später noch aufheben.",
    warningStays: "Die Verwarnung bleibt.",
    liftedStays:
      "Diese Entscheidung wurde schon aufgehoben, und das bleibt so. Den Einspruch abzulehnen ändert sonst nichts.",
    told: "Die betroffene Person liest deine Antwort, aber nicht, von wem sie ist. Niemand kann sie ändern oder noch einmal Einspruch gegen diese Entscheidung erheben.",
    done: { approve: "Einspruch angenommen.", reject: "Einspruch abgelehnt." },
    newer:
      "Dieser Einspruch war schon beantwortet. Das ist sein aktueller Stand.",
    unconfirmed:
      "Fedis hat deine Antwort nicht bestätigt. Versuch es noch mal.",
  },
});

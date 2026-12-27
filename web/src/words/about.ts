import { catalog } from "./catalog.ts";

/** What everybody can read about this server */
export const about = catalog({
  en: {
    title: "About this server",
    rules: "Rules",
    noRules: "This server has no rules of its own.",
    contact: "Contact",
    noContact: "Nobody is named as a contact.",
    languages: (names: string) => `Languages here: ${names}`,
    more: "More about this server",
    policy: "Privacy policy",
    noPolicy: "This server has published no privacy policy.",
    changed: (date: string) => `Last changed on ${date}`,
  },
  de: {
    title: "Über diesen Server",
    rules: "Regeln",
    noRules: "Dieser Server hat keine eigenen Regeln.",
    contact: "Kontakt",
    noContact: "Hier steht noch niemand als Kontakt.",
    languages: (names: string) => `Sprachen hier: ${names}`,
    more: "Mehr über diesen Server",
    policy: "Datenschutzerklärung",
    noPolicy: "Dieser Server hat keine Datenschutzerklärung veröffentlicht.",
    changed: (date: string) => `Zuletzt geändert am ${date}`,
  },
});

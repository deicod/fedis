import type { Problem } from "../account/alerts.svelte.ts";
import type { AlertType } from "../api/entities.ts";
import { catalog } from "./catalog.ts";

interface Texts {
  title: string;
  about: (profile: string) => string;
  scope: string;
  show: string;
  types: string;
  type: Record<AlertType, string>;
  nothing: string;
  on: string;
  off: string;
  problem: Record<Problem, (host: string) => string>;
  missing: Record<"browser" | "server", string>;
  /** The alert that somebody has tapped */
  elsewhere: (profile: string) => string;
  actFor: (profile: string) => string;
  gone: string;
}

/** Alerts that reach a device while Fedis is closed */
export const alerts = catalog<Texts>({
  en: {
    title: "Alerts on this device",
    about: (profile) =>
      `Fedis can tell you when something new arrives in the inbox of @${profile}, even while it is closed. An alert never says who or what it is about.`,
    scope:
      "This choice applies to you in this browser. Alerts end when you sign out or haven't opened Fedis here for 30 days.",
    show: "Show alerts",
    types: "What you want to hear about",
    type: {
      moderation_warning: "Decisions about this profile",
      "admin.report": "New reports",
      "admin.sign_up": "New sign-ups",
      mention: "Mentions and replies",
      quote: "Quotes and requests to quote you",
      follow_request: "Follow requests",
      follow: "New followers",
      status: "New posts from people you have chosen",
      reblog: "Boosts",
      favourite: "Likes",
    },
    nothing: "Nothing is selected, so no alerts arrive.",
    on: "Alerts are on.",
    off: "Alerts are off.",
    problem: {
      blocked: (host) =>
        `Your browser blocks alerts from ${host}. Allow notifications for this site in the settings of the browser or the device. Then switch alerts on here.`,
      unanswered: () =>
        "Your browser hasn't allowed alerts yet. Switch them on again and answer its question.",
      provider: () =>
        "Your browser couldn't register with the service that brings its alerts. Check your connection and the settings of the browser. Then try again.",
    },
    missing: {
      browser:
        "This browser can't show alerts from Fedis. On an iPhone or iPad, first add Fedis to the home screen and open it from there.",
      server:
        "This server doesn't send alerts. Its administrators have to set them up first.",
    },
    elsewhere: (profile) => `This alert is for @${profile}.`,
    actFor: (profile) => `Act for @${profile}`,
    gone: "The entry from this alert is no longer here. It may have been withdrawn or dismissed.",
  },
  de: {
    title: "Hinweise auf diesem Gerät",
    about: (profile) =>
      `Fedis kann dir sagen, wenn im Eingang von @${profile} etwas Neues ankommt, auch wenn es geschlossen ist. Ein Hinweis verrät nie, von wem er kommt oder worum es geht.`,
    scope:
      "Diese Auswahl gilt für dich in diesem Browser. Hinweise enden, wenn du dich abmeldest oder Fedis hier 30 Tage lang nicht geöffnet hast.",
    show: "Hinweise zeigen",
    types: "Wovon du hören möchtest",
    type: {
      moderation_warning: "Entscheidungen zu diesem Profil",
      "admin.report": "Neue Meldungen",
      "admin.sign_up": "Neue Registrierungen",
      mention: "Erwähnungen und Antworten",
      quote: "Zitate und Anfragen, dich zu zitieren",
      follow_request: "Follow-Anfragen",
      follow: "Neue Follower",
      status: "Neue Beiträge von Personen, die du ausgewählt hast",
      reblog: "Geteilte Beiträge",
      favourite: "Likes",
    },
    nothing: "Nichts ist ausgewählt, deshalb kommen keine Hinweise.",
    on: "Hinweise sind an.",
    off: "Hinweise sind aus.",
    problem: {
      blocked: (host) =>
        `Dein Browser blockiert Hinweise von ${host}. Erlaube Benachrichtigungen für diese Seite in den Einstellungen des Browsers oder des Geräts. Schalte Hinweise danach hier ein.`,
      unanswered: () =>
        "Dein Browser hat Hinweise noch nicht erlaubt. Schalte sie noch einmal ein und beantworte seine Frage.",
      provider: () =>
        "Dein Browser konnte sich nicht bei dem Dienst anmelden, der seine Hinweise bringt. Prüfe die Verbindung und die Einstellungen des Browsers. Versuche es dann noch einmal.",
    },
    missing: {
      browser:
        "Dieser Browser kann keine Hinweise von Fedis zeigen. Füge Fedis auf einem iPhone oder iPad zuerst zum Home-Bildschirm hinzu und öffne es von dort.",
      server:
        "Dieser Server verschickt keine Hinweise. Seine Administration muss sie zuerst einrichten.",
    },
    elsewhere: (profile) => `Dieser Hinweis ist für @${profile}.`,
    actFor: (profile) => `Für @${profile} handeln`,
    gone: "Der Eintrag zu diesem Hinweis ist nicht mehr hier. Vielleicht wurde er zurückgezogen oder entfernt.",
  },
});

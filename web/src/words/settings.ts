import { catalog } from "./catalog.ts";

export const settings = catalog({
  en: {
    title: "Settings",
    scope: "These choices apply to this browser.",
    language: "Language",
    changed: "Fedis now speaks English.",
    scheme: "Colors",
    system: "Same as the device",
    light: "Light",
    dark: "Dark",
    keys: "Single-key shortcuts",
    keysHint:
      "Turn them off if you dictate text or often press keys by accident.",
    decisions: "Decisions and appeals",
    editor: "Profile and new posts",
    team: "Team and invitations",
    profile: (name: string) =>
      `What follows counts for everybody who acts for @${name}.`,
  },
  de: {
    title: "Einstellungen",
    scope: "Diese Auswahl gilt für diesen Browser.",
    language: "Sprache",
    changed: "Fedis spricht jetzt Deutsch.",
    scheme: "Farben",
    system: "Wie das Gerät",
    light: "Hell",
    dark: "Dunkel",
    keys: "Kürzel mit einzelnen Tasten",
    keysHint:
      "Schalte sie aus, wenn du Text diktierst oder oft versehentlich Tasten drückst.",
    decisions: "Entscheidungen und Einsprüche",
    editor: "Profil und neue Beiträge",
    team: "Team und Einladungen",
    profile: (name: string) =>
      `Das Folgende gilt für alle, die für @${name} handeln.`,
  },
});

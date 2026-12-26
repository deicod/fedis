const texts = {
  en: {
    alert: "New notification",
    look: "Open Fedis to view it.",
    offline: "No connection",
    explain:
      "Fedis keeps no posts on this device, so there is nothing to read right now. Try again as soon as you are online.",
    retry: "Try again",
  },
  de: {
    alert: "Neue Benachrichtigung",
    look: "Öffne Fedis, um sie zu sehen.",
    offline: "Keine Verbindung",
    explain:
      "Fedis bewahrt auf diesem Gerät keine Beiträge auf, deshalb gibt es gerade nichts zu lesen. Versuche es noch einmal, sobald du online bist.",
    retry: "Noch einmal versuchen",
  },
};

/**
 * The first language of the browser that Fedis speaks. A worker cannot see
 * what somebody has chosen in the settings.
 */
export function words(languages: readonly string[]) {
  const lang =
    languages
      .map((tag) => tag.split("-")[0]!)
      .find((tag): tag is keyof typeof texts => tag in texts) ?? "en";
  return { lang, ...texts[lang] };
}

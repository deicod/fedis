import { navigation } from "./memory.ts";

/**
 * Return to the page that somebody came from, where a list finds its place again.
 * If this tab has loaded the current page anew since, another one takes its place.
 * Whatever is said afterwards stays, because the page has changed by then.
 */
export async function leave(instead: string): Promise<void> {
  const index = navigation?.currentEntry?.index ?? 0;
  if (!navigation?.entries()[index - 1]?.sameDocument) {
    return location.replace(instead);
  }
  try {
    await navigation.back().finished;
  } catch {
    // Somebody was faster and has gone somewhere else.
  }
}

import { preferences } from "../shell/preferences.svelte.ts";

/**
 * The texts of one area in both languages. The check fails if German lacks
 * one of them. Call the result where it is shown, so it follows the language.
 */
export function catalog<Texts>(texts: {
  en: Texts;
  de: NoInfer<Texts>;
}): () => Texts {
  return () => texts[preferences.language];
}

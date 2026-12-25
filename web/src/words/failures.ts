import type { Failure } from "../api/failure.ts";

export type Language = "en" | "de";

/** What the page was doing. It decides between similar texts. */
export interface Situation {
  /** The handle whose permissions were checked */
  profile?: string;
  about?: "post" | "profile" | "file";
  /** The page still holds unsent text. */
  draft?: boolean;
}

const texts = {
  en: {
    denied: (profile: string) =>
      `Your role on @${profile} doesn't allow this. Ask an owner.`,
    post: "This post is gone or not visible to you.",
    profile: "This profile is gone or not visible to you.",
    file: "This file is gone or can't be loaded.",
    limited: (when: string) =>
      `That was a lot in one minute. Try again ${when}.`,
    unreachable: "Fedis isn't answering.",
    preparing: "Fedis is still preparing this page. Try again in a moment.",
    draft: "Your text is still here.",
    refused: "Fedis didn't accept this. Check it and try again.",
    full: "Fedis has no room left for this file.",
    expired: "That didn't go through. Try again.",
    signedOut: "You're signed out. Sign in to continue.",
    removed: "You can no longer use this profile. Choose another one.",
  },
  de: {
    denied: (profile: string) =>
      `Deine Rolle bei @${profile} erlaubt das nicht. Bitte eine Person mit Besitzrechten darum.`,
    post: "Dieser Beitrag ist weg oder für dich nicht sichtbar.",
    profile: "Dieses Profil ist weg oder für dich nicht sichtbar.",
    file: "Diese Datei ist weg oder lässt sich nicht laden.",
    limited: (when: string) =>
      `Das war viel in einer Minute. Versuch es ${when} noch einmal.`,
    unreachable: "Fedis antwortet nicht.",
    preparing:
      "Fedis bereitet diese Seite noch vor. Versuch es gleich noch einmal.",
    draft: "Dein Text ist noch da.",
    refused: "Fedis hat das nicht angenommen. Prüf es und versuch es noch mal.",
    full: "Fedis hat keinen Platz mehr für diese Datei.",
    expired: "Das ist nicht angekommen. Versuch es noch einmal.",
    signedOut: "Du bist abgemeldet. Melde dich an, um weiterzumachen.",
    removed: "Du kannst dieses Profil nicht mehr nutzen. Wähl ein anderes.",
  },
};

export function explain(
  { kind, retryAfter = 60 }: Failure,
  language: Language,
  { profile, about = "post", draft }: Situation = {},
): string {
  const words = texts[language];
  switch (kind) {
    case "denied":
      return profile ? words.denied(profile) : words.refused;
    case "missing":
      return words[about];
    case "limited":
      return words.limited(soon(retryAfter, language));
    case "unreachable":
      return draft ? `${words.unreachable} ${words.draft}` : words.unreachable;
    case "signed-out":
      return words.signedOut;
    default:
      return words[kind];
  }
}

/** Limits last a minute unless the server names another time. */
function soon(seconds: number, language: Language): string {
  const format = new Intl.RelativeTimeFormat(language);
  return seconds < 60
    ? format.format(Math.max(1, seconds), "second")
    : format.format(Math.ceil(seconds / 60), "minute");
}

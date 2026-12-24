import { catalog } from "./catalog.ts";

const en = new Intl.NumberFormat("en");
const de = new Intl.NumberFormat("de");

export const profile = catalog({
  en: {
    posts: "Posts",
    replies: "With replies",
    media: "Media",
    parts: "Parts of this profile",
    counts: {
      posts: (count: number) =>
        count === 1 ? "1 post" : `${en.format(count)} posts`,
      following: (count: number) => `${en.format(count)} following`,
      followers: (count: number) =>
        count === 1 ? "1 follower" : `${en.format(count)} followers`,
    },
    mutual: "You follow each other.",
    following: "You follow this person.",
    followed: "Follows you.",
    requested: "You asked to follow. There is no answer yet.",
    asks: "Wants to follow you.",
    locked: "Approves each new follower.",
    limited:
      "Moderators limited the reach of this profile. Only followers find it in searches and public lists.",
    incomplete: (host: string) => `${host} didn't send all details.`,
    original: (host: string) => `Open this profile on ${host}`,
    partial: "Fedis knows only some posts from other servers.",
    noPosts: "There are no posts you can see.",
    noMedia: "There are no media you can see.",
    search: "Search for",
  },
  de: {
    posts: "Beiträge",
    replies: "Mit Antworten",
    media: "Medien",
    parts: "Teile dieses Profils",
    counts: {
      posts: (count: number) =>
        count === 1 ? "1 Beitrag" : `${de.format(count)} Beiträge`,
      following: (count: number) => `Folgt ${de.format(count)}`,
      followers: (count: number) => `${de.format(count)} Follower`,
    },
    mutual: "Ihr folgt euch gegenseitig.",
    following: "Du folgst dieser Person.",
    followed: "Folgt dir.",
    requested: "Du möchtest folgen. Es gibt noch keine Antwort.",
    asks: "Möchte dir folgen.",
    locked: "Bestätigt neue Follower einzeln.",
    limited:
      "Die Moderation hat die Reichweite dieses Profils begrenzt. Nur Follower finden es in Suchen und öffentlichen Listen.",
    incomplete: (host: string) => `${host} hat nicht alle Angaben geschickt.`,
    original: (host: string) => `Dieses Profil auf ${host} öffnen`,
    partial: "Fedis kennt nur einen Teil der Beiträge von anderen Servern.",
    noPosts: "Es gibt keine Beiträge, die du sehen kannst.",
    noMedia: "Es gibt keine Medien, die du sehen kannst.",
    search: "Suchen nach",
  },
});

import { catalog } from "./catalog.ts";

export const frontDoor = catalog({
  en: {
    promise: "Every post shows who can read it.",
    public: "Public",
    publicText: "Anyone can read this, with or without an account.",
    followers: "Followers",
    followersText: "Only the author's followers can read this.",
    recent: "Recent posts",
    quiet: "There are no public posts yet.",
    license: "License of the typeface",
  },
  de: {
    promise: "Jeder Beitrag zeigt, wer ihn lesen kann.",
    public: "Öffentlich",
    publicText: "Das können alle lesen, mit oder ohne Konto.",
    followers: "Follower",
    followersText: "Das können nur die Follower der Person lesen.",
    recent: "Neue Beiträge",
    quiet: "Es gibt noch keine öffentlichen Beiträge.",
    license: "Lizenz der Schrift",
  },
});

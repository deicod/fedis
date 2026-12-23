import { catalog } from "./catalog.ts";

export const frontDoor = catalog({
  en: {
    promise: "Every post shows who can read it.",
    public: "Public",
    publicText: "Anyone can read this, with or without an account.",
    followers: "Followers",
    followersText: "Only the author's followers can read this.",
    license: "License of the typeface",
  },
  de: {
    promise: "Jeder Beitrag zeigt, wer ihn lesen kann.",
    public: "Öffentlich",
    publicText: "Das können alle lesen, mit oder ohne Konto.",
    followers: "Follower",
    followersText: "Das können nur die Follower der Person lesen.",
    license: "Lizenz der Schrift",
  },
});

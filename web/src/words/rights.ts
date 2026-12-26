import { type Ability, compare } from "../account/rights.ts";
import type { Changed } from "../api/connection.svelte.ts";
import { catalog } from "./catalog.ts";
import { signingIn } from "./signing-in.ts";

/** Each one goes on after "can". The words name no more than Fedis permits. */
type Abilities = Record<Ability, string>;

export const rights = catalog({
  en: {
    can: {
      public: "write public posts",
      editPublic: "edit and delete public posts and decide who quotes them",
      quiet: "write quiet public posts",
      editQuiet:
        "edit and delete quiet public posts and decide who quotes them",
      files: "add images and sound",
      readFollowers: "read posts to followers",
      writeFollowers: "write, edit and delete posts to followers",
      readPrivate: "read private mentions",
      writePrivate: "write, edit and delete private mentions",
      react: "like and save posts and vote in polls",
      boostPublic: "boost public posts",
      boostQuiet: "boost quiet public posts",
      profile: "change the profile and the defaults for new posts",
      follow:
        "follow people and hashtags, answer follow requests and sort lists",
      block: "mute and block people",
      inbox: "decide who gets through to the inbox",
      report: "report people and posts",
      invite: "invite people and withdraw invitations",
      members: "change roles and exceptions and remove members",
      owners: "make others owners and change what owners can do",
      end: "delete the profile once Fedis offers that",
    } as Abilities,
    role: (role: string, profile: string) =>
      `Your role for @${profile} is now: ${role}.`,
    changed: (profile: string) =>
      `An owner has changed what you can do for @${profile}.`,
    gone: (what: string) => `You can no longer: ${what}.`,
    added: (what: string) => `You can now also: ${what}.`,
    more: (count: number) =>
      count === 1 ? "one more thing" : `${count} more things`,
    where: "Team in the settings shows everything.",
  },
  de: {
    can: {
      public: "öffentliche Beiträge schreiben",
      editPublic:
        "öffentliche Beiträge bearbeiten und löschen und entscheiden, wer sie zitiert",
      quiet: "still öffentliche Beiträge schreiben",
      editQuiet:
        "still öffentliche Beiträge bearbeiten und löschen und entscheiden, wer sie zitiert",
      files: "Bilder und Ton hinzufügen",
      readFollowers: "Beiträge an Follower lesen",
      writeFollowers: "Beiträge an Follower schreiben, bearbeiten und löschen",
      readPrivate: "private Erwähnungen lesen",
      writePrivate: "private Erwähnungen schreiben, bearbeiten und löschen",
      react: "Beiträge liken und speichern und in Umfragen abstimmen",
      boostPublic: "öffentliche Beiträge teilen",
      boostQuiet: "still öffentliche Beiträge teilen",
      profile: "das Profil und die Vorgaben für neue Beiträge ändern",
      follow:
        "Personen und Hashtags folgen, Anfragen beantworten und Listen sortieren",
      block: "Personen stummschalten und blockieren",
      inbox: "entscheiden, wer in den Eingang kommt",
      report: "Personen und Beiträge melden",
      invite: "Personen einladen und Einladungen zurückziehen",
      members: "Rollen und Ausnahmen ändern und Mitglieder entfernen",
      owners: "Besitzrechte vergeben und ändern, was andere damit können",
      end: "das Profil löschen, sobald Fedis das anbietet",
    },
    role: (role, profile) => `Deine Rolle bei @${profile} ist jetzt: ${role}.`,
    changed: (profile) =>
      `Jemand mit Besitzrechten hat geändert, was du für @${profile} kannst.`,
    gone: (what) => `Du kannst nicht mehr: ${what}.`,
    added: (what) => `Du kannst jetzt auch: ${what}.`,
    more: (count) =>
      count === 1 ? "eine weitere Sache" : `${count} weitere Dinge`,
    where: "Unter Team in den Einstellungen steht alles.",
  },
});

/** Longer lists end with the number of the others. */
const MOST = 4;

function list(abilities: Ability[]): string {
  const names = abilities.map((one) => rights().can[one]);
  const rest = names.length > MOST ? names.length - MOST + 1 : 0;
  // An entry can have commas of its own.
  return [
    ...names.slice(0, names.length - rest),
    ...(rest ? [rights().more(rest)] : []),
  ].join("; ");
}

/** What a member has to know once an owner has changed something */
export function explainRights({ profile, before, after }: Changed): string {
  const words = rights();
  const { gone, added } = compare(before, after);
  return [
    before.role === after.role
      ? words.changed(profile)
      : words.role(signingIn().roles[after.role], profile),
    ...(gone.length ? [words.gone(list(gone))] : []),
    ...(added.length ? [words.added(list(added))] : []),
    ...(gone.length > MOST || added.length > MOST ? [words.where] : []),
  ].join(" ");
}

import type { Kind } from "../api/cases.ts";
import type { From } from "../api/people.ts";
import { catalog } from "./catalog.ts";

/** Profiles in the staff workspace. Names are whole handles without the first @. */
export const judging = catalog({
  en: {
    search: "Name or handle",
    hint: "A name, @alex or @alex@example.org",
    from: "From",
    places: {
      everywhere: "Everywhere",
      here: "This server",
      elsewhere: "Other servers",
      server: "One server",
    } satisfies Record<From, string>,
    server: "Server",
    chooseServer: "Enter a server such as example.org.",
    restricted: "Only restricted profiles",
    submit: "Search",
    none: "Nobody fits this search, or your staff rights don't cover them.",
    more: "Show more profiles",
    denied:
      "You aren't appointed to judge profiles. Ask whoever runs this server.",
    ended:
      "Your login for staff work has ended. Confirm that it's you to see more.",
    facts: {
      suspended: "Suspended",
      silenced: "Limited",
      sensitized: "All media covered",
      disabled: "Nobody can sign in",
      frozen: "A login is frozen",
    },

    title: (name: string) => `@${name}`,
    profile: "Profile",
    back: "All profiles",
    missing: "This profile is gone, or your staff rights don't cover it.",
    stale:
      "This page may be out of date, because the profile couldn't be read again.",
    /** In menus and on a case */
    open: "Show to staff",
    everything: "Everything about this profile",
    notHere:
      "This comes from a rule for its server or from that server itself. No decision here can be lifted for it.",

    holding: "Decisions in force",
    noneHolding: "No decision restricts this profile.",
    past: "Lifted decisions and warnings",
    nonePast: "There are none yet.",
    lift: "Lift",
    lifting: (what: string) => `Lift “${what}”?`,
    /** Nobody can take back the removal of a post from another server. */
    final: "This is final, because Fedis doesn't accept the post again.",
    returns: {
      none: () => "",
      mark_as_sensitive: () =>
        "The media of this post show again, unless the author has covered them.",
      delete: () =>
        "The post returns to its address with its likes, boosts and replies.",
      sensitive: () =>
        "The media of this profile show again, except where the author or another decision covers them.",
      silence: () =>
        "Search and public feeds show the profile again. Nobody has to approve its new follows because of this any more.",
      suspend: (host): string =>
        host
          ? "The profile and its posts show on this server again."
          : "The profile and its posts show again, and its members can use it.",
      disable: () => "This person can sign in again for all their profiles.",
    } satisfies Record<Kind, (host: string | null) => string>,
    stays: {
      none: () => "",
      mark_as_sensitive: () =>
        "Other servers keep covering them until the author edits the post.",
      delete: () =>
        "Copies on other servers don't come back. Once the time for an appeal is over, Fedis has no copy left and the post can't return.",
      sensitive: () =>
        "Other servers keep covering the media that they got in the meantime.",
      silence: () =>
        "Follow requests and alerts that already wait still need an answer.",
      suspend: (host): string =>
        host
          ? "Posts that it sent in the meantime are missing here."
          : "Connected apps, their notifications and open invitations don't come back. Members have to connect every app again.",
      disable: () =>
        "They stay signed out everywhere. Sessions and connected apps don't come back.",
    } satisfies Record<Kind, (host: string | null) => string>,
    others: (count: number) =>
      count === 1
        ? "Another decision of the same kind stays in force, so this restriction remains until that one is lifted too."
        : `${count} other decisions of the same kind stay in force, so this restriction remains until they are lifted too.`,
    rule: (host: string) =>
      `A rule for ${host} or a suspension there keeps its effect.`,
    lifted: "Decision lifted.",
    already: "This decision had been lifted already.",
    remains: "The restriction remains for another reason.",
    unconfirmed:
      "Fedis hasn't confirmed that the decision was lifted. Try again.",
    uncovered:
      "Nothing was lifted. Your staff rights don't cover this, or Fedis has no copy of the post any more.",

    logins: "Logins",
    loginStates: {
      active: "can sign in",
      frozen: "frozen by staff",
      disabled: "disabled by an operator",
      pending: "not confirmed yet",
    } as Record<string, string>,

    frozenElsewhere:
      "Staff have frozen it through another profile of this person. Lift it there. Both are among the restricted profiles.",
    openPost: "Open the post",

    cases: "Cases",
    noCases: "There are no cases about this profile.",
    casesDenied: "Your staff rights don't cover cases.",
    casesMissing: "The cases can't be loaded.",
    openCase: "Open",
    moreCases: "Show more cases",
    caseGone: "Its case is gone, or your staff rights don't cover it.",

    alone: "Decide without a case",
    choose: "Choose a decision to read what it does.",
    warn: "The owners receive a notice without a reason. Nothing else changes.",
    toldOwners:
      "The owners can appeal for 20 days. They don't learn who decided.",
    toldPerson:
      "This person can appeal for 20 days, but doesn't learn who decided.",
  },
  de: {
    search: "Name oder Handle",
    hint: "Ein Name, @alex oder @alex@example.org",
    from: "Herkunft",
    places: {
      everywhere: "Überall",
      here: "Dieser Server",
      elsewhere: "Andere Server",
      server: "Ein bestimmter Server",
    },
    server: "Server",
    chooseServer: "Gib einen Server wie example.org ein.",
    restricted: "Nur Profile mit Einschränkung",
    submit: "Suchen",
    none: "Zu dieser Suche passt niemand, oder deine Rechte in der Moderation reichen dafür nicht.",
    more: "Weitere Profile zeigen",
    denied:
      "Du bist nicht dafür eingesetzt, über Profile zu entscheiden. Frag die Person, die diesen Server betreibt.",
    ended:
      "Deine Anmeldung für die Moderation ist abgelaufen. Bestätige, dass du es bist, um mehr zu sehen.",
    facts: {
      suspended: "Gesperrt",
      silenced: "Eingeschränkt",
      sensitized: "Alle Medien verdeckt",
      disabled: "Niemand kann sich anmelden",
      frozen: "Eine Anmeldung ist eingefroren",
    },

    title: (name: string) => `@${name}`,
    profile: "Profil",
    back: "Alle Profile",
    missing:
      "Dieses Profil gibt es nicht mehr, oder deine Rechte in der Moderation reichen dafür nicht.",
    stale:
      "Diese Seite ist vielleicht veraltet, denn das Profil ließ sich nicht noch einmal lesen.",
    open: "In der Moderation zeigen",
    everything: "Alles zu diesem Profil",
    notHere:
      "Das kommt von einer Regel für seinen Server oder von diesem Server selbst. Dafür gibt es hier keine Entscheidung, die sich aufheben lässt.",

    holding: "Geltende Entscheidungen",
    noneHolding: "Keine Entscheidung schränkt dieses Profil ein.",
    past: "Aufgehobene Entscheidungen und Verwarnungen",
    nonePast: "Bisher gibt es keine.",
    lift: "Aufheben",
    lifting: (what: string) => `„${what}“ aufheben?`,
    final: "Das ist endgültig, denn Fedis nimmt den Beitrag nicht wieder an.",
    returns: {
      none: () => "",
      mark_as_sensitive: () =>
        "Die Medien dieses Beitrags sind wieder zu sehen, außer sie wurden beim Schreiben verdeckt.",
      delete: () =>
        "Der Beitrag kehrt mit Likes, geteilten Beiträgen und Antworten an seine Adresse zurück.",
      sensitive: () =>
        "Die Medien dieses Profils sind wieder zu sehen, außer wo sie beim Schreiben oder durch eine andere Entscheidung verdeckt wurden.",
      silence: () =>
        "Suche und öffentliche Seiten zeigen das Profil wieder. Deswegen muss niemand mehr seinen neuen Folgeanfragen zustimmen.",
      suspend: (host) =>
        host
          ? "Das Profil und seine Beiträge sind auf diesem Server wieder zu sehen."
          : "Das Profil und seine Beiträge sind wieder zu sehen, und seine Mitglieder können es nutzen.",
      disable: () =>
        "Diese Person kann sich wieder anmelden, für alle ihre Profile.",
    },
    stays: {
      none: () => "",
      mark_as_sensitive: () =>
        "Andere Server verdecken sie weiter, bis der Beitrag bearbeitet wird.",
      delete: () =>
        "Kopien auf anderen Servern kommen nicht zurück. Ist die Frist für einen Einspruch vorbei, hat Fedis keine Kopie mehr, und der Beitrag kann nicht zurückkehren.",
      sensitive: () =>
        "Andere Server verdecken die Medien weiter, die sie in der Zwischenzeit bekommen haben.",
      silence: () =>
        "Folgeanfragen und Mitteilungen, die schon warten, brauchen weiter eine Antwort.",
      suspend: (host) =>
        host
          ? "Beiträge, die es in der Zwischenzeit gesendet hat, fehlen hier."
          : "Verbundene Apps, ihre Mitteilungen und offene Einladungen kommen nicht zurück. Die Mitglieder müssen jede App neu verbinden.",
      disable: () =>
        "Sie bleibt überall abgemeldet. Sitzungen und verbundene Apps kommen nicht zurück.",
    },
    others: (count: number) =>
      count === 1
        ? "Eine andere Entscheidung derselben Art gilt weiter. Die Einschränkung bleibt, bis auch diese aufgehoben ist."
        : `${count} andere Entscheidungen derselben Art gelten weiter. Die Einschränkung bleibt, bis auch diese aufgehoben sind.`,
    rule: (host: string) =>
      `Eine Regel für ${host} oder eine Sperre dort gilt weiter.`,
    lifted: "Entscheidung aufgehoben.",
    already: "Diese Entscheidung war schon aufgehoben.",
    remains: "Die Einschränkung bleibt aus einem anderen Grund.",
    unconfirmed:
      "Fedis hat nicht bestätigt, dass die Entscheidung aufgehoben ist. Versuch es noch einmal.",
    uncovered:
      "Es wurde nichts aufgehoben. Deine Rechte in der Moderation reichen dafür nicht, oder Fedis hat keine Kopie des Beitrags mehr.",

    logins: "Anmeldungen",
    loginStates: {
      active: "kann sich anmelden",
      frozen: "von der Moderation eingefroren",
      disabled: "vom Betrieb des Servers gesperrt",
      pending: "noch nicht bestätigt",
    } as Record<string, string>,

    frozenElsewhere:
      "Die Moderation hat sie über ein anderes Profil dieser Person eingefroren. Heb das dort auf. Beide stehen bei den Profilen mit Einschränkung.",
    openPost: "Beitrag öffnen",

    cases: "Fälle",
    noCases: "Zu diesem Profil gibt es keine Fälle.",
    casesDenied: "Deine Rechte in der Moderation reichen nicht für Fälle.",
    casesMissing: "Die Fälle lassen sich nicht laden.",
    openCase: "Offen",
    moreCases: "Weitere Fälle zeigen",
    caseGone:
      "Den Fall dazu gibt es nicht mehr, oder deine Rechte in der Moderation reichen dafür nicht.",

    alone: "Ohne Fall entscheiden",
    choose: "Wähle eine Entscheidung, um zu lesen, was sie bewirkt.",
    warn: "Wer Besitzrechte hat, bekommt eine Nachricht ohne Grund. Sonst ändert sich nichts.",
    toldOwners:
      "Wer Besitzrechte hat, kann 20 Tage lang Einspruch erheben, erfährt aber nicht, wer entschieden hat.",
    toldPerson:
      "Diese Person kann 20 Tage lang Einspruch erheben, erfährt aber nicht, wer entschieden hat.",
  },
});

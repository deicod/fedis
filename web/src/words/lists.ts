import { catalog } from "./catalog.ts";

/** Names are whole handles without the first @. */
export const lists = catalog({
  en: {
    about:
      "A list shows the posts of people you follow in a page of its own. Nobody learns that they are on it.",
    none: "There are no lists yet.",
    create: "New list",
    change: "Change",
    save: "Save",
    remove: "Delete list",
    changeTitle: "Change list",
    title: "Name",
    untitled: "Give the list a name.",
    replies: "Replies to show",
    rules: {
      list: "To people on this list",
      followed: "To anyone you follow",
      none: "None",
    },
    /** What the page of a list says about its rule */
    shows: {
      list: "Replies only to people on this list",
      followed: "Replies only to people you follow",
      none: "No replies",
    },
    exclusive: "Keep these people out of Home",
    exclusiveHint: "Their posts then appear only here and on public pages.",
    away: "Not in Home",

    list: "List",
    parts: "Parts of this list",
    posts: "Posts",
    people: "People",
    noPosts: "There are no posts yet. Add people whose posts belong here.",
    nobody: "Nobody is on this list yet.",
    end: "No more people",
    gone: "This list is gone, or it belongs to another profile.",
    all: "All lists",
    question: {
      title: (title: string) => `Delete “${title}”?`,
      text: "You can't undo this. You still follow the people on it.",
      textExclusive:
        "You can't undo this. You still follow the people on it, and their posts return to Home.",
    },

    find: "Add somebody you follow",
    findHint: "Type the beginning of a name or handle.",
    nobodyFound: "You follow nobody with this name.",
    add: "Add",
    takeOff: "Take off",
    added: (name: string, title: string) => `@${name} is on “${title}” now.`,
    takenOff: (name: string, title: string) =>
      `@${name} is no longer on “${title}”.`,
    follow: (name: string) =>
      `Only people you follow can be on a list. You don't follow @${name}.`,

    /** From a profile */
    menu: "Choose lists",
    on: (name: string) => `Lists with @${name}`,
    done: "Done",
    unfollowing: "If you unfollow somebody, they leave all lists.",
  },
  de: {
    about:
      "Eine Liste zeigt die Beiträge von Personen, denen du folgst, auf einer eigenen Seite. Niemand erfährt, wer darauf steht.",
    none: "Es gibt noch keine Listen.",
    create: "Neue Liste",
    change: "Ändern",
    save: "Speichern",
    remove: "Liste löschen",
    changeTitle: "Liste ändern",
    title: "Name",
    untitled: "Gib der Liste einen Namen.",
    replies: "Welche Antworten erscheinen",
    rules: {
      list: "An Personen auf dieser Liste",
      followed: "An alle, denen du folgst",
      none: "Keine",
    },
    shows: {
      list: "Antworten nur an Personen auf dieser Liste",
      followed: "Antworten nur an Personen, denen du folgst",
      none: "Keine Antworten",
    },
    exclusive: "Diese Personen vom Start fernhalten",
    exclusiveHint:
      "Ihre Beiträge erscheinen dann nur hier und auf öffentlichen Seiten.",
    away: "Nicht auf dem Start",

    list: "Liste",
    parts: "Teile dieser Liste",
    posts: "Beiträge",
    people: "Personen",
    noPosts:
      "Hier ist noch kein Beitrag. Füg Personen hinzu, deren Beiträge hierher gehören.",
    nobody: "Auf dieser Liste steht noch niemand.",
    end: "Keine weiteren Personen",
    gone: "Diese Liste ist weg oder gehört zu einem anderen Profil.",
    all: "Alle Listen",
    question: {
      title: (title: string) => `„${title}“ löschen?`,
      text: "Das lässt sich nicht rückgängig machen. Du folgst den Personen darauf weiterhin.",
      textExclusive:
        "Das lässt sich nicht rückgängig machen. Du folgst den Personen darauf weiterhin, und ihre Beiträge kehren auf den Start zurück.",
    },

    find: "Eine Person hinzufügen, der du folgst",
    findHint: "Tipp den Anfang eines Namens oder Handles.",
    nobodyFound: "Du folgst niemandem mit diesem Namen.",
    add: "Hinzufügen",
    takeOff: "Entfernen",
    added: (name: string, title: string) =>
      `@${name} steht jetzt auf „${title}“.`,
    takenOff: (name: string, title: string) =>
      `@${name} steht nicht mehr auf „${title}“.`,
    follow: (name: string) =>
      `Auf einer Liste stehen nur Personen, denen du folgst. Du folgst @${name} nicht.`,

    menu: "Listen wählen",
    on: (name: string) => `Listen mit @${name}`,
    done: "Fertig",
    unfollowing: "Wer entfolgt wird, verlässt alle Listen.",
  },
});

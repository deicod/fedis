import { catalog } from "./catalog.ts";

export const team = catalog({
  en: {
    title: "Team",
    about: (profile: string) =>
      `Who can act for @${profile}. Others never learn who that is.`,
    /** What a role is for. The comparison before a change has the details. */
    roles: {
      editor:
        "Writes, edits and deletes public posts and adds images and sound.",
      manager:
        "Does what editors do. Also reads and writes for followers and in private, reacts, follows, blocks, reports and changes the profile.",
      owner:
        "Does what managers do and decides who is in the team and what the others can do.",
    },

    you: "You",
    yourRole: (role: string) => `Your role: ${role}`,
    can: "What you can do",
    cannot: "What you can't do",
    leave: "Leave the team",
    leaveOf: (profile: string) => `Leave @${profile}?`,
    leaveText:
      "Only an owner can invite you again. An unsent text for this profile stays in this browser.",
    left: (profile: string) => `You have left the team of @${profile}.`,
    lastOwner:
      "Nobody else could manage this profile then. Make somebody an owner first.",

    members: "Who is in the team",
    see: "Show the team",
    seeText:
      "Confirm that it's you to see who else acts for this profile and which invitations are open.",
    alone: "Nobody but you acts for this profile.",
    nameless: (at: number) => `Member ${at} without a known profile`,
    namelessHint: "Set up this team or joined before Fedis kept the names.",
    disabled: "This login is disabled. Nobody can use it right now.",
    exceptions: "Exceptions from the role",
    may: "can",
    mayNot: "can't",
    change: "Change rights",
    changeOf: (name: string) => `Change rights of ${name}`,
    more: "These are the first 500.",
    noChange:
      "Another owner has denied you changes here, so you can only look.",

    invitations: "Open invitations",
    noInvitations: "No invitation is open.",
    invite: "Invite somebody",
    noInvite: "Another owner has denied you invitations.",
    open: (role: string, until: string) => `${role}, open until ${until}`,
    withdraw: "Withdraw",
    withdrawOf: (name: string) => `Withdraw the invitation of ${name}`,
    withdrawn: "Invitation withdrawn.",
    handle: "Handle",
    handleHint:
      "A profile on this server that belongs to this person alone, such as @jo",
    role: "Role",
    next: "Compare",
    inviteAs: (name: string, role: string) => `Invite ${name}: ${role}`,
    invited: (name: string) =>
      `Invited for 24 hours. Fedis sends no message, so tell ${name} to look under Settings, Team.`,
    nobody: (name: string) =>
      `${name} can't be invited. The profile has to be on this server and belong to one person alone.`,
    already: (name: string) =>
      `${name} is in this team already or has an open invitation.`,

    now: (role: string) => `Role: ${role}`,
    make: {
      editor: "Make editor",
      manager: "Make manager",
      owner: "Make owner",
    },
    transfer: "Hand over ownership",
    transferText: "They become an owner and you a manager.",
    remove: "Remove from the team",
    what: "What this person can do",
    allow: "Allow",
    deny: "Take away",
    inherit: "End exception",
    /** Buttons in a row also name what they are about. */
    labelled: (button: string, what: string) => `${button}: ${what}`,
    byException: "by exception",
    needs: (what: string) => `Does nothing without this: ${what}`,
    own: "Somebody else has to change your rights. You can only leave.",
    back: "Back",

    before: (role: string) => `Before: ${role}`,
    after: (role: string) => `After: ${role}`,
    out: "Not in the team",
    gets: "Can then",
    added: "Can then also",
    gone: "Can no longer",
    same: "On its own this changes nothing.",
    private:
      "This includes all private mentions so far, not only new ones. You can't take back what has been read.",
    apps: "Apps that this person has connected with the profile have to be connected again.",
    clears: "A new role ends all exceptions.",
    confirm: "Change now",
    done: "Changed.",
    differs:
      "Changed. Somebody else has changed something at the same time, so this is what happened:",
    impossible:
      "This isn't possible any more, or nobody could manage the team afterwards. Go back to see how things are now.",
    vanished: "This person or invitation is gone.",
    denied: (profile: string) =>
      `You can't change this. Perhaps another owner of @${profile} has changed your rights.`,

    offers: "Invitations for you",
    noOffers:
      "Nobody has invited you. Owners can do that by the handle of a profile that belongs to you alone.",
    signIn: "Show invitations",
    signInText: "Confirm that it's you to see your invitations.",
    offer: (role: string, until: string) => `As: ${role}. Open until ${until}`,
    offerCan: "What you could do",
    accept: "Accept",
    acceptOf: (profile: string) => `Accept the invitation of @${profile}`,
    accepted: (profile: string) =>
      `You are in the team of @${profile} now. Switch to it in the menu.`,
    ignore:
      "If you don't want one, do nothing. It ends by itself, and you get no rights before you accept.",
    ended: "This invitation has ended. Ask for a new one.",
  },
  de: {
    title: "Team",
    about: (profile) =>
      `Wer für @${profile} handeln kann. Andere erfahren nie, wer das ist.`,
    roles: {
      editor:
        "Schreibt, bearbeitet und löscht öffentliche Beiträge und fügt Bilder und Ton hinzu.",
      manager:
        "Kann alles aus der Redaktion. Liest und schreibt auch für Follower und privat, reagiert, folgt, blockiert, meldet und ändert das Profil.",
      owner:
        "Kann alles aus der Verwaltung und entscheidet, wer im Team ist und was die anderen können.",
    },

    you: "Du",
    yourRole: (role) => `Deine Rolle: ${role}`,
    can: "Was du kannst",
    cannot: "Was du nicht kannst",
    leave: "Team verlassen",
    leaveOf: (profile) => `@${profile} verlassen?`,
    leaveText:
      "Nur jemand mit Besitzrechten kann dich wieder einladen. Ein ungesendeter Text für dieses Profil bleibt in diesem Browser.",
    left: (profile) => `Du hast das Team von @${profile} verlassen.`,
    lastOwner:
      "Dann könnte niemand mehr dieses Profil verwalten. Gib zuerst jemandem Besitzrechte.",

    members: "Wer im Team ist",
    see: "Team zeigen",
    seeText:
      "Bestätige, dass du es bist, um zu sehen, wer noch für dieses Profil handelt und welche Einladungen offen sind.",
    alone: "Außer dir handelt niemand für dieses Profil.",
    nameless: (at) => `Mitglied ${at} ohne bekanntes Profil`,
    namelessHint:
      "Hat dieses Team angelegt oder kam dazu, bevor Fedis sich die Namen gemerkt hat.",
    disabled: "Diese Anmeldung ist gesperrt. Niemand kann sie gerade nutzen.",
    exceptions: "Ausnahmen von der Rolle",
    may: "kann",
    mayNot: "kann nicht",
    change: "Rechte ändern",
    changeOf: (name) => `Rechte ändern: ${name}`,
    more: "Das sind die ersten 500.",
    noChange:
      "Jemand anderes mit Besitzrechten hat dir Änderungen hier verwehrt. Du kannst nur nachsehen.",

    invitations: "Offene Einladungen",
    noInvitations: "Keine Einladung ist offen.",
    invite: "Jemanden einladen",
    noInvite: "Jemand anderes mit Besitzrechten hat dir Einladungen verwehrt.",
    open: (role, until) => `${role}, offen bis ${until}`,
    withdraw: "Zurückziehen",
    withdrawOf: (name) => `Einladung zurückziehen: ${name}`,
    withdrawn: "Einladung zurückgezogen.",
    handle: "Handle",
    handleHint:
      "Ein Profil auf diesem Server, das nur dieser Person gehört, zum Beispiel @jo",
    role: "Rolle",
    next: "Vergleichen",
    inviteAs: (name, role) => `${name} einladen: ${role}`,
    invited: (name) =>
      `Für 24 Stunden eingeladen. Fedis verschickt keine Nachricht. Sag ${name}, dass die Einladung unter Einstellungen, Team steht.`,
    nobody: (name) =>
      `${name} lässt sich nicht einladen. Das Profil muss auf diesem Server sein und einer Person allein gehören.`,
    already: (name) =>
      `${name} ist schon in diesem Team oder hat eine offene Einladung.`,

    now: (role) => `Rolle: ${role}`,
    make: {
      editor: "Redaktion geben",
      manager: "Verwaltung geben",
      owner: "Besitz geben",
    },
    transfer: "Besitz übergeben",
    transferText: "Die Person bekommt den Besitz und du die Verwaltung.",
    remove: "Aus dem Team entfernen",
    what: "Was diese Person kann",
    allow: "Erlauben",
    deny: "Wegnehmen",
    inherit: "Ausnahme beenden",
    labelled: (button, what) => `${button}: ${what}`,
    byException: "als Ausnahme",
    needs: (what) => `Bewirkt nichts ohne: ${what}`,
    own: "Deine Rechte muss jemand anderes ändern. Du kannst nur gehen.",
    back: "Zurück",

    before: (role) => `Vorher: ${role}`,
    after: (role) => `Nachher: ${role}`,
    out: "Nicht im Team",
    gets: "Dann möglich",
    added: "Dann auch möglich",
    gone: "Dann nicht mehr möglich",
    same: "Für sich allein ändert das nichts.",
    private:
      "Das umfasst alle bisherigen privaten Erwähnungen, nicht nur neue. Was gelesen wurde, lässt sich nicht zurücknehmen.",
    apps: "Apps, die diese Person mit dem Profil verbunden hat, müssen neu verbunden werden.",
    clears: "Eine neue Rolle beendet alle Ausnahmen.",
    confirm: "Jetzt ändern",
    done: "Geändert.",
    differs:
      "Geändert. Jemand anderes hat gleichzeitig etwas geändert, deshalb ist das passiert:",
    impossible:
      "Das geht nicht mehr, oder danach könnte niemand mehr das Team verwalten. Geh zurück, um den jetzigen Stand zu sehen.",
    vanished: "Diese Person oder Einladung ist weg.",
    denied: (profile) =>
      `Du kannst das nicht ändern. Vielleicht hat jemand anderes mit Besitzrechten an @${profile} deine Rechte geändert.`,

    offers: "Einladungen für dich",
    noOffers:
      "Niemand hat dich eingeladen. Das geht über den Handle eines Profils, das dir allein gehört.",
    signIn: "Einladungen zeigen",
    signInText: "Bestätige, dass du es bist, um deine Einladungen zu sehen.",
    offer: (role, until) => `Als: ${role}. Offen bis ${until}`,
    offerCan: "Was du dann könntest",
    accept: "Annehmen",
    acceptOf: (profile) => `Einladung von @${profile} annehmen`,
    accepted: (profile) =>
      `Du bist jetzt im Team von @${profile}. Im Menü kannst du dorthin wechseln.`,
    ignore:
      "Wenn du eine nicht willst, tu nichts. Sie endet von selbst, und ohne Annahme bekommst du keine Rechte.",
    ended: "Diese Einladung ist beendet. Bitte um eine neue.",
  },
});

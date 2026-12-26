import { catalog } from "./catalog.ts";

/** What somebody can do for an app, by the first part of its scopes */
type Rights = Record<string, string>;

export const access = catalog({
  en: {
    title: "Sign-in and access",
    about: (email: string) =>
      `This is about you and ${email}, not about a profile. Nobody else sees it.`,
    again: "Your last sign-in was a while ago. Sign in again to see this page.",
    whyFresh:
      "For the next five minutes you can then change how you sign in and who has access.",
    whyPasskey: "Only a passkey permits a new password.",

    how: "How you sign in",
    onlyOne:
      "You have only one way to sign in. Add another one, so that you still get in if you lose it.",
    noCodes:
      "You have no recovery codes. If you lose your passkeys and your password, nobody can let you in again.",
    added: (date: string) => `Added ${date}`,
    addedEarlier: "Added a while ago",
    unnamedPasskey: "Passkey without a name",
    unnamedKey: "Security key without a name",
    rename: "Rename",
    remove: "Remove",
    /** Buttons in a row also name what they are about. */
    renameOne: (name: string) => `Rename ${name}`,
    removeOne: (name: string) => `Remove ${name}`,

    passkeys: "Passkeys",
    noPasskey: "You have no passkey yet. It signs you in without a password.",
    addPasskey: "Add a passkey",
    addPasskeyText:
      "Your device or your password manager keeps the passkey. Name it, so that you recognize it later.",
    create: "Create passkey",
    passkeyAdded: "Passkey added. You can sign in with it now.",
    noneCreated:
      "No passkey was created. Try again, or use another device if this one already has one for you.",
    passkeyDenied: "This passkey wasn't added in time. Try again.",
    full: "Ten passkeys and security keys are the most. Remove one first.",
    oldBrowser: "This browser can't create passkeys. Use a newer one.",
    name: "Name",
    nameHint: "For example your phone",

    password: "Password",
    noPassword:
      "You have no password. It works only together with an authenticator app or a security key.",
    hasPassword: "Your password works together with one of these.",
    authenticator: "Authenticator app",
    setPassword: "Set a password",
    changePassword: "Change password or add a second step",
    removePassword: "Remove password",
    passkeyFirst: "Add a passkey first. Only a passkey permits a new password.",
    setText:
      "It counts only once you have confirmed a second step. Until then nothing changes.",
    changeText:
      "Choose a new password, or enter the one you have to add a second step. Nothing changes before you have confirmed that step. A new app replaces the one you have.",
    newPassword: "Password",
    passwordHint: "15 to 128 characters. A few random words work well.",
    showPassword: "Show the password",
    unfit:
      "This password is too short, too long or too common. Choose another one.",
    withApp: "Continue with an authenticator app",
    withKey: "Continue with a security key",
    late: "This wasn't confirmed in time. Start again. Nothing has changed.",
    unsure:
      "An answer got lost, so this may already work. Close this and check the list, or start again.",
    back: "Back",

    scan: "Scan this code with your authenticator app, or enter the key by hand. Both appear only now.",
    qr: "QR code for your authenticator app",
    secret: "Key",
    copy: "Copy",
    copied: "Copied. Clear the clipboard afterwards.",
    copyFailed: "This browser didn't copy it. Select the text instead.",
    code: "Code from the app",
    codeHint: "Six digits that change every 30 seconds",
    wrongCode:
      "This code doesn't work. Enter the current one and check the clock of the device.",
    confirm: "Confirm",
    passwordSet: "Your password works now, together with your app.",

    touch:
      "Connect your security key. Touch it twice, once to add it and once to check it.",
    addKey: "Add security key",
    keySet: "Your password works now, together with your security key.",
    noKey:
      "The security key wasn't added. Try again, or use another one if you have added this one before.",

    renameTitle: "Name this key",
    save: "Save",
    renamed: "Saved.",
    notRenamed: "This name wasn't saved. Try again.",

    recovery: "Recovery codes",
    codesLeft: (count: number) =>
      count === 1 ? "One code is left." : `${count} codes are left.`,
    recoveryText:
      "If you lose everything else, one of these codes and an email let you in again.",
    createCodes: "Create recovery codes",
    replaceCodes: "Replace recovery codes",
    replaceTitle: "Replace your recovery codes?",
    replaceText: "The codes you have stop working at once.",
    codesLost:
      "Fedis hasn't confirmed new codes. Create them again, because the ones you have may no longer work.",
    codesTitle: "Your recovery codes",
    codesText:
      "Each code works once. Keep them where you find them without this device. You can't see them again after you close this.",
    codesFor: (email: string, host: string) => `${email} at ${host}`,
    print: "Print",
    saved: "I have saved them",

    where: "Where you're signed in",
    here: "This browser",
    unknownBrowser: "Unknown browser",
    lastHour: "Used within the last hour",
    used: (when: string) => `Last used ${when}`,
    end: "Sign out",
    endOne: (name: string) => `Sign out ${name}`,
    endAll: "Sign out all others",

    apps: "Which apps have access",
    noApps: "No app has access.",
    rights: {
      read: "read",
      write: "write and change",
      follow: "manage follows",
      push: "receive alerts",
      profile: "see who you are",
      admin: "moderate",
    } as Rights,
    may: (profile: string, rights: string) => `Can ${rights} for @${profile}`,
    neverUsed: "Not used lately",
    moreApps: "These are the 500 apps used last.",
    revoke: "End access",
    revokeOne: (name: string) => `End access of ${name}`,
    revokeAll: "End access of all apps",

    ask: {
      key: (name: string) => ({
        title: `Remove ${name}?`,
        text: "You can't sign in with it any more. Browsers that are signed in stay signed in. Delete it from your device as well.",
      }),
      lastFactor: (name: string) => ({
        title: `Remove ${name}?`,
        text: "This is the only second step, so your password goes with it.",
      }),
      password: {
        title: "Remove your password?",
        text: "The authenticator app and all security keys go with it.",
      },
      browser: (name: string) => ({
        title: `Sign out ${name}?`,
        text: "It loses access at once.",
      }),
      browsers: {
        title: "Sign out all other browsers?",
        text: "They lose access at once. This one stays signed in. Apps are listed below.",
      },
      app: (name: string, profile: string) => ({
        title: `End access of ${name}?`,
        text: `It can't do anything for @${profile} any more. You can connect it again.`,
      }),
      apps: {
        title: "End access of all apps?",
        text: "This counts for all your profiles. You can connect them again. Browsers stay signed in.",
      },
    },
    removed: "Removed.",
    ended: "Signed out.",
    revoked: "Access ended.",
    last: "This is your last way to sign in. Add another one first.",
    gone: "That was already gone.",
  },
  de: {
    title: "Anmeldung und Zugriff",
    about: (email: string) =>
      `Hier geht es um dich und ${email}, nicht um ein Profil. Sonst sieht das niemand.`,
    again:
      "Deine letzte Anmeldung ist eine Weile her. Melde dich noch einmal an, um diese Seite zu sehen.",
    whyFresh:
      "Danach kannst du fünf Minuten lang ändern, wie du dich anmeldest und wer Zugriff hat.",
    whyPasskey: "Nur ein Passkey erlaubt ein neues Passwort.",

    how: "Wie du dich anmeldest",
    onlyOne:
      "Du hast nur einen Weg, dich anzumelden. Füg einen weiteren hinzu, damit du auch ohne ihn hineinkommst.",
    noCodes:
      "Du hast keine Wiederherstellungscodes. Wenn du Passkeys und Passwort verlierst, kann dich niemand mehr hineinlassen.",
    added: (date) => `Hinzugefügt am ${date}`,
    addedEarlier: "Vor einer Weile hinzugefügt",
    unnamedPasskey: "Passkey ohne Namen",
    unnamedKey: "Sicherheitsschlüssel ohne Namen",
    rename: "Umbenennen",
    remove: "Entfernen",
    renameOne: (name) => `Umbenennen: ${name}`,
    removeOne: (name) => `Entfernen: ${name}`,

    passkeys: "Passkeys",
    noPasskey:
      "Du hast noch keinen Passkey. Damit meldest du dich ohne Passwort an.",
    addPasskey: "Passkey hinzufügen",
    addPasskeyText:
      "Dein Gerät oder dein Passwortmanager bewahrt den Passkey auf. Gib ihm einen Namen, damit du ihn später erkennst.",
    create: "Passkey erstellen",
    passkeyAdded: "Passkey hinzugefügt. Du kannst dich jetzt damit anmelden.",
    noneCreated:
      "Es wurde kein Passkey erstellt. Versuch es noch einmal oder nimm ein anderes Gerät, falls dieses schon einen für dich hat.",
    passkeyDenied:
      "Dieser Passkey kam nicht rechtzeitig an. Versuch es noch einmal.",
    full: "Mehr als zehn Passkeys und Sicherheitsschlüssel gehen nicht. Entfern zuerst einen.",
    oldBrowser:
      "Dieser Browser kann keine Passkeys erstellen. Nimm einen neueren.",
    name: "Name",
    nameHint: "Zum Beispiel dein Telefon",

    password: "Passwort",
    noPassword:
      "Du hast kein Passwort. Es funktioniert nur zusammen mit einer Authenticator-App oder einem Sicherheitsschlüssel.",
    hasPassword: "Dein Passwort funktioniert zusammen mit einem von diesen.",
    authenticator: "Authenticator-App",
    setPassword: "Passwort festlegen",
    changePassword: "Passwort ändern oder zweiten Schritt hinzufügen",
    removePassword: "Passwort entfernen",
    passkeyFirst:
      "Füg zuerst einen Passkey hinzu. Nur ein Passkey erlaubt ein neues Passwort.",
    setText:
      "Es zählt erst, wenn du einen zweiten Schritt bestätigt hast. Bis dahin ändert sich nichts.",
    changeText:
      "Wähl ein neues Passwort oder gib dein jetziges ein, um einen zweiten Schritt hinzuzufügen. Es ändert sich nichts, bevor du diesen Schritt bestätigt hast. Eine neue App ersetzt deine bisherige.",
    newPassword: "Passwort",
    passwordHint:
      "15 bis 128 Zeichen. Ein paar zufällige Wörter eignen sich gut.",
    showPassword: "Passwort zeigen",
    unfit:
      "Dieses Passwort ist zu kurz, zu lang oder zu verbreitet. Wähl ein anderes.",
    withApp: "Weiter mit einer Authenticator-App",
    withKey: "Weiter mit einem Sicherheitsschlüssel",
    late: "Das wurde nicht rechtzeitig bestätigt. Fang noch einmal an. Es hat sich nichts geändert.",
    unsure:
      "Eine Antwort ging verloren, also funktioniert das vielleicht schon. Schließ das hier und sieh in der Liste nach oder fang noch einmal an.",
    back: "Zurück",

    scan: "Scann diesen Code mit deiner Authenticator-App oder gib den Schlüssel von Hand ein. Beide erscheinen nur jetzt.",
    qr: "QR-Code für deine Authenticator-App",
    secret: "Schlüssel",
    copy: "Kopieren",
    copied: "Kopiert. Leer danach die Zwischenablage.",
    copyFailed:
      "Dieser Browser hat nichts kopiert. Markier stattdessen den Text.",
    code: "Code aus der App",
    codeHint: "Sechs Ziffern, die sich alle 30 Sekunden ändern",
    wrongCode:
      "Dieser Code funktioniert nicht. Gib den aktuellen ein und prüf die Uhr des Geräts.",
    confirm: "Bestätigen",
    passwordSet: "Dein Passwort funktioniert jetzt, zusammen mit deiner App.",

    touch:
      "Schließ deinen Sicherheitsschlüssel an. Berühr ihn zweimal, einmal zum Hinzufügen und einmal zum Prüfen.",
    addKey: "Sicherheitsschlüssel hinzufügen",
    keySet:
      "Dein Passwort funktioniert jetzt, zusammen mit deinem Sicherheitsschlüssel.",
    noKey:
      "Der Sicherheitsschlüssel wurde nicht hinzugefügt. Versuch es noch einmal oder nimm einen anderen, falls du diesen schon hinzugefügt hast.",

    renameTitle: "Gib diesem Schlüssel einen Namen",
    save: "Speichern",
    renamed: "Gespeichert.",
    notRenamed: "Dieser Name wurde nicht gespeichert. Versuch es noch einmal.",

    recovery: "Wiederherstellungscodes",
    codesLeft: (count) =>
      count === 1 ? "Ein Code ist übrig." : `${count} Codes sind übrig.`,
    recoveryText:
      "Wenn du alles andere verlierst, lassen dich einer dieser Codes und eine E-Mail wieder hinein.",
    createCodes: "Wiederherstellungscodes erstellen",
    replaceCodes: "Wiederherstellungscodes ersetzen",
    replaceTitle: "Wiederherstellungscodes ersetzen?",
    replaceText: "Deine bisherigen Codes funktionieren dann sofort nicht mehr.",
    codesLost:
      "Fedis hat neue Codes nicht bestätigt. Erstell sie noch einmal, denn deine bisherigen funktionieren vielleicht nicht mehr.",
    codesTitle: "Deine Wiederherstellungscodes",
    codesText:
      "Jeder Code gilt einmal. Bewahr sie so auf, dass du sie auch ohne dieses Gerät findest. Wenn du das hier schließt, siehst du sie nicht wieder.",
    codesFor: (email, host) => `${email} bei ${host}`,
    print: "Drucken",
    saved: "Ich habe sie gesichert",

    where: "Wo du angemeldet bist",
    here: "Dieser Browser",
    unknownBrowser: "Unbekannter Browser",
    lastHour: "In der letzten Stunde benutzt",
    used: (when) => `Zuletzt benutzt: ${when}`,
    end: "Abmelden",
    endOne: (name) => `Abmelden: ${name}`,
    endAll: "Alle anderen abmelden",

    apps: "Welche Apps Zugriff haben",
    noApps: "Keine App hat Zugriff.",
    rights: {
      read: "lesen",
      write: "schreiben und ändern",
      follow: "Follows verwalten",
      push: "Mitteilungen bekommen",
      profile: "sehen, wer du bist",
      admin: "moderieren",
    },
    may: (profile, rights) => `Kann für @${profile} ${rights}`,
    neverUsed: "Länger nicht benutzt",
    moreApps: "Das sind die 500 zuletzt benutzten Apps.",
    revoke: "Zugriff beenden",
    revokeOne: (name) => `Zugriff beenden: ${name}`,
    revokeAll: "Zugriff aller Apps beenden",

    ask: {
      key: (name) => ({
        title: `${name} entfernen?`,
        text: "Du kannst dich nicht mehr damit anmelden. Angemeldete Browser bleiben angemeldet. Lösch ihn auch auf deinem Gerät.",
      }),
      lastFactor: (name) => ({
        title: `${name} entfernen?`,
        text: "Das ist der einzige zweite Schritt. Dein Passwort verschwindet deshalb mit.",
      }),
      password: {
        title: "Passwort entfernen?",
        text: "Die Authenticator-App und alle Sicherheitsschlüssel verschwinden mit.",
      },
      browser: (name) => ({
        title: `${name} abmelden?`,
        text: "Der Zugriff endet dort sofort.",
      }),
      browsers: {
        title: "Alle anderen Browser abmelden?",
        text: "Der Zugriff endet dort sofort. Dieser bleibt angemeldet. Apps stehen weiter unten.",
      },
      app: (name, profile) => ({
        title: `Zugriff von ${name} beenden?`,
        text: `Die App kann nichts mehr für @${profile} tun. Du kannst sie wieder verbinden.`,
      }),
      apps: {
        title: "Zugriff aller Apps beenden?",
        text: "Das gilt für alle deine Profile. Du kannst sie wieder verbinden. Browser bleiben angemeldet.",
      },
    },
    removed: "Entfernt.",
    ended: "Abgemeldet.",
    revoked: "Zugriff beendet.",
    last: "Das ist dein letzter Weg, dich anzumelden. Füg zuerst einen anderen hinzu.",
    gone: "Das war schon weg.",
  },
});

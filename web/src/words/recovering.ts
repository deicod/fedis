import { catalog } from "./catalog.ts";

export const recovering = catalog({
  en: {
    title: "Recover access",
    signedIn:
      "You're signed in. You can create new recovery codes and add a passkey here:",
    stuck:
      "If you can't sign in there again, sign out first and come back to this page. This browser then loses access as well, so have a recovery code and your mailbox at hand.",
    signOut: "Sign out and recover access",

    needs:
      "An email and one of your recovery codes let you in again. You then create a new passkey on this device. Without a recovery code nobody can let you in.",
    ask: "Send me an email",
    notAsked: "Fedis didn't accept this address. Check it and try again.",
    have: "I have the email already",
    sent: "If this address belongs to somebody with recovery codes, an email is on its way. Only the newest one works, for 15 minutes.",
    link: "Code from the email",
    code: "Recovery code",
    codeHint: "One of those you have saved. It's used up once both are right.",
    another: "Send me another email",
    wrong:
      "These codes don't work together. Only the newest email counts, for 15 minutes, and each recovery code works once.",

    right:
      "Both codes are right. You now have five minutes to create a new passkey. Your device or your password manager keeps it. Nothing else changes yet.",
    noneCreated:
      "No passkey was created. Try again. If this device already has one for you, sign in with that one.",
    notCreated: "This passkey doesn't work here. Create another one.",
    over: "This recovery has ended. Request a new email and use another recovery code.",
    cancel: "Cancel",

    ready: "Your new passkey is ready. Once you use it, everything else ends:",
    ends: [
      "every other browser and app you're signed in with",
      "your old passkeys and security keys",
      "your password and its authenticator app",
      "all other recovery codes",
    ],
    stays:
      "Your profiles, posts and followers stay. If you cancel, only the recovery code is used up.",
    use: "Use it and end everything else",
    noneUsed: "The new passkey wasn't used. Try again.",
    notUsed:
      "This wasn't your new passkey, or it took too long. Create another.",
    unsure:
      "An answer got lost, so your new passkey may already be the only way in. Try to sign in with it first.",

    done: "Everything else has ended. Sign in with your new passkey, then create new recovery codes.",
  },
  de: {
    title: "Zugang wiederherstellen",
    signedIn:
      "Du bist angemeldet. Neue Wiederherstellungscodes und Passkeys erstellst du hier:",
    stuck:
      "Wenn du dich dort nicht mehr anmelden kannst, melde dich zuerst ab und komm auf diese Seite zurück. Dann verliert auch dieser Browser den Zugang, also halte einen Wiederherstellungscode und dein Postfach bereit.",
    signOut: "Abmelden und Zugang wiederherstellen",

    needs:
      "Eine E-Mail und einer deiner Wiederherstellungscodes lassen dich wieder hinein. Danach erstellst du auf diesem Gerät einen neuen Passkey. Ohne Wiederherstellungscode kann dich niemand hineinlassen.",
    ask: "E-Mail anfordern",
    notAsked:
      "Fedis hat diese Adresse nicht angenommen. Prüf sie und versuch es noch einmal.",
    have: "Ich habe die E-Mail schon",
    sent: "Wenn diese Adresse zu jemandem mit Wiederherstellungscodes gehört, ist eine E-Mail unterwegs. Nur die neueste gilt, und zwar 15 Minuten.",
    link: "Code aus der E-Mail",
    code: "Wiederherstellungscode",
    codeHint:
      "Einer von denen, die du gesichert hast. Er ist verbraucht, sobald beide stimmen.",
    another: "Neue E-Mail anfordern",
    wrong:
      "Diese Codes passen nicht zusammen. Nur die neueste E-Mail gilt, und zwar 15 Minuten, und jeder Wiederherstellungscode nur einmal.",

    right:
      "Beide Codes stimmen. Du hast jetzt fünf Minuten, um einen neuen Passkey zu erstellen. Dein Gerät oder dein Passwortmanager bewahrt ihn auf. Sonst ändert sich noch nichts.",
    noneCreated:
      "Es wurde kein Passkey erstellt. Versuch es noch einmal. Falls dieses Gerät schon einen für dich hat, melde dich damit an.",
    notCreated:
      "Dieser Passkey funktioniert hier nicht. Erstell einen anderen.",
    over: "Diese Wiederherstellung ist beendet. Fordere eine neue E-Mail an und nimm einen anderen Wiederherstellungscode.",
    cancel: "Abbrechen",

    ready:
      "Dein neuer Passkey ist bereit. Sobald du ihn verwendest, endet alles andere:",
    ends: [
      "jeder andere Browser und jede App, in denen du angemeldet bist",
      "deine alten Passkeys und Sicherheitsschlüssel",
      "dein Passwort und die Authenticator-App dazu",
      "alle übrigen Wiederherstellungscodes",
    ],
    stays:
      "Deine Profile, Beiträge und Follower bleiben. Wenn du abbrichst, ist nur der Wiederherstellungscode verbraucht.",
    use: "Verwenden und alles andere beenden",
    noneUsed: "Der neue Passkey wurde nicht verwendet. Versuch es noch einmal.",
    notUsed:
      "Das war nicht dein neuer Passkey, oder es hat zu lange gedauert. Erstell einen weiteren.",
    unsure:
      "Eine Antwort ging verloren. Vielleicht kommst du schon nur noch mit deinem neuen Passkey hinein. Versuch zuerst, dich damit anzumelden.",

    done: "Alles andere ist beendet. Melde dich mit deinem neuen Passkey an und erstell danach neue Wiederherstellungscodes.",
  },
});

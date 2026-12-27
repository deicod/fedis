import { catalog } from "./catalog.ts";

export const signingIn = catalog({
  en: {
    reason: "Sign in to see this page.",
    signUp: "Create an account",
    usePasskey: "Sign in with a passkey",
    passkeyInstead: "Use a passkey instead",
    noPasskey: "No passkey was used. Try again or use a password.",
    wrongPasskey: "This passkey doesn't work here. Try another one.",
    passwordInstead: "Use a password instead",
    email: "Email address",
    password: "Password",
    wrongPassword: "This email address and password don't match. Check both.",
    next: "Continue",
    second: "Your password is right. Now confirm that it's you.",
    code: "Code from your authenticator app",
    codeHint: "Six digits that change every 30 seconds",
    wrongCode:
      "This code doesn't work. Each one works only once, so wait for the next.",
    keyInstead: "Use a security key instead",
    noKey: "No security key was used. Try again or enter a code.",
    wrongKey: "This security key doesn't work here. Enter a code.",
    back: "Back",
    lost: "I can't sign in any more",
    /** Below every failed sign-in, whatever the reason */
    decided: "Read decisions about my profile or login",
    repeat: "Confirm that it's you",
    repeatPasskey: "Use a passkey",
    confirm: "Confirm",
    stranger:
      "This login belongs to somebody else. Use your own to change something here.",
    choose: "Choose a profile",
    chooseText: "You can switch at any time in the menu.",
    roles: { owner: "Owner", manager: "Manager", editor: "Editor" },
    none: "You have no profile on this server right now.",
  },
  de: {
    reason: "Melde dich an, um diese Seite zu sehen.",
    signUp: "Konto erstellen",
    usePasskey: "Mit Passkey anmelden",
    passkeyInstead: "Passkey verwenden",
    noPasskey:
      "Es wurde kein Passkey verwendet. Versuch es noch einmal oder nimm ein Passwort.",
    wrongPasskey:
      "Dieser Passkey funktioniert hier nicht. Versuch einen anderen.",
    passwordInstead: "Passwort verwenden",
    email: "E-Mail-Adresse",
    password: "Passwort",
    wrongPassword:
      "E-Mail-Adresse und Passwort passen nicht zusammen. Prüf beides.",
    next: "Weiter",
    second: "Dein Passwort stimmt. Bestätige jetzt, dass du es bist.",
    code: "Code aus deiner Authenticator-App",
    codeHint: "Sechs Ziffern, die sich alle 30 Sekunden ändern",
    wrongCode:
      "Dieser Code funktioniert nicht. Jeder gilt nur einmal, also warte auf den nächsten.",
    keyInstead: "Sicherheitsschlüssel verwenden",
    noKey:
      "Es wurde kein Sicherheitsschlüssel verwendet. Versuch es noch einmal oder gib einen Code ein.",
    wrongKey:
      "Dieser Sicherheitsschlüssel funktioniert hier nicht. Gib einen Code ein.",
    back: "Zurück",
    lost: "Ich kann mich nicht mehr anmelden",
    decided: "Entscheidungen zu meinem Profil oder meiner Anmeldung lesen",
    repeat: "Bestätige, dass du es bist",
    repeatPasskey: "Passkey verwenden",
    confirm: "Bestätigen",
    stranger:
      "Diese Anmeldung gehört jemand anderem. Nimm deine eigene, um hier etwas zu ändern.",
    choose: "Wähl ein Profil",
    chooseText: "Im Menü kannst du jederzeit wechseln.",
    roles: { owner: "Besitz", manager: "Verwaltung", editor: "Redaktion" },
    none: "Du hast gerade kein Profil auf diesem Server.",
  },
});

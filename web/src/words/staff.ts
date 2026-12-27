import type { Key } from "../staff/instance.svelte.ts";
import { catalog } from "./catalog.ts";

/** The staff workspace */
export const staff = catalog({
  en: {
    title: "Moderation",
    places: "Parts of the workspace",
    names: {
      queue: "Queue",
      people: "People",
      servers: "Servers",
      instance: "Instance",
      log: "Log",
    },
    none: (profile: string) =>
      `@${profile} isn't appointed as staff for this page.`,
    denied:
      "Your staff rights don't cover this any more. Ask whoever runs this server.",
    locked:
      "Staff work needs a login from the last five minutes. It then lasts for half an hour.",
    confirm: "Confirm that it's you",
    why: "Staff work needs a fresh login. It then lasts for half an hour.",
    stranger: (profile: string) =>
      `This login has no staff rights for @${profile}. Use your own.`,

    never: "Nobody has changed a setting yet.",
    last: (date: string, by?: string) =>
      by
        ? `Settings last changed by @${by} on ${date}`
        : `Settings last changed on ${date} by an operator or a former member of staff`,

    texts: "What visitors read",
    save: "Save texts",
    saved: "Texts saved. Visitors see them now.",
    preview: "How visitors see it",
    fields: {
      title: "Name",
      description: "Short description",
      contact_email: "Contact address",
      contact_account: "Contact profile",
      languages: "Languages",
      extended_description: "More about this server",
      privacy_policy: "Privacy policy",
    } satisfies Record<Key, string>,
    titleHint: "Without a name visitors read the domain.",
    contactHint: "A profile on this server, such as @alex",
    long: "Empty lines separate paragraphs. Addresses and hashtags become links.",
    language: (at: number) => `Language ${at}`,
    noLanguage: "None",
    noAddress: "Enter one address such as help@example.org.",
    noProfile: "There is no such profile on this server, or it is suspended.",
    keys: {
      title: "the name",
      description: "the short description",
      contact_email: "the contact address",
      contact_account: "the contact profile",
      languages: "the languages",
      extended_description: "the text about this server",
      privacy_policy: "the privacy policy",
    } satisfies Record<Key, string>,

    rules: "Rules",
    rulesText:
      "Everybody can read them, and reports can name them. A case keeps the words from when it was reported.",
    noRules: "There are no rules yet.",
    rule: (at: number) => `Rule ${at}`,
    edit: "Edit",
    editRule: (at: number) => `Edit rule ${at}`,
    saveRule: "Save rule",
    ruleSaved: "Rule saved.",
    newRule: "New rule",
    addRule: "Add rule",
    ruleAdded: "Rule added. Visitors see it now.",
    full: "There are 50 rules, and no more fit. Retire one first.",
    ruleNewer: (text: string) =>
      `Someone else has changed this rule since you began. It now says: “${text}” If you save anyway, your version replaces it.`,
    ruleGone:
      "Someone else has retired this rule. Your text is still here, and you can add it as a new rule.",
    retire: "Retire",
    retireRule: (at: number) => `Retire rule ${at}`,
    retireTitle: (at: number) => `Retire rule ${at}?`,
    retireText:
      "Visitors no longer see it, and new reports can't name it. Cases keep its words. It can't come back, you can only add it as a new rule.",
    retired: "Rule retired.",
    retiredNewer:
      "Someone else has just changed this rule, so it is still there. Read it again first.",

    signUp: "Sign-up",
    isOpen: "Sign-up is open.",
    isClosed: "Sign-up is closed. Only operators add people.",
    openSignUp: "Open sign-up",
    openTitle: "Open sign-up to everyone?",
    openText:
      "People who confirm an address from an allowed domain can create an account and post at once. Nobody approves it first, so expect more reports. If you close sign-up later, these accounts stay.",
    opened: "Sign-up is open.",
    closeSignUp: "Close sign-up",
    closeTitle: "Close sign-up?",
    closeText:
      "Nobody can create an account any more. Codes that are still on their way stop working. Existing accounts stay.",
    closed: "Sign-up is closed.",
    noMail:
      "This server can't send email, so nobody could confirm an address. An operator has to set up mail delivery before you can open sign-up.",
    openWithoutMail:
      "Sign-up is switched on, but this server can't send email. Visitors read that it is closed until an operator sets up mail delivery.",
    emailDomainBlocks: "Blocked email domains",
    emailDomainBlocksText:
      "Block public sign-ups from a domain and its subdomains.",
    emailDomain: "Email domain",
    invalidEmailDomain: "Enter a domain such as example.org.",
    blockEmailDomain: "Block domain",
    noEmailDomainBlocks: "No email domains are blocked.",
    noOlderEmailDomains: "There are no older email domain blocks.",
    firstEmailDomains: "First page",
    olderEmailDomains: "Older blocks",
    removeEmailBlock: "Remove block",
    removeEmailDomain: (domain: string) => `Remove block on ${domain}`,
    removeEmailDomainTitle: (domain: string) =>
      `Remove the block on ${domain}?`,
    removeEmailDomainText:
      "If public sign-up is open, addresses from this domain and its subdomains can request a code wherever no other block applies.",
    emailDomainAdded: "Email domain blocked.",
    emailDomainRemoved: "Email domain block removed.",
  },
  de: {
    title: "Moderation",
    places: "Bereiche der Moderation",
    names: {
      queue: "Warteschlange",
      people: "Personen",
      servers: "Server",
      instance: "Instanz",
      log: "Protokoll",
    },
    none: (profile: string) =>
      `@${profile} ist für diese Seite nicht als Team der Instanz eingesetzt.`,
    denied:
      "Deine Rechte in der Moderation reichen dafür nicht mehr. Frag die Person, die diesen Server betreibt.",
    locked:
      "Für die Moderation muss deine letzte Anmeldung höchstens fünf Minuten her sein. Danach gilt sie eine halbe Stunde.",
    confirm: "Bestätige, dass du es bist",
    why: "Die Moderation braucht eine frische Anmeldung. Danach gilt sie eine halbe Stunde.",
    stranger: (profile: string) =>
      `Diese Anmeldung hat bei @${profile} keine Rechte in der Moderation. Nimm deine eigene.`,

    never: "Noch niemand hat eine Einstellung geändert.",
    last: (date: string, by?: string) =>
      by
        ? `Einstellungen zuletzt geändert von @${by} am ${date}`
        : `Einstellungen zuletzt geändert am ${date}, beim Betrieb des Servers oder von jemandem, der nicht mehr moderiert`,

    texts: "Was Gäste lesen",
    save: "Texte speichern",
    saved: "Texte gespeichert. Gäste sehen sie jetzt.",
    preview: "So sehen es Gäste",
    fields: {
      title: "Name",
      description: "Kurze Beschreibung",
      contact_email: "Kontaktadresse",
      contact_account: "Kontaktprofil",
      languages: "Sprachen",
      extended_description: "Mehr über diesen Server",
      privacy_policy: "Datenschutzerklärung",
    },
    titleHint: "Ohne Namen lesen Gäste die Domain.",
    contactHint: "Ein Profil auf diesem Server, etwa @alex",
    long: "Leere Zeilen trennen Absätze. Adressen und Hashtags werden zu Links.",
    language: (at: number) => `Sprache ${at}`,
    noLanguage: "Keine",
    noAddress: "Gib eine Adresse wie hilfe@example.org ein.",
    noProfile:
      "Dieses Profil gibt es auf diesem Server nicht, oder es ist gesperrt.",
    keys: {
      title: "den Namen",
      description: "die kurze Beschreibung",
      contact_email: "die Kontaktadresse",
      contact_account: "das Kontaktprofil",
      languages: "die Sprachen",
      extended_description: "den Text über diesen Server",
      privacy_policy: "die Datenschutzerklärung",
    },

    rules: "Regeln",
    rulesText:
      "Alle können sie lesen, und Meldungen können sie nennen. Ein Fall behält den Wortlaut vom Zeitpunkt der Meldung.",
    noRules: "Es gibt noch keine Regeln.",
    rule: (at: number) => `Regel ${at}`,
    edit: "Bearbeiten",
    editRule: (at: number) => `Regel ${at} bearbeiten`,
    saveRule: "Regel speichern",
    ruleSaved: "Regel gespeichert.",
    newRule: "Neue Regel",
    addRule: "Regel hinzufügen",
    ruleAdded: "Regel hinzugefügt. Gäste sehen sie jetzt.",
    full: "Es gibt 50 Regeln, mehr passen nicht. Zieh erst eine zurück.",
    ruleNewer: (text: string) =>
      `Jemand anderes hat diese Regel geändert, seit du angefangen hast. Sie lautet jetzt: „${text}“ Speicherst du trotzdem, ersetzt deine Fassung sie.`,
    ruleGone:
      "Jemand anderes hat diese Regel zurückgezogen. Dein Text ist noch da, und du kannst ihn als neue Regel hinzufügen.",
    retire: "Zurückziehen",
    retireRule: (at: number) => `Regel ${at} zurückziehen`,
    retireTitle: (at: number) => `Regel ${at} zurückziehen?`,
    retireText:
      "Gäste sehen sie nicht mehr, und neue Meldungen können sie nicht nennen. Fälle behalten ihren Wortlaut. Sie kommt nicht zurück, du kannst sie nur als neue Regel hinzufügen.",
    retired: "Regel zurückgezogen.",
    retiredNewer:
      "Jemand anderes hat diese Regel gerade geändert, darum ist sie noch da. Lies sie erst noch einmal.",

    signUp: "Registrierung",
    isOpen: "Die Registrierung ist offen.",
    isClosed:
      "Die Registrierung ist geschlossen. Nur wer den Server betreibt, fügt Personen hinzu.",
    openSignUp: "Registrierung öffnen",
    openTitle: "Registrierung für alle öffnen?",
    openText:
      "Wer eine Adresse von einer zugelassenen Domain bestätigt, kann ein Konto erstellen und sofort Beiträge schreiben. Niemand prüft das vorher, also rechne mit mehr Meldungen. Schließt du die Registrierung später, bleiben diese Konten.",
    opened: "Die Registrierung ist offen.",
    closeSignUp: "Registrierung schließen",
    closeTitle: "Registrierung schließen?",
    closeText:
      "Niemand kann dann noch ein Konto erstellen. Codes, die gerade unterwegs sind, gelten nicht mehr. Bestehende Konten bleiben.",
    closed: "Die Registrierung ist geschlossen.",
    noMail:
      "Dieser Server kann keine E-Mails senden, also könnte niemand eine Adresse bestätigen. Wer den Server betreibt, muss erst den Mailversand einrichten.",
    openWithoutMail:
      "Die Registrierung ist eingeschaltet, aber dieser Server kann keine E-Mails senden. Gäste lesen, dass sie geschlossen ist, bis der Mailversand eingerichtet ist.",
    emailDomainBlocks: "Gesperrte E-Mail-Domains",
    emailDomainBlocksText:
      "Sperre die öffentliche Registrierung für eine Domain und ihre Subdomains.",
    emailDomain: "E-Mail-Domain",
    invalidEmailDomain: "Gib eine Domain wie example.org ein.",
    blockEmailDomain: "Domain sperren",
    noEmailDomainBlocks: "Es sind keine E-Mail-Domains gesperrt.",
    noOlderEmailDomains: "Es gibt keine älteren E-Mail-Domain-Sperren.",
    firstEmailDomains: "Erste Seite",
    olderEmailDomains: "Ältere Sperren",
    removeEmailBlock: "Sperre aufheben",
    removeEmailDomain: (domain: string) => `Sperre aufheben für ${domain}`,
    removeEmailDomainTitle: (domain: string) =>
      `Sperre für ${domain} aufheben?`,
    removeEmailDomainText:
      "Bei offener Registrierung können Adressen dieser Domain und ihrer Subdomains einen Code anfordern, wenn keine weitere Sperre greift.",
    emailDomainAdded: "E-Mail-Domain gesperrt.",
    emailDomainRemoved: "E-Mail-Domain-Sperre aufgehoben.",
  },
});

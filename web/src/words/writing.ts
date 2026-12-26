import { catalog } from "./catalog.ts";

const group = ([first, ...others]: string[], people: string) =>
  others.length ? `${others.length + 1} ${people}` : `@${first}`;

export const writing = catalog({
  en: {
    from: "From",
    to: {
      public: "To everyone",
      unlisted: "To everyone, quietly",
      private: "To followers",
      direct: "Private mention",
    },
    choose: "Choose who can read this",
    audience: "Who can read this",
    names: {
      public: "Public",
      unlisted: "Quiet public",
      private: "Followers",
      direct: "Private mention",
    },
    readers: {
      public: "Everyone can read it. It appears in public lists.",
      unlisted: "Everyone can read it. It stays out of public lists.",
      private: "Only your followers can read it.",
      direct: "Only the people you add can read it.",
    },
    /** What stands before the people who are added */
    recipients: { private: "And to", direct: "To" },
    nobody: "Write @name in the text and add who should read this.",
    remove: (name: string) => `Remove @${name}`,
    onlyNamed: {
      private: "These people read this only if they follow you.",
      direct: "These people are only named and can't read this.",
    },
    add: (name: string) => `Add @${name}`,
    adding: (name: string) => `Looking for @${name}…`,
    unknown: (name: string) => `Fedis can't find @${name}. Check the name.`,
    replyTo: (name: string) => `Reply to @${name}`,
    widerThanParent: "More people can read this than the post you answer.",
    parentGone: "The post you answer is gone or not visible to you.",
    quoteOf: (name: string) => `Quote @${name}`,
    quotedGone: "The post you quote is gone or not visible to you.",
    widerThanQuoted: "Not everyone who reads this can see the post you quote.",
    decides: (name: string) =>
      `@${name} decides whether the post appears here. Until then, readers see only your text.`,
    noQuote: (name: string) => `@${name} doesn't allow quotes of this post.`,
    detach: "Post without it",
    edit: "Edit post",
    audienceStays: "An edit doesn't change who can read the post.",
    save: "Save changes",
    saveAnyway: "Save anyway",
    saving: "Saving…",
    saved: "Changes saved.",
    unchanged: "You haven't changed anything yet.",
    /** The post has another version than the one that was opened. */
    newer:
      "This post has changed since you opened it. If you save anyway, only what you changed here replaces the newer version.",
    showNewer: "Show the current version",
    unsaved: "Fedis hasn't confirmed your changes. Try again.",
    editedGone:
      "The post you edit is gone or not visible to you. Your text is still here.",
    postAnew: "Write a new post with it",
    losesVotes: "If you save this, all votes so far will be gone.",
    /** The end of the poll of a published post */
    keepEnd: (when: string) => `As before, until ${when}`,
    ended: (when: string) => `Ended ${when}`,
    leaveEdit: "Cancel",
    discardEdit: "Discard changes",
    discardEditText: "The post stays as it is.",
    noLanguage: "Not specified",
    suggestions: "Suggestions",
    suggested: (count: number) =>
      count === 1
        ? "1 suggestion. Choose it with the arrow keys."
        : `${count} suggestions. Choose one with the arrow keys.`,
    /** After the audience has become wider */
    wider: {
      public: "Now everyone can read this. It appears in public lists.",
      unlisted: "Now everyone can read this, even without an account.",
      private: "Now your followers can read this.",
    },
    text: "Text",
    prompt: "What would you like to say?",
    warning: "Warning",
    warningHint: "Readers see it first and decide whether to open the post.",
    addWarning: "Add a warning",
    removeWarning: "Remove the warning",
    sensitive: "Mark media as sensitive",
    language: "Language",
    yours: "Your languages",
    others: "All languages",
    quotes: "Who can quote this",
    quotePolicies: {
      public: "Everyone",
      manual: "People I approve",
      nobody: "Nobody",
    },
    post: {
      public: "Post publicly",
      unlisted: "Post quietly",
      private: "Post to followers",
    },
    postUndecided: "Post",
    send: (people: string[]) =>
      people.length ? `Send to ${group(people, "people")}` : "Send",
    posting: "Posting…",
    posted: {
      public: "Posted publicly.",
      unlisted: "Posted quietly.",
      private: "Posted to followers.",
    },
    sent: (people: string[]) => `Sent to ${group(people, "people")}.`,
    left: (count: number) =>
      count === 1 ? "1 character left" : `${count} characters left`,
    over: (count: number) =>
      count === 1 ? "1 character too many" : `${count} characters too many`,
    fewer: (count: number) => `Fewer than ${count} characters left`,
    noText: "Write something first.",
    noRecipient: "Add who should read this first.",
    noWarning: "Say what readers should know, or remove the warning.",
    noAudience: "Choose who can read this first.",
    files: "Files",
    addFiles: "Add images or sound",
    poll: "Poll",
    addPoll: "Add a poll",
    removePoll: "Remove the poll",
    either: "A post can have files or a poll, but not both.",
    answer: (at: number) => `Answer ${at}`,
    answersHint: "Answers you leave empty won't appear.",
    several: "People can choose several answers",
    hideTotals: "Hide the result until the end",
    duration: "Open for",
    flaws: {
      few: "Write at least two answers.",
      twice: "This answer is already there.",
      ended: "This poll has ended. Choose how long it opens again.",
    },
    pending: "Your files haven't arrived yet. Wait until they are ready.",
    failed: "Remove the file that didn't work, or try it again.",
    descriptionTooLong: (count: number) =>
      `A description is too long by ${count === 1 ? "1 character" : `${count} characters`}.`,
    tooLong: (count: number) =>
      `This is too long by ${count === 1 ? "1 character" : `${count} characters`}.`,
    unsure:
      "Fedis hasn't confirmed this post. Try again. It won't appear twice.",
    earlier:
      "Fedis has already published a version of this. Compare it before you post again.",
    showEarlier: "Show the published post",
    discard: "Discard draft",
    discardText: "Everything in it will be gone for good.",
    keep: "Keep writing",
    replace: "Replace your draft?",
    replaceText:
      "You have an unsent text here. The shared text would take its place.",
    replaceWithReply:
      "You have an unsent text here. The reply would take its place.",
    replaceWithQuote:
      "You have an unsent text here. The quote would take its place.",
    replaceWithEdit:
      "You have an unsent text here. The post you want to edit would take its place.",
    useShared: "Replace draft",
    keepDraft: "Keep draft",
    unsent: "Unsent text",
    leftBehind: (profile: string) =>
      `You can no longer act for @${profile}, so this can't be posted there. The text is still in this browser.`,
    copied: "Copied.",
    discarded: "Draft discarded.",
  },
  de: {
    from: "Von",
    to: {
      public: "An alle",
      unlisted: "Still an alle",
      private: "An Follower",
      direct: "Private Erwähnung",
    },
    choose: "Wähl, wer das lesen kann",
    audience: "Wer das lesen kann",
    names: {
      public: "Öffentlich",
      unlisted: "Öffentlich (still)",
      private: "Follower",
      direct: "Private Erwähnung",
    },
    readers: {
      public: "Alle können ihn lesen. Er erscheint in öffentlichen Listen.",
      unlisted:
        "Alle können ihn lesen. Er erscheint nicht in öffentlichen Listen.",
      private: "Nur deine Follower können ihn lesen.",
      direct: "Nur wen du hinzufügst, kann ihn lesen.",
    },
    recipients: { private: "Und an", direct: "An" },
    nobody: "Schreib @name in den Text und füg hinzu, wer das lesen soll.",
    remove: (name: string) => `@${name} entfernen`,
    onlyNamed: {
      private: "Diese Personen lesen das nur, wenn sie dir folgen.",
      direct: "Diese Personen sind nur genannt und können das nicht lesen.",
    },
    add: (name: string) => `@${name} hinzufügen`,
    adding: (name: string) => `Suche @${name} …`,
    unknown: (name: string) => `Fedis findet @${name} nicht. Prüf den Namen.`,
    replyTo: (name: string) => `Antwort an @${name}`,
    widerThanParent:
      "Das können mehr Leute lesen als den Beitrag, auf den du antwortest.",
    parentGone:
      "Der Beitrag, auf den du antwortest, ist weg oder für dich nicht sichtbar.",
    quoteOf: (name: string) => `Zitat von @${name}`,
    quotedGone:
      "Der Beitrag, den du zitierst, ist weg oder für dich nicht sichtbar.",
    widerThanQuoted:
      "Nicht alle, die das lesen, sehen den Beitrag, den du zitierst.",
    decides: (name: string) =>
      `@${name} entscheidet, ob der Beitrag hier erscheint. Bis dahin sehen alle nur deinen Text.`,
    noQuote: (name: string) => `@${name} erlaubt keine Zitate dieses Beitrags.`,
    detach: "Ohne ihn posten",
    edit: "Beitrag bearbeiten",
    audienceStays: "Wer den Beitrag lesen kann, ändert sich dadurch nicht.",
    save: "Änderungen speichern",
    saveAnyway: "Trotzdem speichern",
    saving: "Wird gespeichert …",
    saved: "Änderungen gespeichert.",
    unchanged: "Du hast noch nichts geändert.",
    newer:
      "Dieser Beitrag hat sich geändert, seit du ihn geöffnet hast. Wenn du trotzdem speicherst, ersetzt nur das die neuere Fassung, was du hier geändert hast.",
    showNewer: "Aktuelle Fassung zeigen",
    unsaved:
      "Fedis hat deine Änderungen nicht bestätigt. Versuch es noch einmal.",
    editedGone:
      "Der Beitrag, den du bearbeitest, ist weg oder für dich nicht sichtbar. Dein Text ist noch da.",
    postAnew: "Damit einen neuen Beitrag schreiben",
    losesVotes: "Wenn du das speicherst, sind alle bisherigen Stimmen weg.",
    keepEnd: (when: string) => `Wie bisher, bis ${when}`,
    ended: (when: string) => `Beendet am ${when}`,
    leaveEdit: "Abbrechen",
    discardEdit: "Änderungen verwerfen",
    discardEditText: "Der Beitrag bleibt, wie er ist.",
    noLanguage: "Nicht angegeben",
    suggestions: "Vorschläge",
    suggested: (count: number) =>
      count === 1
        ? "1 Vorschlag. Wähl ihn mit den Pfeiltasten."
        : `${count} Vorschläge. Wähl einen mit den Pfeiltasten.`,
    wider: {
      public:
        "Jetzt können das alle lesen. Es erscheint in öffentlichen Listen.",
      unlisted: "Jetzt können das alle lesen, auch ohne Konto.",
      private: "Jetzt können das deine Follower lesen.",
    },
    text: "Text",
    prompt: "Was möchtest du sagen?",
    warning: "Warnung",
    warningHint:
      "Sie steht vor dem Beitrag. Danach entscheiden alle selbst, ob sie ihn öffnen.",
    addWarning: "Warnung hinzufügen",
    removeWarning: "Warnung entfernen",
    sensitive: "Medien als heikel markieren",
    language: "Sprache",
    yours: "Deine Sprachen",
    others: "Alle Sprachen",
    quotes: "Wer das zitieren kann",
    quotePolicies: {
      public: "Alle",
      manual: "Alle, denen ich es erlaube",
      nobody: "Niemand",
    },
    post: {
      public: "Öffentlich posten",
      unlisted: "Still posten",
      private: "An Follower posten",
    },
    postUndecided: "Posten",
    send: (people: string[]) =>
      people.length ? `An ${group(people, "Personen")} senden` : "Senden",
    posting: "Wird gepostet …",
    posted: {
      public: "Öffentlich gepostet.",
      unlisted: "Still gepostet.",
      private: "An Follower gepostet.",
    },
    sent: (people: string[]) => `An ${group(people, "Personen")} gesendet.`,
    left: (count: number) => `Noch ${count} Zeichen`,
    over: (count: number) => `${count} Zeichen zu viel`,
    fewer: (count: number) => `Weniger als ${count} Zeichen übrig`,
    noText: "Schreib zuerst etwas.",
    noRecipient: "Füg zuerst hinzu, wer das lesen soll.",
    noWarning: "Sag, worum es geht, oder entfern die Warnung.",
    noAudience: "Wähl zuerst, wer das lesen kann.",
    files: "Dateien",
    addFiles: "Bilder oder Ton hinzufügen",
    poll: "Umfrage",
    addPoll: "Umfrage hinzufügen",
    removePoll: "Umfrage entfernen",
    either:
      "Ein Beitrag kann Dateien oder eine Umfrage haben, aber nicht beides.",
    answer: (at: number) => `Antwort ${at}`,
    answersHint: "Leere Antworten erscheinen nicht.",
    several: "Mehrere Antworten erlauben",
    hideTotals: "Ergebnis erst am Ende zeigen",
    duration: "Dauer",
    flaws: {
      few: "Schreib mindestens zwei Antworten.",
      twice: "Diese Antwort gibt es schon.",
      ended: "Diese Umfrage ist beendet. Wähl, wie lange sie wieder läuft.",
    },
    pending: "Deine Dateien sind noch unterwegs. Warte, bis sie bereit sind.",
    failed:
      "Entfern die Datei, die nicht geklappt hat, oder versuch es noch einmal.",
    descriptionTooLong: (count: number) =>
      `Eine Beschreibung ist um ${count} Zeichen zu lang.`,
    tooLong: (count: number) => `Das ist um ${count} Zeichen zu lang.`,
    unsure:
      "Fedis hat diesen Beitrag nicht bestätigt. Versuch es noch einmal. Er erscheint nicht doppelt.",
    earlier:
      "Fedis hat davon schon eine Fassung veröffentlicht. Vergleich sie, bevor du noch einmal postest.",
    showEarlier: "Veröffentlichten Beitrag zeigen",
    discard: "Entwurf verwerfen",
    discardText: "Alles darin ist dann endgültig weg.",
    keep: "Weiterschreiben",
    replace: "Entwurf ersetzen?",
    replaceText:
      "Hier steht noch ein ungesendeter Text. Der geteilte Text würde ihn ersetzen.",
    replaceWithReply:
      "Hier steht noch ein ungesendeter Text. Die Antwort würde ihn ersetzen.",
    replaceWithQuote:
      "Hier steht noch ein ungesendeter Text. Das Zitat würde ihn ersetzen.",
    replaceWithEdit:
      "Hier steht noch ein ungesendeter Text. Der Beitrag, den du bearbeiten willst, würde ihn ersetzen.",
    useShared: "Entwurf ersetzen",
    keepDraft: "Entwurf behalten",
    unsent: "Ungesendeter Text",
    leftBehind: (profile: string) =>
      `Du kannst nicht mehr für @${profile} handeln. Deshalb lässt sich das dort nicht posten. Der Text ist noch in diesem Browser.`,
    copied: "Kopiert.",
    discarded: "Entwurf verworfen.",
  },
});

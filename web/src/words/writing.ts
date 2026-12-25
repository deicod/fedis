import { catalog } from "./catalog.ts";

export const writing = catalog({
  en: {
    from: "From",
    to: {
      public: "To everyone",
      unlisted: "To everyone, quietly",
      private: "To followers",
    },
    choose: "Choose who can read this",
    audience: "Who can read this",
    names: {
      public: "Public",
      unlisted: "Quiet public",
      private: "Followers",
    },
    readers: {
      public: "Everyone can read it. It appears in public lists.",
      unlisted: "Everyone can read it. It stays out of public lists.",
      private: "Only your followers can read it.",
    },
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
    posting: "Posting…",
    posted: {
      public: "Posted publicly.",
      unlisted: "Posted quietly.",
      private: "Posted to followers.",
      direct: "Sent.",
    },
    left: (count: number) =>
      count === 1 ? "1 character left" : `${count} characters left`,
    over: (count: number) =>
      count === 1 ? "1 character too many" : `${count} characters too many`,
    fewer: (count: number) => `Fewer than ${count} characters left`,
    noText: "Write something first.",
    noWarning: "Say what readers should know, or remove the warning.",
    noAudience: "Choose who can read this first.",
    tooLong: (count: number) =>
      `This is too long by ${count === 1 ? "1 character" : `${count} characters`}.`,
    unsure:
      "Fedis hasn't confirmed this post. Try again. It won't appear twice.",
    earlier:
      "Fedis has already published a version of this. Compare it before you post again.",
    showEarlier: "Show the published post",
    discard: "Discard draft",
    discardText: "Your text will be gone for good.",
    keep: "Keep writing",
    replace: "Replace your draft?",
    replaceText:
      "You have an unsent text here. The shared text would take its place.",
    useShared: "Replace draft",
    keepDraft: "Keep draft",
  },
  de: {
    from: "Von",
    to: {
      public: "An alle",
      unlisted: "Still an alle",
      private: "An Follower",
    },
    choose: "Wähl, wer das lesen kann",
    audience: "Wer das lesen kann",
    names: {
      public: "Öffentlich",
      unlisted: "Öffentlich (still)",
      private: "Follower",
    },
    readers: {
      public: "Alle können ihn lesen. Er erscheint in öffentlichen Listen.",
      unlisted:
        "Alle können ihn lesen. Er erscheint nicht in öffentlichen Listen.",
      private: "Nur deine Follower können ihn lesen.",
    },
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
    posting: "Wird gepostet …",
    posted: {
      public: "Öffentlich gepostet.",
      unlisted: "Still gepostet.",
      private: "An Follower gepostet.",
      direct: "Gesendet.",
    },
    left: (count: number) => `Noch ${count} Zeichen`,
    over: (count: number) => `${count} Zeichen zu viel`,
    fewer: (count: number) => `Weniger als ${count} Zeichen übrig`,
    noText: "Schreib zuerst etwas.",
    noWarning: "Sag, worum es geht, oder entfern die Warnung.",
    noAudience: "Wähl zuerst, wer das lesen kann.",
    tooLong: (count: number) => `Das ist um ${count} Zeichen zu lang.`,
    unsure:
      "Fedis hat diesen Beitrag nicht bestätigt. Versuch es noch einmal. Er erscheint nicht doppelt.",
    earlier:
      "Fedis hat davon schon eine Fassung veröffentlicht. Vergleich sie, bevor du noch einmal postest.",
    showEarlier: "Veröffentlichten Beitrag zeigen",
    discard: "Entwurf verwerfen",
    discardText: "Dein Text ist dann endgültig weg.",
    keep: "Weiterschreiben",
    replace: "Entwurf ersetzen?",
    replaceText:
      "Hier steht noch ein ungesendeter Text. Der geteilte Text würde ihn ersetzen.",
    useShared: "Entwurf ersetzen",
    keepDraft: "Entwurf behalten",
  },
});

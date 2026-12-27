import { catalog } from "./catalog.ts";

/** Following, muting and blocking. Names are whole handles without the first @. */
export const relating = catalog({
  en: {
    mutual: "You follow each other.",
    following: "You follow this person.",
    followed: "Follows you.",
    requested: "You asked to follow. There is no answer yet.",
    asks: "Wants to follow you.",
    alerted: "You get an alert about each new post.",
    muted: (until?: string) =>
      until
        ? `You muted this person until ${until}.`
        : "You muted this person.",
    blocked: "You blocked this person.",

    follow: "Follow",
    ask: "Ask to follow",
    unfollow: "Unfollow",
    withdraw: "Withdraw request",
    approve: "Approve",
    reject: "Reject",
    unmute: "Unmute",
    unblock: "Unblock",
    more: "More",
    /** The menu of a post says whom it is about. */
    menu: {
      follow: (name: string) => `Follow @${name}`,
      ask: (name: string) => `Ask to follow @${name}`,
      unfollow: (name: string) => `Unfollow @${name}`,
      withdraw: (name: string) => `Withdraw request to @${name}`,
      alert: "Alert me about new posts",
      quiet: "Stop alerts about new posts",
      mute: (name: string) => `Mute @${name}`,
      unmute: (name: string) => `Unmute @${name}`,
      remove: (name: string) => `Remove follower @${name}`,
      block: (name: string) => `Block @${name}`,
      unblock: (name: string) => `Unblock @${name}`,
      report: (name: string) => `Report @${name}`,
    },

    /** A request that was answered */
    approved: (name: string) =>
      `@${name} follows you now and can read your posts to followers.`,
    rejected: (name: string) => `Request rejected. @${name} can ask again.`,
    /** Withdrawn, replaced or answered by somebody else */
    closed: (name: string) => `This request from @${name} is no longer open.`,

    question: {
      unfollow: {
        title: (name: string) => `Unfollow @${name}?`,
        text: (name: string) =>
          `Their posts leave Home, and you lose access to their posts to followers. To follow again you have to ask @${name}.`,
        yes: "Unfollow",
      },
      remove: {
        title: (name: string) => `Remove follower @${name}?`,
        text: (name: string) =>
          `They no longer see your new posts in Home or read your posts to followers. You can't undo this. @${name} can follow you again.`,
        yes: "Remove follower",
      },
      block: {
        title: (name: string) => `Block @${name}?`,
        text: (name: string) =>
          `You no longer see each other's profiles and posts here. Follows end in both directions and don't return if you unblock @${name} later.`,
        yes: "Block",
      },
    },
    mute: {
      title: (name: string) => `Mute @${name}?`,
      text: (name: string) =>
        `Their posts leave Home, lists and public pages, and you get no alerts about them. You still find them on their profile. Follows stay as they are, and nobody tells @${name}.`,
      duration: "Duration",
      forever: "Until you unmute",
      yes: "Mute",
    },

    did: {
      follow: (name: string) =>
        `You follow @${name} now. New posts appear in Home.`,
      ask: (name: string) =>
        `Request sent. You follow @${name} as soon as it is approved.`,
      unfollow: (name: string) =>
        `You no longer follow @${name}. Their posts leave Home.`,
      withdraw: (name: string) => `Request to @${name} withdrawn.`,
      alert: (name: string) => `You get an alert when @${name} posts.`,
      quiet: (name: string) => `No more alerts when @${name} posts.`,
      mute: (name: string, until?: string) =>
        until
          ? `@${name} is muted until ${until}.`
          : `@${name} is muted until you unmute them.`,
      unmute: (name: string) => `@${name} is no longer muted.`,
      block: (name: string) =>
        `@${name} is blocked. Undo ends the block, but follows don't return.`,
      unblock: (name: string) =>
        `@${name} is no longer blocked. Earlier follows don't return.`,
      remove: (name: string) => `@${name} no longer follows you.`,
    },
  },
  de: {
    mutual: "Ihr folgt euch gegenseitig.",
    following: "Du folgst dieser Person.",
    followed: "Folgt dir.",
    requested: "Du möchtest folgen. Es gibt noch keine Antwort.",
    asks: "Möchte dir folgen.",
    alerted: "Du wirst über jeden neuen Beitrag benachrichtigt.",
    muted: (until?: string) =>
      until
        ? `Du hast diese Person bis ${until} stummgeschaltet.`
        : "Du hast diese Person stummgeschaltet.",
    blocked: "Du hast diese Person blockiert.",

    follow: "Folgen",
    ask: "Follow anfragen",
    unfollow: "Entfolgen",
    withdraw: "Anfrage zurückziehen",
    approve: "Annehmen",
    reject: "Ablehnen",
    unmute: "Nicht mehr stummschalten",
    unblock: "Nicht mehr blockieren",
    more: "Mehr",
    menu: {
      follow: (name: string) => `@${name} folgen`,
      ask: (name: string) => `Follow bei @${name} anfragen`,
      unfollow: (name: string) => `@${name} entfolgen`,
      withdraw: (name: string) => `Anfrage an @${name} zurückziehen`,
      alert: "Über neue Beiträge benachrichtigen",
      quiet: "Nicht mehr über neue Beiträge benachrichtigen",
      mute: (name: string) => `@${name} stummschalten`,
      unmute: (name: string) => `@${name} nicht mehr stummschalten`,
      remove: (name: string) => `@${name} als Follower entfernen`,
      block: (name: string) => `@${name} blockieren`,
      unblock: (name: string) => `@${name} nicht mehr blockieren`,
      report: (name: string) => `@${name} melden`,
    },

    approved: (name: string) =>
      `@${name} folgt dir jetzt und kann deine Beiträge an Follower lesen.`,
    rejected: (name: string) =>
      `Anfrage abgelehnt. @${name} kann erneut fragen.`,
    closed: (name: string) =>
      `Diese Anfrage von @${name} ist nicht mehr offen.`,

    question: {
      unfollow: {
        title: (name: string) => `@${name} entfolgen?`,
        text: (name: string) =>
          `Die Beiträge verschwinden vom Start, und Beiträge an Follower kannst du nicht mehr lesen. Um wieder zu folgen, musst du @${name} erneut fragen.`,
        yes: "Entfolgen",
      },
      remove: {
        title: (name: string) => `@${name} als Follower entfernen?`,
        text: (name: string) =>
          `Deine neuen Beiträge erscheinen dort nicht mehr auf dem Start, und deine Beiträge an Follower sind nicht mehr lesbar. Das lässt sich nicht rückgängig machen. @${name} kann dir erneut folgen.`,
        yes: "Follower entfernen",
      },
      block: {
        title: (name: string) => `@${name} blockieren?`,
        text: (name: string) =>
          `Ihr seht eure Profile und Beiträge hier nicht mehr. Follows enden in beide Richtungen und kommen nicht zurück, wenn du @${name} später nicht mehr blockierst.`,
        yes: "Blockieren",
      },
    },
    mute: {
      title: (name: string) => `@${name} stummschalten?`,
      text: (name: string) =>
        `Die Beiträge verschwinden vom Start, aus Listen und von öffentlichen Seiten, und du wirst nicht mehr über sie benachrichtigt. Im Profil findest du sie weiterhin. Follows bleiben, und @${name} erfährt nichts davon.`,
      duration: "Dauer",
      forever: "Bis du es aufhebst",
      yes: "Stummschalten",
    },

    did: {
      follow: (name: string) =>
        `Du folgst jetzt @${name}. Neue Beiträge erscheinen auf dem Start.`,
      ask: (name: string) =>
        `Anfrage gesendet. Du folgst @${name}, sobald sie angenommen ist.`,
      unfollow: (name: string) =>
        `Du folgst @${name} nicht mehr. Die Beiträge verschwinden vom Start.`,
      withdraw: (name: string) => `Anfrage an @${name} zurückgezogen.`,
      alert: (name: string) =>
        `Du wirst benachrichtigt, wenn @${name} etwas schreibt.`,
      quiet: (name: string) =>
        `Du wirst nicht mehr benachrichtigt, wenn @${name} etwas schreibt.`,
      mute: (name: string, until?: string) =>
        until
          ? `@${name} ist bis ${until} stummgeschaltet.`
          : `@${name} ist stummgeschaltet, bis du es aufhebst.`,
      unmute: (name: string) => `@${name} ist nicht mehr stummgeschaltet.`,
      block: (name: string) =>
        `@${name} ist blockiert. „Rückgängig“ hebt das auf, aber Follows kommen nicht zurück.`,
      unblock: (name: string) =>
        `@${name} ist nicht mehr blockiert. Frühere Follows kommen nicht zurück.`,
      remove: (name: string) => `@${name} folgt dir nicht mehr.`,
    },
  },
});

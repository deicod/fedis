import type { Connection } from "../api/connection.svelte.ts";
import type { Post, Status } from "../api/entities.ts";
import { isFailure } from "../api/failure.ts";
import { page, profilePosts } from "../api/reading.ts";
import type { Store } from "../api/store.ts";
import { type Letter, publish, type QuotePolicy } from "../api/writing.ts";
import { draftOf, keepDraft } from "../shell/drafts.ts";
import { spoken } from "./languages.ts";
import { blank } from "./length.ts";

/** From the narrowest to the widest. Private mentions follow in M12-05. */
export const AUDIENCES = ["private", "unlisted", "public"] as const;
export type Audience = (typeof AUDIENCES)[number];

/** What Fedis was asked to publish without a usable answer */
interface Sent {
  key: string;
  /** When this began, in milliseconds */
  since: number;
  letters: Letter[];
}

interface Kept {
  text: string;
  warning: string;
  warned: boolean;
  /** Undefined until somebody chooses, if the saved audience is not on offer */
  audience: Audience | undefined;
  language: string;
  sensitive: boolean;
  quotes: QuotePolicy;
  sent: Sent | undefined;
}

export interface Published {
  id: string;
  audience: Status["visibility"];
  /** Fedis already has a version of it, perhaps not this one. The text is still here. */
  earlier: boolean;
}

/** The clocks of the device and the server may differ by this much. */
const SKEW = 5 * 60_000;
/** Fedis remembers a key for an hour. */
const KEPT = 55 * 60_000;

/** The audiences this member may use. Fedis checks each post again. */
export function audiences({ session }: Connection): Audience[] {
  const acting = session?.profiles.find(
    ({ membership }) => membership === session.acting?.membership,
  );
  if (!acting) return [];
  const { role, permissions } = acting;
  const needs = {
    public: permissions.includes("publish_public"),
    unlisted: permissions.includes("publish_unlisted"),
    private: role !== "editor" && permissions.includes("read_followers_only"),
  };
  return AUDIENCES.filter((audience) => needs[audience]);
}

/** One unsent text per profile and tab. It outlives its page and a reload. */
export class Draft implements Kept {
  text = $state("");
  warning = $state("");
  warned = $state(false);
  audience = $state<Audience>();
  language = $state("");
  sensitive = $state(false);
  quotes = $state<QuotePolicy>("manual");
  sent = $state.raw<Sent>();
  sending = $state(false);
  readonly #api: Connection;
  readonly #store: Store;
  readonly #membership: string;

  constructor(api: Connection) {
    this.#api = api;
    this.#store = api.store;
    this.#membership = api.session!.acting!.membership;
    this.#fill(draftOf(this.#membership) as Partial<Kept> | undefined);
  }

  get empty(): boolean {
    return blank(this.text) && blank(this.warning);
  }

  /** Begin again with what this member has chosen for new posts. */
  clear(): void {
    this.#fill();
    this.save();
  }

  /** Never write after a sign-out, which forgets all texts. */
  save(): void {
    if (this.#api.store !== this.#store) return;
    const { text, warning, warned, audience, language, sensitive } = this;
    const { quotes, sent } = this;
    const kept: Kept = {
      ...{ text, warning, warned, audience, language, sensitive, quotes, sent },
    };
    keepDraft(this.#membership, this.empty ? undefined : kept);
  }

  /** What the button sends. A post for followers alone is not for quoting. */
  letter(audience: Audience): Letter {
    return {
      status: this.text,
      visibility: audience,
      spoiler_text: this.warned ? this.warning : "",
      sensitive: this.sensitive,
      language: this.language,
      quote_policy: audience === "private" ? "nobody" : this.quotes,
    };
  }

  /**
   * Publish this text at most once. The key stays until Fedis has answered. The
   * next attempt then leads to the same post.
   */
  async publish(audience: Audience): Promise<Published> {
    const api = this.#api;
    const letter = this.letter(audience);
    const before = this.sent;
    const { key, since, letters } = before ?? {
      key: crypto.randomUUID(),
      since: Date.now(),
      letters: [],
    };
    const sent: Sent = { key, since, letters: [...letters, letter] };
    this.sending = true;
    this.sent = sent;
    this.save();
    /** What becomes of the key, unless a shared text has replaced this one */
    const settle = (next: Sent | undefined) => {
      if (this.sent === sent) this.sent = next;
    };
    try {
      const forgotten = before && Date.now() - since > KEPT;
      const found = forgotten ? await this.#find(before) : undefined;
      const post = found ?? (await publish(api, key, letter));
      // A key leads to its own post. One that was found has to be the same.
      const earlier =
        !isLatest(post, letter, letters) ||
        (found !== undefined && likeness(found, letter) < SAME);
      if (!earlier && this.sent === sent) this.#fill();
      settle(undefined);
      return { id: post.id, audience: post.visibility, earlier };
    } catch (error) {
      // With these answers Fedis has not published this attempt.
      if (isFailure(error, "refused", "limited", "expired", "missing")) {
        settle(before);
      } else if (isFailure(error, "denied")) {
        // The key can also belong to a post that has been deleted since.
        settle(undefined);
      }
      throw error;
    } finally {
      this.sending = false;
      this.save();
    }
  }

  /** Look for the post among all that the profile has published since. */
  async #find({ since, letters }: Sent): Promise<Post | undefined> {
    const { store, session } = this.#api;
    let similar: Post | undefined;
    let next = await profilePosts(
      this.#api,
      session!.acting!.account.id,
      "replies",
    );
    for (;;) {
      const posts = next.ids.flatMap((id) => store.post(id) ?? []);
      const recent = posts.filter(
        ({ created_at }) => Date.parse(created_at) > since - SKEW,
      );
      for (const post of recent) {
        if (post.reblog) continue;
        const best = Math.max(...letters.map((one) => likeness(post, one)));
        if (best === SAME) return post;
        if (best > 0) similar ??= post;
      }
      if (!next.older || recent.length < posts.length) return similar;
      next = await page(this.#api, next.older);
    }
  }

  #fill(kept: Partial<Kept> = {}): void {
    const { source } = this.#api.session!.acting!.account;
    this.text = kept.text ?? "";
    this.warning = kept.warning ?? "";
    this.warned = kept.warned ?? false;
    // Fedis never widens an audience. Without the saved one somebody chooses.
    this.audience =
      "text" in kept
        ? kept.audience
        : AUDIENCES.find((audience) => audience === source.privacy);
    this.language = kept.language ?? source.language ?? spoken();
    this.sensitive = kept.sensitive ?? source.sensitive;
    this.quotes = kept.quotes ?? source.quote_policy ?? "manual";
    this.sent = kept.sent;
  }
}

const drafts = new WeakMap<Store, Draft>();

/** The draft of the acting profile. All pages share it. */
export function getDraft(api: Connection): Draft {
  let draft = drafts.get(api.store);
  if (!draft) drafts.set(api.store, (draft = new Draft(api)));
  return draft;
}

/**
 * Whether a post has the latest text rather than an earlier one. In doubt it
 * does not, because the changes would be lost.
 */
function isLatest(
  post: Status | Post,
  latest: Letter,
  letters: Letter[],
): boolean {
  const same = JSON.stringify(latest);
  const others = letters.filter((letter) => JSON.stringify(letter) !== same);
  const rank = likeness(post, latest);
  return (
    !others.length ||
    (rank > 0 && others.every((letter) => likeness(post, letter) < rank))
  );
}

const SAME = 2;

/**
 * Whether Fedis has made this post from the letter. 1 means that only the
 * parameters of links differ. Fedis removes some of them, which could be all.
 */
export function likeness(post: Status | Post, letter: Letter): number {
  if (
    // This client does not write any of these yet.
    post.in_reply_to_id ||
    post.in_reply_to_account_id ||
    post.quote ||
    post.poll ||
    post.media_attachments.length ||
    post.visibility !== letter.visibility ||
    post.spoiler_text !== letter.spoiler_text ||
    post.sensitive !== letter.sensitive ||
    post.language !== letter.language
  ) {
    return 0;
  }
  const status = letter.status.replace(/\r\n?/g, "\n");
  if (source(post).test(status)) return SAME;
  return source(post, true).test(status) ? 1 : 0;
}

/**
 * Which texts Fedis turns into this post. It marks whatever it has linked, and
 * everything else stands there as written. `loose` accepts further parameters
 * in links and names that the post does not explain any more.
 */
function source(
  { content, mentions, uri }: Status | Post,
  loose = false,
): RegExp {
  const home = URL.parse(uri)?.host ?? "";
  // Links and the text between them take turns.
  const parts = content.split(/(<a [^>]*>.*?<\/a>)/s).map((part, index) => {
    const text = plain(part);
    if (index % 2 === 0) return exactly(text);
    // Fedis writes both signs before a hashtag in one way.
    if (part.includes('class="mention hashtag"')) {
      return `[#＃]${exactly(text.slice(1))}`;
    }
    const [, href = ""] = /href="([^"]*)"/.exec(part) ?? [];
    if (!part.includes('class="u-url mention"')) {
      if (!loose) return exactly(text);
      const [, address = "", rest = ""] = /^([^?#]*)[^#]*(.*)$/s.exec(text)!;
      return `${exactly(address)}(?:\\?\\S*?)?${exactly(rest)}`;
    }
    const acct = mentions.find(({ url }) => url === plain(href))?.acct;
    if (!acct) return loose ? `${anyCase(text)}(?:@[\\w.-]+)?` : "(?!)";
    // Only people of this server can be named without it.
    return acct.includes("@")
      ? anyCase(`@${acct}`)
      : `${anyCase(`@${acct}`)}(?:${anyCase(`@${home}`)})?`;
  });
  return new RegExp(`^${parts.join("")}$`);
}

const exactly = (text: string) => text.replace(/[\\^$.*+?()[\]{}|/-]/g, "\\$&");

const anyCase = (name: string) =>
  exactly(name).replace(
    /[a-z]/gi,
    (letter) => `[${letter.toLowerCase()}${letter.toUpperCase()}]`,
  );

const ENTITIES: Record<string, string> = {
  "&amp;": "&",
  "&lt;": "<",
  "&gt;": ">",
  "&quot;": '"',
  "&#39;": "'",
};

/** The text in the HTML of Fedis. The result is only compared and never shown. */
const plain = (html: string) =>
  html
    .replace(/<br>/g, "\n")
    .replace(/<[^>]*>/g, "")
    .replace(/&(?:amp|lt|gt|quot|#39);/g, (entity) => ENTITIES[entity]!);

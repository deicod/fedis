import type { Connection } from "../api/connection.svelte.ts";
import type { Post, Status } from "../api/entities.ts";
import { isFailure } from "../api/failure.ts";
import { profilePosts } from "../api/reading.ts";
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
  /** Fedis had already published an earlier version. The changes are still here. */
  earlier: boolean;
}

/** The clocks of the device and the server may differ by this much. */
const SKEW = 5 * 60_000;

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
   * Publish this text at most once. The key stays until Fedis has answered,
   * and whatever it may have published without an answer is looked up first.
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
    this.sending = true;
    this.sent = { key, since, letters: [...letters, letter] };
    this.save();
    try {
      const post =
        (before && (await this.#find(before))) ??
        (await publish(api, key, letter));
      const earlier = !isLatest(post, letter, letters);
      if (earlier) this.sent = undefined;
      else this.#fill();
      return { id: post.id, audience: post.visibility, earlier };
    } catch (error) {
      // With these answers Fedis has not published this attempt.
      if (isFailure(error, "refused", "limited", "expired", "missing")) {
        this.sent = before;
      } else if (isFailure(error, "denied")) {
        // The key can also belong to a post that has been deleted since.
        this.sent = undefined;
      }
      throw error;
    } finally {
      this.sending = false;
      this.save();
    }
  }

  /** Fedis forgets a key after an hour. The profile shows what became of it. */
  async #find({ since, letters }: Sent): Promise<Post | undefined> {
    const { store, session } = this.#api;
    const { ids } = await profilePosts(
      this.#api,
      session!.acting!.account.id,
      "replies",
    );
    return ids
      .map((id) => store.post(id))
      .find(
        (post) =>
          post &&
          !post.reblog &&
          Date.parse(post.created_at) > since - SKEW &&
          letters.some((letter) => matches(post, letter)),
      );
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
  return (
    !others.length ||
    (matches(post, latest) && !others.some((letter) => matches(post, letter)))
  );
}

/** Whether Fedis has made this post from the letter, as far as one can see */
export function matches(post: Status | Post, letter: Letter): boolean {
  return (
    post.visibility === letter.visibility &&
    post.spoiler_text === letter.spoiler_text &&
    post.sensitive === letter.sensitive &&
    post.language === letter.language &&
    rough(plain(post.content)) === rough(letter.status)
  );
}

const ENTITIES: Record<string, string> = {
  "&amp;": "&",
  "&lt;": "<",
  "&gt;": ">",
  "&quot;": '"',
  "&#39;": "'",
};

/** The text of a local post. The result is only compared and never shown. */
const plain = (html: string) =>
  html
    .replace(/<br>/g, "\n")
    .replace(/<[^>]*>/g, "")
    .replace(/&(?:amp|lt|gt|quot|#39);/g, (entity) => ENTITIES[entity]!);

/** Fedis removes tracking from links and can add a server to a name. */
const rough = (text: string) =>
  text
    .replace(/\r\n?/g, "\n")
    .replace(/https?:\/\/\S+/gi, "…")
    .replace(/@([\w.-]+)(?:@[\w.-]+)?/g, (_, name: string) =>
      name.toLowerCase().replace(/[.-]+$/, ""),
    );

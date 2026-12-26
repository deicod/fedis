import type { Connection } from "../api/connection.svelte.ts";
import type {
  Account,
  Attachment,
  Credentials,
  Post,
  Status,
} from "../api/entities.ts";
import { Failure, isFailure } from "../api/failure.ts";
import {
  page,
  post as load,
  profilePosts,
  type Source,
  source as original,
} from "../api/reading.ts";
import type { Store } from "../api/store.ts";
import {
  type Audience,
  audiences,
  AUDIENCES,
  type Letter,
  publish,
  type QuotePolicy,
  revise,
} from "../api/writing.ts";
import { draftOf, keepDraft, type Writer } from "../shell/drafts.ts";
import { Files, type KeptFile } from "./files.svelte.ts";
import { spoken } from "./languages.ts";
import { blank } from "./length.ts";
import { namesIn, sameName } from "./names.ts";
import {
  isBegun,
  newQuestion,
  posed,
  type Question,
  samePoll,
} from "./question.ts";
import {
  arrived,
  changes,
  differ,
  type Edited,
  losesVotes,
  type Version,
  versionOf,
} from "./version.ts";

/** Whether more people can read the first than the second */
export const isWider = (one: Audience, other: Audience) =>
  AUDIENCES.indexOf(one) > AUDIENCES.indexOf(other);

/** Whether only chosen people or followers can read it */
export const isClosed = (audience: Audience | undefined) =>
  audience === "direct" || audience === "private";

export type Person = Pick<Account, "id" | "acct">;

/** The post that this one answers */
interface Answered {
  id: string;
  /** Its author */
  acct: string;
  audience: Audience;
  warning: string;
}

/** The post that this one quotes */
interface Quoted extends Omit<Answered, "warning"> {
  /** Whether its author decides first */
  decides: boolean;
}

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
  reply: Answered | undefined;
  quoted: Quoted | undefined;
  /** The published post that this one changes. Its audience stays. */
  edits: Edited | undefined;
  /** Who can read it next to followers or alone. Names in the text do not. */
  recipients: Person[];
  files: KeptFile[];
  /** Whether the post has a poll. A post with files cannot have one. */
  asked: boolean;
  question: Question;
  sent: Sent | undefined;
  writer: Writer;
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

/** One unsent text per profile and tab. It outlives its page and a reload. */
export class Draft implements Omit<Kept, "files" | "writer"> {
  text = $state("");
  warning = $state("");
  warned = $state(false);
  audience = $state<Audience>();
  language = $state("");
  sensitive = $state(false);
  quotes = $state<QuotePolicy>("manual");
  reply = $state.raw<Answered>();
  quoted = $state.raw<Quoted>();
  edits = $state.raw<Edited>();
  recipients = $state.raw<Person[]>([]);
  asked = $state(false);
  question = $state(newQuestion());
  sent = $state.raw<Sent>();
  sending = $state(false);
  readonly files: Files;
  readonly #api: Connection;
  readonly #store: Store;
  readonly #membership: string;
  /** This server, which names of its own people can leave out */
  readonly #home: string;
  /** How this member usually writes, as the draft has begun */
  #usual: Credentials["source"] | undefined;

  constructor(api: Connection) {
    const { membership, account } = api.session!.acting!;
    this.#api = api;
    this.#store = api.store;
    this.#membership = membership;
    this.#home = new URL(account.uri).host;
    this.files = new Files(
      api,
      () => this.save(),
      () => this.asked,
    );
    this.#fill(draftOf(this.#membership) as Partial<Kept> | undefined);
  }

  /**
   * The audiences on offer. Whoever decides about a quote, or their server, has
   * to be able to read it. An edit never changes the audience.
   */
  get offered(): Audience[] {
    const { quoted, edits, audience } = this;
    if (edits) return audience ? [audience] : [];
    const checked = quoted && (quoted.decides || quoted.acct.includes("@"));
    return audiences(this.#api).filter((one) => !checked || !isClosed(one));
  }

  /** What an edit would make of its post */
  get version(): Version {
    const { text, warned, warning, sensitive, language } = this;
    return {
      ...{ text, sensitive, language },
      edited_at: this.edits?.opened.edited_at ?? null,
      warning: warned ? warning : "",
      files: this.files.list.map(({ id, description }) => ({
        ...{ id, description },
      })),
      poll: this.asked ? this.question : undefined,
    };
  }

  /** Whether an edit deletes the votes so far */
  get losesVotes(): boolean {
    return !!this.edits && losesVotes(this.edits.opened, this.version);
  }

  /** Whether an edit changes the poll. Otherwise nothing about it is checked. */
  get asksAnew(): boolean {
    const { edits, version } = this;
    return !edits || "poll" in changes(edits.opened, version);
  }

  /** Whether nobody has added anything. A reply begins with some names. */
  get empty(): boolean {
    const { text, warning, reply, files, asked, question, edits } = this;
    if (edits) {
      return (
        !edits.sent && !files.adding && !differ(edits.opened, this.version)
      );
    }
    return (
      this.unwritten(text) &&
      (blank(warning) || warning === reply?.warning) &&
      !files.list.length &&
      !(asked && isBegun(question))
    );
  }

  /** Whether nobody has added anything and a new draft would differ from it */
  get outdated(): boolean {
    const { source } = this.#api.session!.acting!.account;
    return (
      this.empty &&
      (["privacy", "language", "quote_policy"] as const).some(
        (name) => source[name] !== this.#usual?.[name],
      )
    );
  }

  /** Whether a text holds nothing but the names a reply begins with */
  unwritten(text: string): boolean {
    const names = this.reply ? this.recipients.map(nameOf) : [];
    return text
      .split(/\p{White_Space}/u)
      .every((word) => !word || names.includes(word));
  }

  /**
   * Answer a post in place of what is here. This starts no wider than the post.
   * The followers of others are other people. `followed` says whether the post
   * came to a follower. Otherwise its author has chosen its readers.
   */
  answer(post: Post, followed: boolean): void {
    this.#fill();
    const { account: me } = this.#api.session!.acting!;
    const { id, acct } = this.#store.account(post.account)!;
    const others = post.mentions.filter((one) => one.id !== id);
    this.recipients = [{ id, acct }, ...others]
      .filter((one) => one.id !== me.id)
      .map(({ id, acct }) => ({ id, acct }));
    const own = id === me.id;
    const audience =
      post.visibility === "private" && !own && !followed
        ? "direct"
        : post.visibility;
    this.reply = {
      ...{ id: post.id, acct, audience, warning: post.spoiler_text },
    };
    if (this.audience && isWider(this.audience, audience)) {
      this.audience = audience;
    }
    this.warned = !blank(post.spoiler_text);
    this.warning = post.spoiler_text;
    if (this.audience !== "direct") this.#name();
  }

  /** Quote a post in place of what is here. This starts no wider than the post. */
  quote(post: Post): void {
    this.#fill();
    const { acct } = this.#store.account(post.account)!;
    const { id, visibility: audience, quote_approval } = post;
    const decides = quote_approval.current_user !== "automatic";
    this.quoted = { id, acct, audience, decides };
    if (this.audience && isWider(this.audience, audience)) {
      this.audience = audience;
    }
  }

  /** Change a published post in place of what is here. */
  edit(post: Post, source: Source): void {
    this.#fill();
    const { account: me } = this.#api.session!.acting!;
    const opened = versionOf(post, source);
    this.text = opened.text;
    this.warning = opened.warning;
    this.warned = !blank(opened.warning);
    this.sensitive = opened.sensitive;
    this.language = opened.language;
    this.audience = post.visibility;
    this.recipients = post.mentions
      .filter((one) => one.id !== me.id)
      .map(({ id, acct }) => ({ id, acct }));
    this.asked = !!opened.poll;
    if (opened.poll) this.question = { ...opened.poll };
    this.files.open(post.media_attachments);
    this.edits = { id: post.id, opened };
  }

  /**
   * Go on without the post that this one answers, quotes or edits. The files of
   * a post that is gone went with it.
   */
  detach(): void {
    const { edits, question } = this;
    this.reply = this.quoted = this.edits = undefined;
    if (edits) {
      this.files.renew(edits.opened.files.flatMap(({ id }) => id ?? []));
      this.language ||= newLanguage(this.#api);
      const { duration } = newQuestion();
      this.question = {
        ...{ ...question, duration: question.duration || duration },
        ends: undefined,
      };
    }
    this.save();
  }

  /**
   * Choose who can read this. Only a private mention alerts its recipients by
   * itself. Everywhere else the text has to name them.
   */
  address(audience: Audience): void {
    if (this.audience === "direct" && audience !== "direct") this.#name();
    this.audience = audience;
  }

  /** Name every recipient in the text who is missing there. */
  #name(): void {
    const named = namesIn(this.text, this.#home);
    const missing = this.recipients.filter(
      ({ acct }) => !named.includes(acct.toLowerCase()),
    );
    this.text = [...missing.map(nameOf), this.text].join(" ");
  }

  /** The people whom the text names without adding them. None is asked for. */
  others(text: string): string[] {
    const { acct } = this.#api.session!.acting!.account;
    const known = [acct, ...this.recipients.map(({ acct }) => acct)];
    return namesIn(text, this.#home).filter(
      (name) => !known.some((one) => sameName(one, name)),
    );
  }

  /** Add a poll or take it away. A post with files gets none. */
  ask(): void {
    this.asked = !this.asked && !this.files.any;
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
    const { quotes, reply, quoted, recipients, asked, question, sent } = this;
    const { edits } = this;
    const { kept: files } = this.files;
    const { profiles, acting } = this.#api.session!;
    const writer = {
      profile: acting!.account.acct,
      memberships: profiles.map(({ membership }) => membership),
    };
    const kept: Kept = {
      ...{ text, warning, warned, audience, language, sensitive },
      ...{ quotes, reply, quoted, recipients, files, asked, question, sent },
      ...{ edits, writer },
    };
    keepDraft(this.#membership, this.empty ? undefined : kept);
  }

  /** What the button sends. Nobody quotes a post that not everybody can read. */
  letter(audience: Audience): Letter {
    const { reply, quoted, recipients } = this;
    const closed = isClosed(audience);
    const files = this.files.list.map(({ id, description }) => ({
      ...{ id: id!, description },
    }));
    return {
      status: this.text,
      visibility: audience,
      spoiler_text: this.warned ? this.warning : "",
      sensitive: this.sensitive,
      language: this.language,
      quote_policy: closed ? "nobody" : this.quotes,
      ...(reply && { in_reply_to_id: reply.id }),
      ...(quoted && { quoted_status_id: quoted.id }),
      ...(closed &&
        recipients.length && { recipient_ids: recipients.map(({ id }) => id) }),
      ...(files.length && {
        media_ids: files.map(({ id }) => id),
        media_attributes: files,
      }),
      ...(this.asked && { poll: posed(this.question) }),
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
      if (this.sent === sent) {
        // The published version keeps its files.
        if (earlier) {
          this.files.renew(post.media_attachments.map(({ id }) => id));
        } else this.#fill({}, true);
      }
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
      if (isFailure(error, "refused", "denied")) void this.files.check();
      throw error;
    } finally {
      this.sending = false;
      this.save();
    }
  }

  /**
   * Save what has changed since the post was opened. False if somebody else has
   * changed it since. `known` is the last version that this member could see
   * here, so saving again goes on.
   */
  async revise(known: string | null | undefined): Promise<boolean> {
    const api = this.#api;
    const next = $state.snapshot(this.version) as Version;
    let edits = this.edits!;
    /** Keep what is known about the post, unless another draft is here by now. */
    const keep = (more: Partial<Edited>) => {
      const mine = this.edits === edits;
      edits = { ...edits, ...more };
      if (mine) this.edits = edits;
      this.save();
      return mine;
    };
    const { id } = edits;
    this.sending = true;
    try {
      await load(api, id);
      const post = this.#store.post(id);
      if (!post) throw new Failure("missing");
      const { edited_at } = post;
      const { opened, sent } = edits;
      if (edited_at !== opened.edited_at) {
        const saved = sent && arrived(edits, post, await original(api, id));
        if (saved) {
          // From here on only what has changed since then is new.
          const mine = keep({ opened: saved, sent: undefined });
          if (mine) this.files.settle();
        } else if (sent || edited_at !== known) {
          keep({ sent: undefined });
          return false;
        } else keep({ opened: { ...opened, edited_at } });
      }
      const body = changes(edits.opened, next);
      if (Object.keys(body).length) {
        keep({ sent: next });
        try {
          await revise(api, id, body);
        } catch (error) {
          // With these answers Fedis has changed nothing.
          if (
            isFailure(
              error,
              ...([
                "refused",
                "denied",
                "limited",
                "expired",
                "missing",
              ] as const),
            )
          ) {
            const mine = keep({ sent: undefined });
            if (mine && isFailure(error, "refused", "denied")) {
              void this.files.check();
            }
          }
          throw error;
        }
      }
      if (this.edits === edits) this.#fill({}, true);
      return true;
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

  /** Replace everything. A post that is or could be out keeps its files. */
  #fill(kept: Partial<Kept> = {}, published = this.sending): void {
    const { source } = this.#api.session!.acting!.account;
    this.#usual = source;
    this.files.clear(published);
    this.text = kept.text ?? "";
    this.warning = kept.warning ?? "";
    this.warned = kept.warned ?? false;
    // Fedis never widens an audience. Without the saved one somebody chooses.
    this.audience =
      "text" in kept
        ? kept.audience
        : AUDIENCES.find((audience) => audience === source.privacy);
    this.language = kept.language ?? newLanguage(this.#api);
    this.sensitive = kept.sensitive ?? source.sensitive;
    this.quotes = kept.quotes ?? source.quote_policy ?? "manual";
    this.reply = kept.reply;
    this.quoted = kept.quoted;
    this.edits = kept.edits;
    this.recipients = kept.recipients ?? [];
    this.asked = kept.asked ?? false;
    this.question = kept.question ?? newQuestion();
    this.sent = kept.sent;
    this.files.restore(
      kept.files ?? [],
      (kept.sent ?? kept.edits?.sent) !== undefined,
    );
  }
}

const drafts = new WeakMap<Store, Draft>();

const nameOf = ({ acct }: Person) => `@${acct}`;

/** The language of a new post */
const newLanguage = ({ session }: Connection) =>
  session!.acting!.account.source.language ?? spoken();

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
 * Whether Fedis has made this post from the letter. 1 means that it could be.
 * Fedis removes some parameters of links, and they could be all that differs.
 * A post also stops naming its parent or a recipient who is gone. It names the
 * post that it quotes only after an approval. A poll that has ended does not say
 * whether its votes were hidden.
 */
export function likeness(post: Status | Post, letter: Letter): number {
  const { in_reply_to_id: parent = null, recipient_ids = [] } = letter;
  const { quoted_status_id } = letter;
  const target = post.quote?.quoted_status ?? undefined;
  const quoted = typeof target === "object" ? target.id : target;
  const author =
    typeof post.account === "string" ? post.account : post.account.id;
  // The recipients of a private mention see each other.
  const seen =
    letter.visibility === "direct" ? post.mentions.map(({ id }) => id) : [];
  if (
    (post.in_reply_to_id ?? parent) !== parent ||
    seen.some((id) => id !== author && !recipient_ids.includes(id)) ||
    !post.quote !== !quoted_status_id ||
    (quoted && quoted !== quoted_status_id) ||
    !samePoll(post, letter.poll) ||
    !sameFiles(post.media_attachments, letter.media_attributes) ||
    post.visibility !== letter.visibility ||
    post.spoiler_text !== letter.spoiler_text ||
    post.sensitive !== letter.sensitive ||
    post.language !== letter.language
  ) {
    return 0;
  }
  const status = letter.status.replace(/\r\n?/g, "\n");
  const whole =
    post.in_reply_to_id === parent &&
    quoted === quoted_status_id &&
    !post.poll?.expired &&
    (letter.visibility !== "direct" ||
      recipient_ids.every((id) => seen.includes(id)));
  if (whole && source(post).test(status)) return SAME;
  return source(post, true).test(status) ? 1 : 0;
}

/** Whether both have the same files in the same order with the same words */
const sameFiles = (
  files: Attachment[],
  sent: NonNullable<Letter["media_attributes"]> = [],
) =>
  files.length === sent.length &&
  files.every(
    ({ id, description }, at) =>
      id === sent[at]!.id && (description ?? "") === sent[at]!.description,
  );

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

import type { Connection, Options } from "../api/connection.svelte.ts";
import type { Credentials, ProfileLimits, Status } from "../api/entities.ts";
import { isFailure } from "../api/failure.ts";
import {
  type Appearance,
  choose,
  credentials,
  present,
  unveil,
} from "../api/profile.ts";
import type { QuotePolicy } from "../api/writing.ts";
import { blank, scalars } from "../write/length.ts";

export interface Pair {
  name: string;
  value: string;
}

/** An address, a new file or, without an image, nothing */
export type Picture = string | Blob;
export type Slot = "avatar" | "header";

/** Everything that somebody can change here */
export interface Values extends Record<Slot, Picture> {
  name: string;
  note: string;
  /** Rows without any text count as absent. */
  fields: Pair[];
  locked: boolean;
  discoverable: boolean;
  indexable: boolean;
  privacy: Status["visibility"];
  /** Empty for the one of the browser */
  language: string;
  quotes: QuotePolicy;
  order: Credentials["source"]["home_order"];
}
export type Key = keyof Values;

/** What is saved together */
export const SECTIONS = {
  profile: ["name", "note", "fields", "avatar", "header"],
  reach: ["locked", "discoverable", "indexable"],
  posts: ["privacy", "language", "quotes"],
  home: ["order"],
} as const satisfies Record<string, Key[]>;
export type Section = keyof typeof SECTIONS;
export type Shown = (typeof SECTIONS.profile)[number];

/** The profile and habits of a member with what is not saved yet */
export class Editor {
  /** As Fedis has told it last */
  #saved = $state.raw<Values>();
  /** Changed here, but not confirmed yet */
  #mine = $state.raw<Partial<Values>>({});
  /** What stood there when somebody began to change it or has last read about it */
  #seen: Partial<Values> = {};
  /**
   * What somebody else has changed as well since this page has seen it. Two people
   * who change a rule agree, because it is on or off.
   */
  newer = $state.raw<Shown[]>([]);
  busy = $state<Section>();
  /** Images that Fedis may have received without a word */
  #lost: Partial<Values> = {};
  readonly #api: Connection;

  constructor(api: Connection) {
    this.#api = api;
  }

  async load(options: Options): Promise<void> {
    this.#learn(await credentials(this.#api, options));
  }

  get loaded(): boolean {
    return this.#saved !== undefined;
  }

  get<K extends Key>(key: K): Values[K] {
    return this.#mine[key] ?? this.#saved![key];
  }

  set<K extends Key>(key: K, value: Values[K]): void {
    if (this.#mine[key] === undefined) this.#seen[key] = this.#saved![key];
    // A request on its way can still replace what stood there.
    this.#mine =
      value === this.#seen[key] && !this.busy
        ? without(this.#mine, [key])
        : { ...this.#mine, [key]: value };
  }

  /** What a section still has to save */
  changed<S extends Section>(section: S): (typeof SECTIONS)[S][number][] {
    const keys: readonly (typeof SECTIONS)[S][number][] = SECTIONS[section];
    return keys.filter(
      (key) =>
        this.#mine[key] !== undefined &&
        !same(this.#mine[key], this.#saved![key]),
    );
  }

  /** Give up what is not saved, and tell what it was. */
  drop(keys: Shown[]): Partial<Values> {
    const given = this.#mine;
    this.#mine = without(given, keys);
    this.newer = this.newer.filter((key) => !keys.includes(key));
    return pick(given, keys);
  }

  restore(values: Partial<Values>): void {
    for (const key of Object.keys(values) as Key[]) {
      this.set(key, values[key]!);
    }
  }

  /**
   * Send only what somebody has changed here, so that everything else stays as
   * others have left it. If they have changed the same part of the profile,
   * `newer` names it and nothing is sent. Whoever saves again has seen that.
   * True once all is saved.
   */
  async save(section: Section): Promise<boolean> {
    this.busy = section;
    if (section === "profile") this.newer = [];
    try {
      this.#learn(await credentials(this.#api, {}));
      if (section !== "profile") {
        const keys = this.changed(section);
        if (keys.length) await this.#choose(keys);
        return true;
      }
      const keys = this.changed(section);
      this.newer = keys.filter(
        (key) =>
          !same(this.#saved![key], this.#seen[key]) &&
          // Its answer got lost, so this is probably the own image.
          this.#lost[key] !== this.#mine[key],
      );
      Object.assign(this.#seen, pick(this.#saved!, this.newer));
      if (this.newer.length) return false;
      const removed = keys.filter(isSlot).filter((key) => !this.#mine[key]);
      await this.#present(
        keys.filter((key) => this.#mine[key] || !isSlot(key)),
      );
      for (const slot of removed) {
        this.#settle({ [slot]: "" }, await unveil(this.#api, slot));
      }
      return true;
    } finally {
      this.busy = undefined;
    }
  }

  async #choose(keys: Key[]): Promise<void> {
    const sent = pick(this.#mine, keys);
    const { locked, discoverable, indexable } = sent;
    const { privacy, language, quotes, order } = sent;
    const source = {
      ...(privacy && { privacy }),
      ...(language !== undefined && { language: language || null }),
      // Without a choice the member decides about each quote.
      ...(quotes && { quote_policy: quotes === "manual" ? null : quotes }),
      ...(order && { home_order: order }),
    };
    const answer = await choose(this.#api, {
      ...(locked !== undefined && { locked }),
      ...(discoverable !== undefined && { discoverable }),
      ...(indexable !== undefined && { indexable }),
      ...(Object.keys(source).length && { source }),
    });
    this.#settle(sent, answer);
  }

  async #present(keys: Key[]): Promise<void> {
    if (!keys.length) return;
    const sent = pick(this.#mine, keys);
    const { fields, avatar, header } = sent;
    try {
      const answer = await present(this.#api, {
        ...(sent as Appearance),
        ...(fields && { fields: written(fields) }),
      });
      this.#settle(sent, answer);
    } catch (error) {
      if (isFailure(error, "unreachable")) {
        this.#lost = pick(
          { avatar, header } as Partial<Values>,
          keys.filter(isSlot),
        );
      }
      throw error;
    }
  }

  /** Whatever has changed since it was sent still waits. */
  #settle(sent: Partial<Values>, answer: Credentials): void {
    const keys = Object.keys(sent) as Key[];
    this.#mine = without(
      this.#mine,
      keys.filter((key) => this.#mine[key] === sent[key]),
    );
    this.#learn(answer, keys);
  }

  /**
   * What somebody has typed and taken back follows the others again. The own
   * values that Fedis has just saved are what stands there now.
   */
  #learn(account: Credentials, own: Key[] = []): void {
    this.#saved = valuesOf(account);
    Object.assign(this.#seen, pick(this.#saved, own));
    this.#mine = without(
      this.#mine,
      (Object.keys(this.#mine) as Key[]).filter((key) =>
        [this.#seen, this.#saved!].some((one) =>
          same(this.#mine[key], one[key]),
        ),
      ),
    );
  }
}

function valuesOf(account: Credentials): Values {
  const { source } = account;
  return {
    name: account.display_name,
    // Text fields know only one kind of line break.
    note: source.note.replace(/\r\n?/g, "\n"),
    fields: source.fields.map(({ name, value }) => ({ name, value })),
    avatar: account.avatar_static,
    header: account.header_static,
    locked: account.locked,
    discoverable: account.discoverable,
    indexable: source.indexable,
    privacy: source.privacy,
    language: source.language ?? "",
    quotes: source.quote_policy ?? "manual",
    order: source.home_order,
  };
}

/** The rows that somebody has filled */
export const written = (fields: Pair[]) =>
  fields.filter(({ name, value }) => !blank(name) || !blank(value));

function same(a: unknown, b: unknown): boolean {
  if (!Array.isArray(a) || !Array.isArray(b)) return a === b;
  return (
    JSON.stringify(written(a as Pair[])) ===
    JSON.stringify(written(b as Pair[]))
  );
}

const isSlot = (key: Key): key is Slot => key === "avatar" || key === "header";

const pick = (values: Partial<Values>, keys: Key[]): Partial<Values> =>
  Object.fromEntries(keys.map((key) => [key, values[key]]));

const without = (values: Partial<Values>, keys: Key[]): Partial<Values> =>
  Object.fromEntries(
    Object.entries(values).filter(([key]) => !keys.includes(key as Key)),
  );

/** Why Fedis would refuse a text: too long by so many characters or without a name */
export type Flaw = number | "unnamed";

/** The flaws by the place of their text, such as `note` or `value2` */
export function flaws(
  { name, note, fields }: Pick<Values, "name" | "note" | "fields">,
  limits: ProfileLimits | undefined,
): Record<string, Flaw> {
  const found: Record<string, Flaw> = {};
  const check = (place: string, text: string, limit = Infinity) => {
    const over = scalars(text) - limit;
    if (over > 0) found[place] = over;
  };
  check("name", name, limits?.max_display_name_length);
  check("note", note, limits?.max_note_length);
  fields.forEach(({ name, value }, at) => {
    check(`name${at}`, name, limits?.profile_field_name_limit);
    check(`value${at}`, value, limits?.profile_field_value_limit);
    if (blank(name) && !blank(value)) found[`name${at}`] = "unnamed";
  });
  return found;
}

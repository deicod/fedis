import type { Options } from "../api/connection.svelte.ts";
import { isFailure } from "../api/failure.ts";
import * as api from "../api/staff.ts";
import { scalars } from "../write/length.ts";

/** What visitors read. The switch for sign-up is changed by itself. */
export type Texts = Omit<api.Settings, "registrations">;
export type Key = keyof Texts;

/** The limits of Fedis in characters, see docs/staff-workspace.md#instance-settings */
export const LIMITS = {
  title: 100,
  description: 200,
  extended_description: 20_000,
  privacy_policy: 20_000,
  contact_email: 254,
} as const;
export const LONGEST_RULE = 1000;
export const MOST_RULES = 50;
export const MOST_LANGUAGES = 10;

/** A rule with a text that is not saved yet */
interface Draft {
  text: string;
  /** What the person has read before writing */
  revision: number;
  /** A colleague has changed the rule since. */
  newer?: boolean;
}

export interface Row extends api.Rule {
  draft?: Draft;
  /** A colleague has retired it, but the draft is still here. */
  gone?: boolean;
}

/** The settings and rules of the instance with what is not saved yet */
export class Instance {
  /** As Fedis has told it last */
  page = $state.raw<api.Page>();
  #rules = $state.raw<api.Rule[]>([]);
  #mine = $state.raw<Partial<Texts>>({});
  /** What stood there when somebody began to change it or has last read about it */
  #seen: Partial<Texts> = {};
  /** What a colleague has changed as well since this page has seen it */
  newer = $state.raw<Key[]>([]);
  #drafts = $state.raw<Record<string, Draft>>({});
  /** What Fedis may have received without a word */
  #lost: Partial<Texts> = {};
  /** New rules with those that were there before */
  #lostRules: { text: string; known: string[] }[] = [];
  #lostWords: Record<string, string> = {};
  busy = $state(false);
  readonly #desk: api.Desk;

  constructor(desk: api.Desk) {
    this.#desk = desk;
  }

  /** Only a `quiet` one does without another login and then gives up. */
  load(options: Options & { quiet?: boolean }): Promise<void> {
    const { signal } = options;
    return this.#desk.run(async (bearer) => {
      const [page, rules] = await Promise.all([
        api.settings(bearer, { signal }),
        api.rules(bearer, { signal }),
      ]);
      this.#rules = rules;
      this.#learn(page);
    }, options);
  }

  get<K extends Key>(key: K): Texts[K] {
    return this.#mine[key] ?? this.page![key];
  }

  set<K extends Key>(key: K, value: Texts[K]): void {
    if (this.#mine[key] === undefined) this.#seen[key] = this.page![key];
    this.#mine = { ...this.#mine, [key]: value };
  }

  /** What is still to be saved */
  get changed(): Key[] {
    return (Object.keys(this.#mine) as Key[]).filter(
      (key) => !same(key, this.#mine[key], this.page![key]),
    );
  }

  /** Give up what is not saved, and tell what it was. */
  drop(keys: Key[]): Partial<Texts> {
    const given = pick(this.#mine, keys);
    this.#mine = without(this.#mine, keys);
    this.newer = this.newer.filter((key) => !keys.includes(key));
    return given;
  }

  restore(values: Partial<Texts>): void {
    for (const key of Object.keys(values) as Key[]) {
      this.set(key, values[key]!);
    }
  }

  /**
   * Send only what somebody has changed here. If a colleague has changed the
   * same setting, `newer` names it and nothing is sent. Whoever saves again has
   * seen that. True once all is saved.
   */
  save(): Promise<boolean> {
    this.newer = [];
    return this.#alone(() =>
      this.#change(() => {
        const keys = this.changed;
        this.newer = keys.filter(
          (key) => !same(key, this.page![key], this.#seen[key]),
        );
        Object.assign(this.#seen, pick(this.page!, this.newer));
        return this.newer.length ? undefined : pick(this.#mine, keys);
      }),
    );
  }

  /** Open or close sign-up. Changes of anything else do not matter for that. */
  async open(registrations: boolean): Promise<void> {
    await this.#alone(() =>
      this.#change(() =>
        this.page!.registrations === registrations ? {} : { registrations },
      ),
    );
  }

  /**
   * Read the settings anew and change them right after that. `choose` sees them
   * and says what to send. It returns nothing if somebody has to decide first.
   */
  #change(choose: () => Partial<api.Settings> | undefined): Promise<boolean> {
    return this.#desk.run(async (bearer) => {
      this.#learn(await api.settings(bearer));
      for (let attempt = 1; ; attempt++) {
        const sent = choose();
        if (!sent) return false;
        if (!Object.keys(sent).length) return true;
        const { revision } = this.page!;
        try {
          this.#learn(await api.change(bearer, sent, revision), sent);
          return true;
        } catch (error) {
          if (isFailure(error, "unreachable")) {
            const { registrations, ...texts } = sent;
            if (registrations === undefined) {
              this.#lost = { ...this.#lost, ...texts };
            }
          }
          if (!isFailure(error, "refused")) throw error;
          this.#learn(await api.settings(bearer));
          // Otherwise Fedis has refused the values.
          if (this.page!.revision === revision || attempt === 3) throw error;
        }
      }
    });
  }

  /** Whatever has changed since it was sent still waits. */
  #learn(page: api.Page, sent: Partial<api.Settings> = {}): void {
    this.page = page;
    const keys = Object.keys(this.#mine) as Key[];
    // An own change whose answer got lost is not that of a colleague.
    const arrived = (Object.keys(this.#lost) as Key[]).filter((key) =>
      same(key, page[key], this.#lost[key]),
    );
    this.#lost = without(this.#lost, [
      ...arrived,
      ...(Object.keys(sent) as Key[]),
    ]);
    const own = keys.filter((key) => key in sent || arrived.includes(key));
    Object.assign(this.#seen, pick(page, own));
    // What somebody has taken back follows the others again.
    this.#mine = without(
      this.#mine,
      keys.filter(
        (key) =>
          this.#mine[key] === sent[key] ||
          [this.#seen, page].some((one) =>
            same(key, this.#mine[key], one[key]),
          ),
      ),
    );
  }

  /** The rules that visitors read */
  get rules(): api.Rule[] {
    return this.#rules;
  }

  /** The current rules, and retired ones that somebody was still editing */
  get rows(): Row[] {
    const rows = this.#rules.map((rule): Row => {
      const draft = this.#drafts[rule.id];
      return draft ? { ...rule, draft } : rule;
    });
    for (const [id, draft] of Object.entries(this.#drafts)) {
      if (rows.some((rule) => rule.id === id)) continue;
      rows.push({ id, text: "", revision: 0, draft, gone: true });
    }
    return rows;
  }

  get full(): boolean {
    return this.#rules.length >= MOST_RULES;
  }

  /** Begin to edit a rule or write on. Without a text the draft goes. */
  write({ id, revision }: api.Rule, text?: string): void {
    if (text === undefined) {
      this.#drafts = omit(this.#drafts, id);
      return;
    }
    const draft = this.#drafts[id] ?? { revision };
    this.#drafts = { ...this.#drafts, [id]: { ...draft, text } };
  }

  /** False if a colleague has changed the rule. The row then shows both. */
  saveRule({ id }: api.Rule): Promise<boolean> {
    const { text, revision } = this.#drafts[id]!;
    const words = tidy(text);
    return this.#rule(async (bearer) => {
      const edit = async (known: number): Promise<api.Rule | undefined> => {
        try {
          const rule = { id, revision: known };
          const now = await api.editRule(bearer, rule, words);
          this.#keep(now);
          return now;
        } catch (error) {
          if (isFailure(error, "unreachable")) {
            this.#lostWords[id] = words;
          }
          if (!isFailure(error, "refused", "missing")) throw error;
          const now = await this.#reread(bearer, id);
          if (now?.revision === known) throw error;
          const own = now && now.text === this.#lostWords[id];
          this.#lostWords = omit(this.#lostWords, id);
          return own && now.text !== words ? edit(now.revision) : now;
        }
      };
      const now = await edit(revision);
      const draft = this.#drafts[id];
      const saved = now?.text === words;
      if (!draft || (saved && draft.text === text)) {
        this.#drafts = omit(this.#drafts, id);
      } else {
        // Whoever has gone on writing has seen the own change.
        const known = now?.revision ?? revision;
        const next = { text: draft.text, revision: known, newer: !saved };
        this.#drafts = { ...this.#drafts, [id]: next };
      }
      return saved;
    });
  }

  addRule(text: string): Promise<api.Rule> {
    const words = tidy(text);
    return this.#rule(async (bearer) => {
      const before = this.#lostRules.find((one) => one.text === words);
      if (before) {
        this.#rules = await api.rules(bearer);
        this.#lostRules = this.#lostRules.filter((one) => one !== before);
        const arrived = this.#rules.find(
          (one) => one.text === words && !before.known.includes(one.id),
        );
        if (arrived) return arrived;
      }
      const known = this.#rules.map(({ id }) => id);
      try {
        const rule = await api.addRule(bearer, words);
        this.#keep(rule);
        return rule;
      } catch (error) {
        if (isFailure(error, "unreachable")) {
          this.#lostRules.push({ text: words, known });
        }
        // A colleague may have added the last one that fits.
        if (isFailure(error, "refused")) this.#rules = await api.rules(bearer);
        throw error;
      }
    });
  }

  /**
   * Add a retired rule again with the text of its draft. Whoever has gone on
   * writing meanwhile continues with the new rule.
   */
  async addAgain({ id, draft }: Row): Promise<api.Rule> {
    const rule = await this.addRule(draft!.text);
    const now = this.#drafts[id];
    this.#drafts = omit(this.#drafts, id);
    if (now && now.text !== draft!.text) this.write(rule, now.text);
    return rule;
  }

  /** False if a colleague has changed the rule, so that somebody reads it again */
  retire({ id, revision }: api.Rule): Promise<boolean> {
    return this.#rule(async (bearer) => {
      try {
        await api.retireRule(bearer, { id, revision });
      } catch (error) {
        if (!isFailure(error, "refused", "missing")) throw error;
        const now = await this.#reread(bearer, id);
        if (now?.revision === revision) throw error;
        return !now;
      }
      this.#rules = this.#rules.filter((rule) => rule.id !== id);
      return true;
    });
  }

  async #reread(bearer: string, id: string): Promise<api.Rule | undefined> {
    this.#rules = await api.rules(bearer);
    return this.#rules.find((rule) => rule.id === id);
  }

  #keep(rule: api.Rule): void {
    this.#rules = this.#rules.some(({ id }) => id === rule.id)
      ? this.#rules.map((one) => (one.id === rule.id ? rule : one))
      : [...this.#rules, rule];
  }

  #rule<T>(work: (bearer: string) => Promise<T>): Promise<T> {
    return this.#alone(() => this.#desk.run(work));
  }

  /** One change after the other. The buttons rest meanwhile. */
  async #alone<T>(work: () => Promise<T>): Promise<T> {
    this.busy = true;
    try {
      return await work();
    } finally {
      this.busy = false;
    }
  }
}

/** What Fedis stores of a text */
const tidy = (text: string) => text.replace(/\r\n?/g, "\n").trim();

/** The name alone. People also write `@alex@fedis.test`. */
export function handle(text: string): string {
  const whole = tidy(text).replace(/^@/, "").toLowerCase();
  const [name, server] = whole.split(/@(.*)/s);
  return server === location.host ? name! : whole;
}

function same(key: Key, a: unknown, b: unknown): boolean {
  const plain = (value: unknown) =>
    Array.isArray(value)
      ? value.join(" ")
      : key === "contact_account"
        ? handle(value as string)
        : tidy(value as string);
  return plain(a) === plain(b);
}

const pick = (values: Partial<Texts>, keys: Key[]): Partial<Texts> =>
  Object.fromEntries(keys.map((key) => [key, values[key]]));

const omit = <T>(values: Record<string, T>, id: string) =>
  Object.fromEntries(Object.entries(values).filter(([key]) => key !== id));

const without = (values: Partial<Texts>, keys: Key[]): Partial<Texts> =>
  Object.fromEntries(
    Object.entries(values).filter(([key]) => !keys.includes(key as Key)),
  );

/** Why Fedis would refuse a text */
export type Flaw = number | "address";

export function flaws(texts: Pick<Texts, keyof typeof LIMITS>) {
  const found: Partial<Record<Key, Flaw>> = {};
  for (const key of Object.keys(LIMITS) as (keyof typeof LIMITS)[]) {
    const over = scalars(tidy(texts[key])) - LIMITS[key];
    if (over > 0) found[key] = over;
  }
  const address = tidy(texts.contact_email);
  if (address && !found.contact_email && !mailbox.test(address)) {
    found.contact_email = "address";
  }
  return found;
}

/** As in `mailbox` of src/settings.rs. Fedis checks the host more closely. */
const mailbox =
  /^(?:(?![<>()[\],;:\\"@])[!-~])+@(?:[a-z\d](?:[a-z\d-]*[a-z\d])?\.)+[a-z][a-z\d-]*$/i;

/** By how many characters a rule is too long */
export const excess = (text: string): number =>
  Math.max(0, scalars(tidy(text)) - LONGEST_RULE);

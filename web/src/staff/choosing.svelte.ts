import { SvelteSet } from "svelte/reactivity";
import type {
  Decision,
  Evidence,
  Judged,
  Kind,
  Login,
  PostDecision,
  Subject,
} from "../api/cases.ts";
import { isFailure } from "../api/failure.ts";
import type { Desk } from "../api/staff.ts";
import type { Cases, Decided } from "./cases.svelte.ts";

/** `close` decides nothing about the profile. */
export type Choice = "close" | Kind;

/** From the mildest decision to the hardest one */
export const CHOICES: readonly Choice[] = [
  ...(["close", "none", "mark_as_sensitive", "delete", "sensitive"] as const),
  ...(["silence", "suspend", "disable"] as const),
];

/** Characters in a private note */
export const NOTE = 1000;

export const aboutPosts = (choice: Choice): choice is PostDecision =>
  choice === "delete" || choice === "mark_as_sensitive";

/** What has become of a decision about one or more posts */
export interface Outcome {
  /** How many decisions Fedis has taken */
  made: number;
  /**
   * What has changed since somebody has read it. The page shows it now. An own
   * decision has `arrived` although its answer got lost.
   */
  newer?: "changed" | "reach" | "arrived";
  /** Why it did not go on */
  error?: unknown;
  /** The case as the page shows it. Closing goes on from there. */
  revision?: number;
}

export type Asking = { signal?: AbortSignal; quiet?: boolean };

/** Whether a login can still be frozen */
export const free = ({ state }: Login) => state !== "disabled";

export const holds = ({ lifted_at }: Decision) => lifted_at === null;

/** One decision about a profile while somebody chooses it, with or without a case */
export abstract class Choosing {
  protected readonly cases: Cases;
  /** The profile with earlier decisions, as this page has read it */
  about = $state.raw<Judged>();
  choice = $state<Choice>("close");
  /** Only staff read it. */
  note = $state("");
  readonly posts = new SvelteSet<string>();
  login = $state<string>();
  /** Every profile that this login acts for */
  reach = $state.raw<Subject[]>();

  constructor(cases: Cases) {
    this.cases = cases;
  }

  /** The profile that it is about */
  protected abstract get profile(): string;
  /** Its server, or nothing for a local one */
  abstract get host(): string | null;
  /** Read the profile again. */
  abstract load(desk: Desk, options?: Asking): Promise<void>;

  get logins(): Login[] {
    return this.about?.logins ?? [];
  }

  get excess(): number {
    return Math.max(0, [...this.note].length - NOTE);
  }

  /** What this page can offer. Fedis checks every right once more. */
  // eslint-disable-next-line @typescript-eslint/no-unused-vars
  offers(kept: Record<string, Evidence>): Choice[] {
    if (!this.about) return [];
    const local = !this.host;
    return CHOICES.filter((choice) => {
      if (choice === "close" || aboutPosts(choice)) return false;
      if (choice === "disable") return local && this.logins.some(free);
      return local || choice !== "none";
    });
  }

  /** Posts that such a decision can be about */
  // eslint-disable-next-line @typescript-eslint/no-unused-vars
  eligible(choice: PostDecision, kept: Record<string, Evidence>): string[] {
    return [];
  }

  /** Whether the same decision holds already. Both would have to be lifted. */
  get repeated(): boolean {
    const { choice } = this;
    return (
      ["sensitive", "silence", "suspend"].includes(choice) &&
      !!this.about?.decisions.some((one) => one.type === choice && holds(one))
    );
  }

  /** Choose whom to freeze and see what else this person uses. */
  async pick(desk: Desk, login: string, options: Asking = {}): Promise<void> {
    this.login = login;
    this.reach = undefined;
    const found = await this.cases.reach(desk, this.profile, login, options);
    // Somebody has chosen another one meanwhile.
    if (this.login === login) this.reach = found;
  }

  /** What has been chosen, as Fedis expects it */
  protected decision(type: Kind, post?: string): Decided {
    const text = this.note.trim();
    return {
      path: post ? `/statuses/${post}` : `/accounts/${this.profile}`,
      body: {
        type,
        ...(text && { text }),
        ...(type === "disable" && {
          user_id: this.login!,
          confirm_profiles: this.reach!.map(({ id }) => id).join(","),
        }),
      },
    };
  }

  /** The decision has been taken. The next one begins from nothing. */
  protected clear(): void {
    this.choice = "close";
    this.note = "";
    this.posts.clear();
    this.login = this.reach = undefined;
  }

  /** Whether the login acts for other profiles than those on the page */
  protected async grown(desk: Desk): Promise<boolean> {
    const ids = () => this.reach?.map(({ id }) => id).join();
    const [before, login] = [ids(), this.login!];
    if (!this.logins.some((one) => one.user_id === login && free(one))) {
      return false;
    }
    try {
      await this.pick(desk, login);
    } catch (error) {
      if (isFailure(error, "missing", "denied")) return false;
      throw error;
    }
    return before !== ids();
  }
}

/** Everything about the profile that a decision depends on */
export const state = ({ decisions, logins }: Judged) =>
  JSON.stringify([
    decisions.map(({ id, lifted_at }) => [id, lifted_at]),
    logins.map(({ user_id, role, state }) => [user_id, role, state]),
  ]);

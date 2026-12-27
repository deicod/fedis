import type { Options } from "./connection.svelte.ts";
import type { Account, Status } from "./entities.ts";
import type { Category } from "./reporting.ts";
import { ask, request } from "./staff.ts";

/** Whoever acts for this server has this ID, a colleague as well as a reporter. */
export const HERE = "-99";

/** A person or a server as staff see it */
interface Subject {
  id: string;
  /** Empty for this server */
  domain: string | null;
  suspended: boolean;
  silenced: boolean;
  sensitized: boolean;
  account: Account;
}

/** What Fedis answers about a change even to those who cannot read the case */
interface State {
  id: string;
  /** It grows with every change. */
  revision: number;
  action_taken: boolean;
  action_taken_at: string | null;
  assigned: boolean;
  assigned_to_self: boolean;
}

export interface Case extends State {
  created_at: string;
  category: Category;
  /** Untrusted plain text */
  comment: string;
  /** In the words that the case began with */
  rules: { id: string; text: string }[];
  /** Every reported post */
  status_ids: string[];
  /** Those that everybody can read. Each of the others needs a recorded look. */
  statuses: Status[];
  priority_signals: { reason: string }[];
  /** The server that has reported, never the person */
  account: Subject;
  target_account: Subject;
  /** The own profile, or this server for a colleague */
  action_taken_by_account?: Subject | null;
}

/** What Fedis has kept of a reported post, as it was at that time */
export interface Evidence {
  status_id: string;
  evidence: {
    /** Untrusted HTML */
    content: string | null;
    warning: string | null;
    audience: "public" | "unlisted" | "followers" | "limited" | "direct";
    /** The answers of a poll */
    poll: string[] | null;
    /** Files of a post from another server */
    documents: { name?: string }[] | null;
    /** The original of a boost, which Fedis keeps as evidence of its own */
    boost_of_id: string | null;
  };
  /** Files that are kept here. Nobody gets an address for them. */
  media: { id: string; description: string | null }[];
}

export type Step = "assign_to_self" | "unassign" | "resolve" | "reopen";

export interface Correction {
  category: Category;
  rule_ids: string[];
}

export interface CasePage {
  cases: Case[];
  more: boolean;
}

/** Open cases from the oldest one on, or those after another one */
export async function openCases(
  bearer: string,
  after = "0",
  options?: Options,
): Promise<CasePage> {
  const path = `/reports?min_id=${after}`;
  const { body, older } = await request<Case[]>(bearer, "GET", path, options);
  // The newest one comes first on every page. Only a full page leads on.
  return { cases: body.reverse(), more: older !== undefined };
}

/** Closed cases from the newest one on, or those before another one */
export async function closedCases(
  bearer: string,
  before?: string,
  options?: Options,
): Promise<CasePage> {
  const path = `/reports?resolved=true${before ? `&max_id=${before}` : ""}`;
  const { body, older } = await request<Case[]>(bearer, "GET", path, options);
  return { cases: body, more: older !== undefined };
}

export const oneCase = (bearer: string, id: string, options?: Options) =>
  ask<Case>(bearer, "GET", `/reports/${id}`, options);

/** Fedis records who has looked at which post. */
export const evidence = (
  bearer: string,
  id: string,
  post: string,
  options?: Options,
) => ask<Evidence>(bearer, "GET", `/reports/${id}/evidence/${post}`, options);

const guard = (revision: number) => ({ "X-Report-Revision": `${revision}` });

/** A step after a newer revision than this one fails as `refused`. */
export const take = (
  bearer: string,
  id: string,
  step: Step,
  revision: number,
) =>
  ask<State & Partial<Case>>(
    ...([bearer, "POST", `/reports/${id}/${step}`, {}, undefined] as const),
    guard(revision),
  );

export const correct = (
  bearer: string,
  id: string,
  correction: Correction,
  revision: number,
) =>
  ask<State & Partial<Case>>(
    ...([bearer, "PUT", `/reports/${id}`, {}, correction] as const),
    guard(revision),
  );

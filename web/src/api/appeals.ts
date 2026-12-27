import type { Decision, Subject } from "./cases.ts";
import type { Options } from "./connection.svelte.ts";
import type { Category } from "./reporting.ts";
import { ask, request } from "./staff.ts";

/** What somebody says against a decision about their profile, post or login */
export interface Appeal {
  /** Also the ID of the decision */
  id: string;
  account_id: string;
  /** Untrusted plain text */
  message: string;
  submitted_at: string;
  /** Null until somebody has answered. Nobody can change that later. */
  approved: boolean | null;
  reviewed_at: string | null;
  reviewed_by_self: boolean | null;
  /** What the case is about, or `moderation` without one */
  reason: Category | "moderation";
  /** In the words that the case began with */
  rules: { id: string; text: string }[];
  decision: Decision;
  /** Others of the same kind that hold. The restriction lasts as long as they do. */
  other_decisions: number;
  target_account: Subject;
  /** Everything that a frozen login acts for, otherwise nothing */
  profiles: Subject[];
}

export interface AppealPage {
  appeals: Appeal[];
  more: boolean;
}

/** Answered ones stand before the closed cases, so they come in small steps. */
const ANSWERED = 20;

/** Open appeals from the oldest decision on, or those after another one */
export async function openAppeals(
  bearer: string,
  after = "0",
  options?: Options,
): Promise<AppealPage> {
  const path = `/appeals?min_id=${after}`;
  const { body, older } = await request<Appeal[]>(bearer, "GET", path, options);
  // The newest one comes first on every page. Only a full page leads on.
  return { appeals: body.reverse(), more: older !== undefined };
}

/** Answered appeals from the newest decision on, or those before another one */
export async function closedAppeals(
  bearer: string,
  before?: string,
  options?: Options,
): Promise<AppealPage> {
  const more = before ? `&max_id=${before}` : "";
  const path = `/appeals?status=closed&limit=${ANSWERED}${more}`;
  const { body, older } = await request<Appeal[]>(bearer, "GET", path, options);
  return { appeals: body, more: older !== undefined };
}

const post = (
  bearer: string,
  id: string,
  action: "read_appeal" | "approve" | "reject",
  options?: Options,
) => ask<Appeal>(bearer, "POST", `/appeals/${id}`, options, { action });

/** Fedis records every look. */
export const oneAppeal = (bearer: string, id: string, options?: Options) =>
  post(bearer, id, "read_appeal", options);

/** Only the first answer counts. Every later one fails as `missing`. */
export const answer = (bearer: string, id: string, approve: boolean) =>
  post(bearer, id, approve ? "approve" : "reject");

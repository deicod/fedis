import type { Options } from "./connection.svelte.ts";
import { ask, request } from "./staff.ts";

const PATH = "/domain_blocks";

export const LEVELS = ["noop", "silence", "suspend"] as const;
export type Level = (typeof LEVELS)[number];

export interface Policy {
  severity: Level;
  reject_media: boolean;
  reject_reports: boolean;
}

export interface Settings extends Policy {
  obfuscate: boolean;
  private_comment: string;
  public_comment: string;
}

export interface Match extends Policy {
  id: string;
  domain: string;
}

export interface Rule extends Match, Settings {
  revision: number;
}

export interface Inspection {
  domain: string;
  rules: Match[];
  complete: boolean;
  local_follows: number | null;
}

/** Enter a hostname as it appears after the @ in an account address. */
export function canonicalDomain(input: string): string | undefined {
  const typed = input.trim();
  if (!typed || /[\s/:@?#\\%\[\]]/u.test(typed)) return undefined;
  const domain = URL.parse(`https://${typed}`)?.hostname.replace(/\.$/u, "");
  if (
    domain &&
    domain.length <= 253 &&
    !/^\d+(?:\.\d+){3}$/u.test(domain) &&
    domain
      .split(".")
      .every((label) => /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/u.test(label))
  ) {
    return domain;
  }
}

export function rulePage(search?: string) {
  const query = new URLSearchParams({ limit: "40" });
  if (search) query.set("q", search);
  return `${PATH}?${query}`;
}

export async function domainRules(bearer: string, page: string, opts: Options) {
  const { body, older } = await request<Rule[]>(bearer, "GET", page, opts);
  return { rows: body, older };
}

export const domainRule = (bearer: string, id: string, opts: Options) =>
  ask<Rule>(bearer, "GET", `${PATH}/${id}`, opts);

export function inspectDomain(
  bearer: string,
  domain: string,
  opts: Options,
  count = false,
) {
  const query = new URLSearchParams({ domain });
  if (count) query.set("count_follows", "1");
  return ask<Inspection>(bearer, "GET", `${PATH}/preview?${query}`, opts);
}

type Known = Pick<Rule, "id" | "revision">;
const guard = ({ revision }: Known) => ({
  "X-Domain-Revision": String(revision),
});

export const addDomain = (
  bearer: string,
  domain: string,
  settings: Settings,
  opts: Options,
) => ask<Rule>(bearer, "POST", PATH, opts, { domain, ...settings });

export const editDomain = (
  bearer: string,
  rule: Known,
  settings: Settings,
  opts: Options,
) =>
  ask<Rule>(bearer, "PUT", `${PATH}/${rule.id}`, opts, settings, guard(rule));

export const liftDomain = (bearer: string, rule: Known, opts: Options) =>
  ask<object>(
    bearer,
    "DELETE",
    `${PATH}/${rule.id}`,
    opts,
    undefined,
    guard(rule),
  );

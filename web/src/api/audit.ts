import type { Options } from "./connection.svelte.ts";
import { request } from "./staff.ts";

export const PATH = "/api/v1/admin/action_logs";

export interface Event {
  id: string;
  created_at: string;
  action: string;
  actor_user_id: string | null;
  target_user_id: string;
  case_id: string | null;
  case_exists: boolean;
  account_id: string | null;
  account_exists: boolean;
  item_id: string | null;
  detail: string | null;
}

export const read = (
  bearer: string,
  query: URLSearchParams,
  options: Options,
) => request<Event[]>(bearer, "GET", `${PATH}?${query}`, options);

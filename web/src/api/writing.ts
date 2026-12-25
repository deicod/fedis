import type { Connection } from "./connection.svelte.ts";
import type { Decision, Status } from "./entities.ts";

/** What this client sends to publish a text */
export interface Letter {
  status: string;
  visibility: Status["visibility"];
  spoiler_text: string;
  sensitive: boolean;
  language: string;
  quote_policy: QuotePolicy;
  in_reply_to_id?: string;
  quoted_status_id?: string;
  /** Fedis extension: who can read a post for followers or chosen people */
  recipient_ids?: string[];
}

/** Anybody may quote the post, only with the consent of its author or nobody. */
export type QuotePolicy = "public" | "manual" | "nobody";

/**
 * Publish a text once. For an hour the same key leads to the same post, even
 * if the text has changed since. The answer is the post that exists.
 */
export const publish = (api: Connection, key: string, letter: Letter) =>
  api.write<Status, Status>(
    "/api/v1/statuses",
    { method: "POST", body: letter, headers: { "Idempotency-Key": key } },
    ({ body, store, asOf }) => {
      store.keepPost(body, asOf);
      return body;
    },
  );

/** Decide about a quote of an own post. A refusal and a withdrawal are final. */
export const decide = (api: Connection, id: string, decision: Decision) =>
  api.write<unknown, void>(
    `/api/v1/statuses/${id}/quote/${decision}`,
    { method: "POST" },
    () => {},
  );

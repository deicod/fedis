import type { Connection, Options } from "./connection.svelte.ts";
import type { Attachment, Decision, Poll, Status } from "./entities.ts";
import { isFailure } from "./failure.ts";

/** From the narrowest to the widest */
export const AUDIENCES = ["direct", "private", "unlisted", "public"] as const;
export type Audience = (typeof AUDIENCES)[number];

/**
 * For whom this member may write new posts or change the posts of the profile.
 * Fedis checks each request again.
 */
export function audiences(
  { session }: Connection,
  act: "publish" | "edit" = "publish",
): Audience[] {
  const acting = session?.profiles.find(
    ({ membership }) => membership === session.acting?.membership,
  );
  if (!acting) return [];
  const { role, permissions } = acting;
  const needs = {
    public: permissions.includes(`${act}_public`),
    unlisted: permissions.includes(`${act}_unlisted`),
    private: role !== "editor" && permissions.includes("read_followers_only"),
    direct:
      permissions.includes("send_direct") &&
      permissions.includes("read_direct"),
  };
  return AUDIENCES.filter((audience) => needs[audience]);
}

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
  /** Uploaded files in their order */
  media_ids?: string[];
  media_attributes?: { id: string; description: string }[];
  poll?: {
    options: string[];
    /** Seconds from the publication on */
    expires_in: number;
    multiple: boolean;
    hide_totals: boolean;
  };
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

/** What an edit changes. Everything else stays as it is. */
export interface Changes {
  status?: string;
  spoiler_text?: string;
  sensitive?: boolean;
  language?: string;
  /** All files in their order */
  media_ids?: string[];
  media_attributes?: { id: string; description: string }[];
  /** Null removes it together with its votes. */
  poll?: Letter["poll"] | null;
}

/** Change a post. Without a poll the same request can be repeated safely. */
export const revise = (api: Connection, id: string, changes: Changes) =>
  api.write<Status, void>(
    postPath(id),
    { method: "PUT", body: changes },
    ({ body, store, asOf }) => {
      store.keepPost(body, asOf);
    },
  );

/** Delete a post for good. One that is gone already is a success as well. */
export async function erase(api: Connection, id: string): Promise<void> {
  const { store } = api;
  try {
    await api.write<unknown, void>(
      postPath(id),
      { method: "DELETE" },
      () => {},
    );
  } catch (error) {
    if (!isFailure(error, "missing")) throw error;
  }
  store.removePost(id);
}

/** Upload a file for a later post and return its ID. */
export function upload(
  api: Connection,
  file: Blob,
  options: Options & { progress: (part: number) => void },
): Promise<string> {
  const body = new FormData();
  // The name of a file can tell something about its author.
  body.append("file", file, "file");
  return api.write<Attachment, string>(
    "/api/v2/media",
    { method: "POST", body, ...options },
    ({ body }) => body.id,
  );
}

/**
 * Look at an uploaded file that no post contains yet. Undefined while Fedis
 * processes it. A file that Fedis could not process fails as `refused`.
 */
export const uploaded = (api: Connection, id: string, options: Options) =>
  api.read<Attachment, Attachment | undefined>(
    `/api/v1/media/${id}`,
    options,
    ({ body, partial }) => (partial ? undefined : body),
  );

/** Give up an uploaded file that no post contains. */
export const retire = (api: Connection, id: string) =>
  api.write<unknown, void>(
    `/api/v1/media/${id}`,
    { method: "DELETE" },
    () => {},
  );

/**
 * Vote in the poll of a post. A vote is final. Fedis refuses another one and
 * any after the end.
 */
export const vote = (
  api: Connection,
  post: string,
  poll: string,
  choices: number[],
) =>
  api.write<Poll, void>(
    `/api/v1/polls/${encodeURIComponent(poll)}/votes`,
    { method: "POST", body: { choices } },
    ({ body, store }) => store.keepPoll(post, body),
  );

/** Decide about a quote of an own post. A refusal and a withdrawal are final. */
export const decide = (api: Connection, id: string, decision: Decision) =>
  api.write<unknown, void>(
    `/api/v1/statuses/${id}/quote/${decision}`,
    { method: "POST" },
    () => {},
  );

const postPath = (id: string) => `/api/v1/statuses/${encodeURIComponent(id)}`;

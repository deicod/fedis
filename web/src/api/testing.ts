import { vi } from "vitest";
import type { Account, Relationship, Status } from "./entities.ts";
import type { Rights } from "./team.ts";

/** Synthetic answers and people for tests. Nothing here reaches the build. */

export interface Call {
  method: string;
  path: string;
  bearer: string | undefined;
  headers: Headers;
  credentials: string | undefined;
  body: Record<string, unknown> | undefined;
  /** A form, such as an upload */
  form?: FormData;
  /** Let the last part of an upload leave. Otherwise half of it has left. */
  sent?: () => void;
  aborted?: boolean;
}

type Reply = Response | Promise<Response>;

/** Replace both ways to send a request and return the list of calls. */
export function serve(handle: (call: Call, index: number) => Reply): Call[] {
  const calls: Call[] = [];
  vi.stubGlobal("fetch", (path: string, init: RequestInit) => {
    const headers = new Headers(init.headers);
    const call = {
      method: init.method!,
      path,
      bearer: headers.get("Authorization")?.replace("Bearer ", ""),
      headers,
      credentials: init.credentials,
      ...(init.body instanceof FormData
        ? { body: undefined, form: init.body }
        : { body: init.body ? JSON.parse(init.body as string) : undefined }),
    };
    calls.push(call);
    const { signal } = init;
    return new Promise((resolve, reject) => {
      signal!.addEventListener("abort", () => reject(signal!.reason));
      new Promise<Response>((done) => {
        done(handle(call, calls.length - 1));
      }).then(resolve, reject);
    });
  });
  vi.stubGlobal(
    "XMLHttpRequest",
    class {
      readonly upload: Partial<XMLHttpRequestUpload> = {};
      status = 0;
      responseText = "";
      onload?: () => void;
      onerror?: () => void;
      onloadend?: () => void;
      #call!: Call;
      #answer!: Response;
      open(method: string, path: string) {
        const [headers, body] = [new Headers(), undefined];
        const credentials = "same-origin";
        this.#call = {
          ...{ method, path, headers, body, credentials, bearer: undefined },
        };
      }
      setRequestHeader(name: string, value: string) {
        this.#call.headers.set(name, value);
        if (name === "Authorization") {
          this.#call.bearer = value.replace("Bearer ", "");
        }
      }
      getResponseHeader(name: string) {
        return this.#answer.headers.get(name);
      }
      abort() {
        this.#call.aborted = true;
        this.onloadend?.();
      }
      send(form: FormData) {
        const call = this.#call;
        const events = this.upload as unknown as {
          onprogress: (event: { loaded: number; total: number }) => void;
          onload: () => void;
        };
        Object.assign(call, { form, sent: () => events.onload() });
        calls.push(call);
        events.onprogress({ loaded: 1, total: 2 });
        void Promise.resolve(handle(call, calls.length - 1))
          .then(async (answer) => {
            if (call.aborted) return;
            this.#answer = answer;
            this.responseText = await answer.text();
            this.status = answer.status;
            this.onload?.();
          })
          .catch(() => call.aborted || this.onerror?.())
          .finally(() => call.aborted || this.onloadend?.());
      }
    },
  );
  return calls;
}

export const json = (
  body: unknown,
  status = 200,
  headers: Record<string, string> = {},
) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json", ...headers },
  });

export const empty = (status: number, headers: Record<string, string> = {}) =>
  new Response(null, { status, headers });

export const lost = () => Promise.reject(new TypeError("Failed to fetch"));

/** An answer that waits until the test lets it go */
export function held() {
  let release!: (response: Response) => void;
  const reply = new Promise<Response>((resolve) => (release = resolve));
  return { reply, release };
}

/** What /browser sends for one of the two synthetic profiles */
export function opened(
  bearer: string,
  membership = "1",
  expires_in = 3600,
  rights: Rights = { role: "owner", permissions: [] },
) {
  const source = { privacy: "public", sensitive: false, language: null };
  const account = { ...person(membership), source };
  const mine = { membership, account };
  return json({
    profiles: [mine, { membership: "3", account: person("3") }].map((one) => ({
      ...one,
      ...rights,
    })),
    ...mine,
    access_token: bearer,
    token_type: "Bearer",
    scope: "read write follow push",
    expires_in,
  });
}

export function person(id: string, more: Partial<Account> = {}): Account {
  const username = `person${id}`;
  return {
    id,
    username,
    acct: username,
    uri: `https://fedis.test/users/${username}`,
    url: `https://fedis.test/@${username}`,
    display_name: "",
    note: "",
    avatar: "",
    avatar_static: "",
    header: "",
    header_static: "",
    fields: [],
    locked: false,
    bot: false,
    ...more,
  };
}

export const related = (
  id: string,
  more: Partial<Relationship> = {},
): Relationship => ({
  id,
  following: false,
  requested: false,
  followed_by: false,
  requested_by: false,
  blocking: false,
  blocked_by: false,
  muting: false,
  muting_notifications: false,
  muting_expires_at: null,
  notifying: false,
  showing_reblogs: false,
  ...more,
});

export function status(id: string, more: Partial<Status> = {}): Status {
  return {
    id,
    uri: `https://fedis.test/users/person1/statuses/${id}`,
    url: null,
    created_at: "2026-12-23T10:00:00.000Z",
    edited_at: null,
    content: `<p>Post ${id}</p>`,
    spoiler_text: "",
    sensitive: false,
    language: "en",
    visibility: "public",
    account: person("1"),
    reblog: null,
    media_attachments: [],
    mentions: [],
    tags: [],
    poll: null,
    in_reply_to_id: null,
    in_reply_to_account_id: null,
    replies_count: 0,
    reblogs_count: 0,
    favourites_count: 0,
    quotes_count: 0,
    quote_approval: {
      automatic: [],
      manual: ["public"],
      current_user: "manual",
    },
    ...more,
  };
}

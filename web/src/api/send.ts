import { Failure, failed } from "./failure.ts";

const TIMEOUT = 20_000;

export interface Attempt {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  /** Sent as JSON */
  body?: unknown;
  headers?: Record<string, string>;
  bearer?: string | undefined;
  /** The API knows only the bearer. Sign-in needs the cookies. */
  cookies?: boolean;
  signal?: AbortSignal | undefined;
  as?: "json" | "text" | "blob";
}

export interface Answer<T> {
  /** Undefined after 202 and 204 */
  body: T;
  /** The server is still preparing this page. */
  partial: boolean;
  /** Addresses of the neighboring pages, without the host */
  older: string | undefined;
  newer: string | undefined;
}

/**
 * Send exactly one request to the page's own origin. `keep` turns the answer
 * into the result and never runs once the signal has aborted.
 */
export async function send<T, R>(
  path: string,
  { method, body, headers, bearer, cookies, signal, as = "json" }: Attempt,
  keep: (answer: Answer<T>) => R,
): Promise<R> {
  // A second slash would name another host.
  if (!/^\/[a-z]/.test(path)) throw new TypeError("Not a path of this origin");
  const deadline = new AbortController();
  const timer = setTimeout(
    () => deadline.abort(new Failure("unreachable")),
    TIMEOUT,
  );
  const stop = AbortSignal.any(
    signal ? [signal, deadline.signal] : [deadline.signal],
  );
  let answer: Answer<T>;
  try {
    const response = await fetch(path, {
      method: method ?? "GET",
      headers: {
        ...headers,
        ...(body !== undefined && { "Content-Type": "application/json" }),
        ...(bearer && { Authorization: `Bearer ${bearer}` }),
      },
      ...(body !== undefined && { body: JSON.stringify(body) }),
      credentials: cookies ? "same-origin" : "omit",
      redirect: "error",
      signal: stop,
    });
    if (!response.ok) throw failed(response, bearer !== undefined);
    const empty = response.status === 202 || response.status === 204;
    answer = {
      body: empty ? undefined : await response[as](),
      partial: response.status === 206,
      ...neighbors(response.headers.get("Link")),
    };
    stop.throwIfAborted();
  } catch (error) {
    if (stop.aborted) throw stop.reason;
    throw error instanceof Failure ? error : new Failure("unreachable");
  } finally {
    clearTimeout(timer);
  }
  return keep(answer);
}

function neighbors(link: string | null) {
  const find = (rel: string) => {
    const target = link?.match(new RegExp(`<([^>]*)>; rel="${rel}"`))?.[1];
    const url = target ? URL.parse(target) : null;
    return url?.pathname.startsWith("/api/")
      ? url.pathname + url.search
      : undefined;
  };
  return { older: find("next"), newer: find("prev") };
}

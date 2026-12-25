import { Failure, failed } from "./failure.ts";

const TIMEOUT = 20_000;

export interface Attempt {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  /** Sent as JSON, a form as it is */
  body?: unknown;
  /** Hears which part of the body has left, from 0 to 1. */
  progress?: ((part: number) => void) | undefined;
  headers?: Record<string, string>;
  bearer?: string | undefined;
  /** The API knows only the bearer. Sign-in needs the cookies. */
  cookies?: boolean;
  signal?: AbortSignal | undefined;
  as?: "json" | "text" | "blob";
}

export interface Answer<T> {
  /** Undefined without JSON after 202 and after 204 */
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
  attempt: Attempt,
  keep: (answer: Answer<T>) => R,
): Promise<R> {
  // A second slash would name another host.
  if (!/^\/[a-z]/.test(path)) throw new TypeError("Not a path of this origin");
  const { method, body, headers, bearer, cookies, signal } = attempt;
  const { progress, as = "json" } = attempt;
  const deadline = new AbortController();
  const wait = () =>
    setTimeout(() => deadline.abort(new Failure("unreachable")), TIMEOUT);
  let timer = wait();
  const stop = AbortSignal.any(
    signal ? [signal, deadline.signal] : [deadline.signal],
  );
  let answer: Answer<T>;
  try {
    const form = body instanceof FormData;
    const init = {
      method: method ?? "GET",
      headers: {
        ...headers,
        ...(body !== undefined &&
          !form && { "Content-Type": "application/json" }),
        ...(bearer && { Authorization: `Bearer ${bearer}` }),
      },
      ...(body !== undefined && { body: form ? body : JSON.stringify(body) }),
      signal: stop,
    };
    const response = progress
      ? await deliver(path, init, (part) => {
          // Only silence ends it, not a slow connection.
          clearTimeout(timer);
          timer = wait();
          progress(part);
        })
      : await fetch(path, {
          ...init,
          credentials: cookies ? "same-origin" : "omit",
          redirect: "error",
        });
    if (!response.ok) throw failed(response, bearer !== undefined);
    const empty =
      response.status === 204 ||
      (response.status === 202 &&
        !response.headers.get("Content-Type")?.includes("json"));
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

/**
 * Send a body like `fetch`, which cannot tell how much of it has left. The
 * browser adds the cookies here, but the API reads only the bearer.
 */
function deliver(
  path: string,
  init: {
    method: string;
    headers: Record<string, string>;
    body?: string | FormData;
    signal: AbortSignal;
  },
  progress: (part: number) => void,
): Promise<Response> {
  const { signal } = init;
  return new Promise((resolve, reject) => {
    const request = new XMLHttpRequest();
    const stop = () => {
      request.abort();
      reject(signal.reason);
    };
    request.open(init.method, path);
    for (const [name, value] of Object.entries(init.headers)) {
      request.setRequestHeader(name, value);
    }
    request.upload.onprogress = ({ loaded, total }) =>
      progress(total ? loaded / total : 0);
    request.upload.onload = () => progress(1);
    request.onload = () => {
      const headers = new Headers();
      for (const name of ["Content-Type", "Retry-After"]) {
        const value = request.getResponseHeader(name);
        if (value !== null) headers.set(name, value);
      }
      const { status, responseText } = request;
      resolve(
        new Response(status === 204 ? null : responseText, { status, headers }),
      );
    };
    request.onerror = () => reject(new Failure("unreachable"));
    request.onloadend = () => signal.removeEventListener("abort", stop);
    if (signal.aborted) return stop();
    signal.addEventListener("abort", stop, { once: true });
    request.send(init.body ?? null);
  });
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

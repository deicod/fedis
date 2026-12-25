export type Kind =
  /** No usable answer: no connection, a timeout, an outage or broken JSON */
  | "unreachable"
  /** The server needs more time to put a list together. */
  | "preparing"
  | "limited"
  | "missing"
  | "denied"
  | "refused"
  /** There is no space for another file. */
  | "full"
  /** The bearer ended early. The next request obtains a new one. */
  | "expired"
  | "signed-out"
  /** The acting profile is out of reach. Others may remain. */
  | "removed";

/** Why a request failed. It never carries an address, a body or a bearer. */
export class Failure extends Error {
  override readonly name = "Failure";
  readonly kind: Kind;
  /** Seconds to wait according to the server */
  readonly retryAfter: number | undefined;
  /** The store's number for the request that failed */
  asOf: number | undefined;

  constructor(kind: Kind, retryAfter?: number) {
    super(kind);
    this.kind = kind;
    this.retryAfter = retryAfter;
  }
}

export function isFailure(error: unknown, ...kinds: Kind[]): error is Failure {
  return error instanceof Failure && kinds.includes(error.kind);
}

export function failed(response: Response, bearer: boolean): Failure {
  return new Failure(
    kind(response.status, bearer),
    seconds(response.headers.get("Retry-After")),
  );
}

function kind(status: number, bearer: boolean): Kind {
  switch (status) {
    case 401:
      return bearer ? "expired" : "signed-out";
    case 403:
      return "denied";
    case 404:
    case 410:
      return "missing";
    case 408:
      return "unreachable";
    case 429:
      return "limited";
    case 507:
      return "full";
    default:
      return status >= 500 ? "unreachable" : "refused";
  }
}

/** Fedis sends seconds. A proxy may send a date. */
function seconds(value: string | null): number | undefined {
  if (value === null) return undefined;
  if (/^\d{1,9}$/.test(value)) return Number(value);
  const wait = Math.ceil((Date.parse(value) - Date.now()) / 1000);
  return Number.isNaN(wait) ? undefined : Math.max(0, wait);
}

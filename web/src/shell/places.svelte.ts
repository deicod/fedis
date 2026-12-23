import { type Component, createContext } from "svelte";
import type { Connection } from "../api/connection.svelte.ts";

type Area = () => Promise<{ default: Component }>;

interface Route {
  area: Area;
  /** Opens next to the list it was chosen from if there is space */
  detail?: boolean;
}

const unknown: Area = () => import("./Unknown.svelte");
const unfinished: Area = () => import("./Unfinished.svelte");

/** Every address in PAGES of src/web.rs, in the same notation */
export const routes: Record<string, Route> = {
  "/": { area: () => import("../read/FrontDoor.svelte") },
  "/@{name}": { area: unfinished, detail: true },
  "/@{name}/{id}": { area: unfinished, detail: true },
  "/home": { area: unfinished },
  "/notifications": { area: unfinished },
  "/search": { area: unfinished },
  "/tags/{tag}": { area: unfinished },
  "/public": { area: unfinished },
  "/public/local": { area: unfinished },
  "/bookmarks": { area: unfinished },
  "/favourites": { area: unfinished },
  "/lists": { area: unfinished },
  "/lists/{id}": { area: unfinished },
  "/follow_requests": { area: unfinished },
  "/blocks": { area: unfinished },
  "/mutes": { area: unfinished },
  "/publish": { area: unfinished },
  "/share": { area: unfinished },
  "/authorize_interaction": { area: unfinished },
  "/settings": { area: () => import("../account/Settings.svelte") },
  "/settings/{*page}": { area: unknown },
  "/recover": { area: unfinished },
  "/appeal": { area: unfinished },
  "/about": { area: unfinished },
  "/admin": { area: unfinished },
  "/admin/{*page}": { area: unknown },
};

const patterns = Object.entries(routes).map(([address, route]) => ({
  route,
  pattern: new RegExp(
    `^${address.replace(/\{(\*?)(\w+)\}/g, (_, rest, name) => `(?<${name}>${rest ? ".+" : "[^/]+"})`)}$`,
  ),
}));

/** An opened address with everything that ends when it is left */
export class Place {
  /** Path and query */
  readonly address: string;
  readonly params: Readonly<Record<string, string>>;
  readonly detail: boolean;
  /** Settled once the area has arrived or failed */
  readonly loaded: Promise<void>;
  area = $state.raw<Component>();
  failed = $state(false);
  /** Set by the page itself */
  title = $state("");
  readonly #leave = new AbortController();

  constructor(
    address: string,
    { area, detail = false }: Route = { area: unknown },
    params: Record<string, string> = {},
  ) {
    this.address = address;
    this.params = params;
    this.detail = detail;
    this.loaded = area().then(
      (module) => {
        this.area = module.default;
      },
      () => {
        this.failed = true;
      },
    );
  }

  /** Pass it to every request of the page. */
  get signal(): AbortSignal {
    return this.#leave.signal;
  }

  leave(): void {
    this.#leave.abort();
  }
}

/** Open an address of the client. All others belong to the server. */
export function open(address: string): Place | undefined {
  const { pathname, search } = new URL(address, location.origin);
  for (const { route, pattern } of patterns) {
    const found = pattern.exec(pathname);
    if (!found) continue;
    try {
      const params = Object.entries(found.groups ?? {}).map(
        ([name, value]) => [name, decodeURIComponent(value)] as const,
      );
      return new Place(pathname + search, route, Object.fromEntries(params));
    } catch {
      // Not valid UTF-8
      return undefined;
    }
  }
  return undefined;
}

/** The one way to the API for everything in the shell */
export const [getApi, setApi] = createContext<Connection>();

/** The place a component belongs to */
export const [getPlace, setPlace] = createContext<Place>();

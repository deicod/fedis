import { type Component, createContext } from "svelte";
import type { Connection } from "../api/connection.svelte.ts";
import type { Account } from "../api/entities.ts";
import type { Live } from "../api/live.svelte.ts";

type Area = () => Promise<{ default: Component }>;

/** Who asks. Somebody with several profiles is undecided until the choice. */
export type Reader = "visitor" | "undecided" | "member";

interface Route {
  area: Area;
  /** Visitors sign in at this address and then find the page there. */
  members?: boolean;
  /** Also opens before somebody has chosen a profile, or without any */
  always?: boolean;
  /** Opens next to the list it was chosen from if there is space */
  detail?: boolean;
  /** Takes the space next to it as long as nothing opens there */
  wide?: boolean;
}

const unknown: Area = () => import("./Unknown.svelte");
const frontDoor: Area = () => import("../read/FrontDoor.svelte");
const home: Area = () => import("../read/Home.svelte");
const profile: Area = () => import("../read/Profile.svelte");
const conversation: Area = () => import("../read/Conversation.svelte");
/** Two pages, not parts of the same one */
const saved: Area = () => import("../read/Saved.svelte");
const liked: Area = () => import("../read/Saved.svelte");
const people: Area = () => import("../read/People.svelte");
const inbox: Area = () => import("../read/Inbox.svelte");
const search: Area = () => import("../read/Search.svelte");
const hashtag: Area = () => import("../read/Hashtag.svelte");
const publicPosts: Area = () => import("../read/Public.svelte");
const lists: Area = () => import("../read/Lists.svelte");
const list: Area = () => import("../read/List.svelte");
const server: Area = () => import("../read/Server.svelte");
const workspace: Area = () => import("../staff/Workspace.svelte");
const handover: Area = () => import("../read/Handover.svelte");
const composer: Area = () => import("../write/Write.svelte");
const share: Area = () => import("../write/Share.svelte");
const choice: Area = () => import("../account/Choice.svelte");
const signIn: Area = () => import("../account/SignIn.svelte");
const recover: Area = () => import("../account/Recover.svelte");
const appealing: Area = () => import("../account/Appealing.svelte");

/** Every address in PAGES of src/web.rs, in the same notation */
export const routes: Record<string, Route> = {
  "/": { area: frontDoor },
  "/@{name}": { area: profile, detail: true },
  "/@{name}/with_replies": { area: profile, detail: true },
  "/@{name}/media": { area: profile, detail: true },
  "/@{name}/followers": { area: people, members: true },
  "/@{name}/following": { area: people, members: true },
  "/@{name}/{id}": { area: conversation, detail: true },
  "/home": { area: home, members: true },
  "/notifications": { area: inbox, members: true },
  "/notifications/mentions": { area: inbox, members: true },
  "/notifications/requests": { area: inbox, members: true },
  "/search": { area: search },
  "/tags/{tag}": { area: hashtag },
  "/public": { area: publicPosts },
  "/public/local": { area: publicPosts },
  "/bookmarks": { area: saved, members: true },
  "/favourites": { area: liked, members: true },
  "/lists": { area: lists, members: true },
  "/lists/{id}": { area: list, members: true },
  "/lists/{id}/members": { area: list, members: true },
  "/follow_requests": { area: people, members: true },
  "/blocks": { area: people, members: true },
  "/mutes": { area: people, members: true },
  "/publish": { area: composer, members: true },
  "/share": { area: share, members: true },
  // It leads elsewhere, so nothing opens next to it.
  "/authorize_interaction": { area: handover, members: true, detail: true },
  "/settings": { area: () => import("../account/Settings.svelte") },
  "/settings/access": {
    area: () => import("../account/Methods.svelte"),
    members: true,
  },
  "/settings/alerts": {
    area: () => import("../account/Alerts.svelte"),
    members: true,
  },
  "/settings/notifications": {
    area: () => import("../account/Notifications.svelte"),
    members: true,
  },
  "/settings/profile": {
    area: () => import("../account/ProfileEditor.svelte"),
    members: true,
    wide: true,
  },
  "/settings/team": {
    area: () => import("../account/Team.svelte"),
    members: true,
  },
  "/settings/{*page}": { area: unknown },
  "/recover": { area: recover },
  "/appeal": { area: appealing, always: true },
  "/about": { area: server },
  "/admin": { area: workspace, members: true },
  "/admin/action_logs": { area: workspace, members: true },
  "/admin/accounts": { area: workspace, members: true },
  "/admin/accounts/{id}": { area: workspace, members: true, detail: true },
  "/admin/appeals/{id}": { area: workspace, members: true, detail: true },
  "/admin/domain_blocks": { area: workspace, members: true },
  "/admin/instance": { area: workspace, members: true, wide: true },
  "/admin/reports": { area: workspace, members: true },
  "/admin/reports/{id}": { area: workspace, members: true, detail: true },
  "/admin/{*page}": { area: unknown, members: true },
};

const patterns = Object.entries(routes).map(([address, route]) => ({
  route,
  pattern: new RegExp(
    `^${address.replace(/\{(\*?)(\w+)\}/g, (_, rest, name) => `(?<${name}>${rest ? ".+" : "[^/]+"})`)}$`,
  ),
}));

/** A page that returns to the same post by itself */
export interface Keeper {
  /** Put the position into the current history entry. The router asks for it. */
  save(): void;
  /** Return to the position after a detail has covered the list. */
  restore?(): void;
  /** Begin the list again with the newest posts. */
  restart?(): Promise<void> | void;
  /** Read the list again from its beginning and leave the focus alone. */
  reload?(): Promise<void>;
}

/** An opened address with everything that ends when it is left */
export class Place {
  /** Path and query */
  readonly address: string;
  readonly params: Readonly<Record<string, string>>;
  readonly detail: boolean;
  readonly wide: boolean;
  readonly #route: Route;
  /** Settled once the area has arrived or failed */
  readonly loaded: Promise<void>;
  area = $state.raw<Component>();
  failed = $state(false);
  /** Set by the page itself */
  title = $state("");
  keeper: Keeper | undefined;
  /** Takes the focus instead of the title */
  start: HTMLElement | undefined;
  /** Links to the other parts of this page. They stay in place between parts. */
  parts: HTMLElement | undefined;
  /** How far they were from the upper edge when somebody chose this part */
  turned: number | undefined;
  readonly #leave = new AbortController();

  constructor(
    address: string,
    route: Route = { area: unknown },
    params: Record<string, string> = {},
  ) {
    this.address = address;
    this.params = params;
    this.detail = route.detail ?? false;
    this.wide = route.wide ?? false;
    this.#route = route;
    this.loaded = route.area().then(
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

  /** Whether visitors sign in on this page itself */
  get door(): boolean {
    return this.#route.area === frontDoor;
  }

  /** Whether both show parts of one page, such as the media of a profile */
  shares(other: Place): boolean {
    return (
      this.#route !== other.#route &&
      this.#route.area === other.#route.area &&
      this.params["name"] === other.params["name"]
    );
  }

  leave(): void {
    this.#leave.abort();
  }
}

/** Open an address of the client. All others belong to the server. */
export function open(address: string, reader: Reader): Place | undefined {
  const { pathname, search } = new URL(address, location.origin);
  if (pathname === "/" && reader === "member") return open("/home", reader);
  for (const { route, pattern } of patterns) {
    const found = pattern.exec(pathname);
    if (!found) continue;
    try {
      const params = Object.entries(found.groups ?? {}).map(
        ([name, value]) => [name, decodeURIComponent(value)] as const,
      );
      const shown =
        reader === "undecided" && !route.always
          ? { area: choice }
          : reader === "visitor" && route.members
            ? { area: frontDoor }
            : route;
      return new Place(pathname + search, shown, Object.fromEntries(params));
    } catch {
      // Not valid UTF-8
      return undefined;
    }
  }
  return undefined;
}

/** The sign-in alone. It opens above a page, whose address stays. */
export const openSignIn = () => new Place("", { area: signIn });

/** The one way to the API for everything in the shell */
export const [getApi, setApi] = createContext<Connection>();
/** Undefined until somebody acts for a profile */
export const [getLive, setLive] = createContext<Live | undefined>();

/** Opens the sign-in above the page. Undefined for everybody but visitors. */
export const [getSignIn, setSignIn] = createContext<(() => void) | undefined>();

/**
 * Opens the report of somebody above the page, with one of the posts selected.
 * Undefined until somebody acts for a profile.
 */
export const [getReport, setReport] = createContext<
  ((account: Account, post?: string) => void) | undefined
>();

/** The place a component belongs to */
export const [getPlace, setPlace] = createContext<Place>();

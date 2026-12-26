import { tick } from "svelte";
import type { Connection } from "../api/connection.svelte.ts";
import type { Profile } from "../api/entities.ts";
import { Failure, isFailure } from "../api/failure.ts";
import { shell } from "../words/shell.ts";
import { dropDrafts } from "./drafts.ts";
import { notices } from "./notices.svelte.ts";

/**
 * Holds the membership of the profile last used and nothing else. Each tab
 * keeps its own through a reload. A new tab starts with that of the browser.
 * An empty value means that somebody signed this browser out.
 */
const KEY = "fedis-profile";
/** Signed in, but the choice among several profiles is still open */
const UNDECIDED = "undecided";

/** The profile this tab probably opens with */
export function last(): string | undefined {
  const membership = read("sessionStorage") || read("localStorage");
  return membership && membership !== UNDECIDED ? membership : undefined;
}

/**
 * Open with the profile last used. Without one, people with several choose.
 * Announce a new sign-in to the other tabs.
 */
export async function enter(api: Connection, announce = false): Promise<void> {
  const membership = last();
  const session = await api.open(membership).catch((error: unknown) => {
    if (membership && isFailure(error, "missing")) return api.open();
    throw error;
  });
  // A sign-in that has ended by itself keeps the texts for the next one.
  if (session || read("localStorage") === "") {
    dropDrafts(session?.profiles.map((profile) => profile.membership));
  }
  if (!session) return;
  // Other tabs hear nothing of a value that stays the same.
  if (announce) write("localStorage", undefined);
  keep(session.acting?.membership ?? UNDECIDED);
}

export async function act(
  api: Connection,
  { membership, account }: Profile,
): Promise<void> {
  try {
    const session = await api.open(membership);
    if (!session) return;
    keep(membership);
    await tick();
    notices.show(shell().acting(account.acct));
  } catch (error) {
    notices.fail(isFailure(error, "missing") ? new Failure("removed") : error);
  }
}

/** The person has just left the team of the acting profile. */
export async function goOn(api: Connection, said: string): Promise<void> {
  try {
    const session = await api.open();
    keep(session?.acting?.membership ?? UNDECIDED);
  } catch (error) {
    return notices.fail(error);
  }
  await tick();
  notices.show(said);
}

/** Sign this browser out, forget unsent texts and go to the front door. */
export async function signOut(api: Connection, next = "/"): Promise<void> {
  try {
    await api.forget();
  } catch (error) {
    return notices.fail(error);
  }
  keep("");
  dropDrafts();
  await tick();
  location.assign(next);
  notices.show(shell().signedOut);
}

/**
 * Follow a sign-in or sign-out in another tab, but never its profile. Call it
 * once this tab has opened, because the next `open` cancels the first.
 */
export function follow(api: Connection, event: StorageEvent): void {
  if (event.key !== KEY) return;
  if (event.newValue === "") dropDrafts();
  if (event.newValue === "" && (api.session || api.changing)) {
    write("sessionStorage", undefined);
    api.end();
  } else if (event.newValue && !api.session && !api.changing) {
    // The page of a visitor still works if this fails.
    enter(api).catch(() => {});
  }
}

/** The back button may show a page of another profile or a signed-out person. */
export function comeBack(api: Connection, event: PageTransitionEvent): void {
  if (!event.persisted) return;
  const { session } = api;
  const mine = session?.acting?.membership ?? null;
  if (!session === !read("localStorage") && mine === read("sessionStorage"))
    return;
  api.end();
  location.reload();
}

function keep(value: string): void {
  const chosen = value !== "" && value !== UNDECIDED;
  write("sessionStorage", chosen ? value : undefined);
  write("localStorage", value);
}

type Storages = "localStorage" | "sessionStorage";

function read(storage: Storages): string | null {
  try {
    return globalThis[storage].getItem(KEY);
  } catch {
    return null;
  }
}

function write(storage: Storages, value: string | undefined): void {
  try {
    if (value === undefined) globalThis[storage].removeItem(KEY);
    else globalThis[storage].setItem(KEY, value);
  } catch {
    // A browser that stores nothing asks again in each tab.
  }
}

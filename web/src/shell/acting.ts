import { tick } from "svelte";
import type { Connection } from "../api/connection.svelte.ts";
import type { Profile } from "../api/entities.ts";
import { Failure, isFailure } from "../api/failure.ts";
import { shell } from "../words/shell.ts";
import { notices } from "./notices.svelte.ts";

/**
 * Holds the membership of the profile last used and nothing else. Each tab
 * keeps its own through a reload. A new tab starts with that of the browser.
 * An empty value means that somebody signed this browser out.
 */
const KEY = "fedis-profile";

/** The profile this tab probably opens with */
export const last = (): string | undefined =>
  read("sessionStorage") || read("localStorage") || undefined;

/** Open with the profile last used. Without one, people with several choose. */
export async function enter(api: Connection): Promise<void> {
  const membership = last();
  const session = await api.open(membership).catch((error: unknown) => {
    if (membership && isFailure(error, "missing")) return api.open();
    throw error;
  });
  if (session) keep(session.acting?.membership);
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

/** Sign this browser out and return to the front door. */
export async function signOut(api: Connection): Promise<void> {
  try {
    await api.forget();
  } catch (error) {
    return notices.fail(error);
  }
  keep("");
  await tick();
  location.assign("/");
  notices.show(shell().signedOut);
}

/** Follow a sign-in or sign-out in another tab, but never its profile. */
export function follow(api: Connection, event: StorageEvent): void {
  if (event.key !== KEY) return;
  if (api.session && event.newValue === "") {
    write("sessionStorage", undefined);
    api.end();
  } else if (!api.session && event.newValue) {
    // The page of a visitor still works if this fails.
    enter(api).catch(() => {});
  }
}

/** The back button may show a page from before a sign-in or sign-out. */
export function comeBack(api: Connection, event: PageTransitionEvent): void {
  if (!event.persisted || !api.session === !read("localStorage")) return;
  api.end();
  location.reload();
}

function keep(membership: string | undefined): void {
  write("sessionStorage", membership || undefined);
  write("localStorage", membership);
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

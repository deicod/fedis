import type { Connection } from "../api/connection.svelte.ts";
import type { Credentials } from "../api/entities.ts";
import { passOf } from "../api/pass.svelte.ts";
import { now } from "./clock.ts";

/**
 * The places of the staff workspace with the permissions of the reference that
 * open them, see docs/staff-workspace.md#getting-in. Fedis checks each request.
 */
const PLACES = {
  // manage_reports
  queue: { href: "/admin/reports", bit: 1 << 4 },
  // manage_users
  people: { href: "/admin/accounts", bit: 1 << 10 },
  // manage_settings
  instance: { href: "/admin/instance", bit: 1 << 6 },
};

/** One case. The queue stays next to it. */
export const caseAddress = (id: string) => `${PLACES.queue.href}/${id}`;
export const WAITING = PLACES.queue.href;
/** As in the reference */
export const CLOSED = `${WAITING}?resolved=1`;

export const PEOPLE = PLACES.people.href;
/** Everything that staff know about one profile */
export const judgedAddress = (id: string) => `${PEOPLE}/${id}`;

export type StaffPlace = keyof typeof PLACES;

/** Where this person can work as staff with the acting profile */
export function staffPlaces(
  account: Credentials | undefined,
): { name: StaffPlace; href: string }[] {
  const bits = Number(account?.role?.permissions ?? 0);
  return (Object.keys(PLACES) as StaffPlace[])
    .filter((name) => bits & PLACES[name].bit)
    .map((name) => ({ name, href: PLACES[name].href }));
}

/**
 * Where somebody who is at work as staff judges this profile. Nobody else gets
 * an address, and it goes when the login for staff work ends.
 */
export function judging(api: Connection, id: string): string | undefined {
  const pass = passOf(api.store);
  if (!pass.bearer || now() >= pass.ends) return undefined;
  const places = staffPlaces(api.session?.acting?.account);
  return places.some(({ name }) => name === "people")
    ? judgedAddress(id)
    : undefined;
}

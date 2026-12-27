import type { Credentials } from "../api/entities.ts";

/**
 * The places of the staff workspace with the permissions of the reference that
 * open them, see docs/staff-workspace.md#getting-in. Fedis checks each request.
 */
const PLACES = {
  // manage_reports
  queue: { href: "/admin/reports", bit: 1 << 4 },
  // manage_settings
  instance: { href: "/admin/instance", bit: 1 << 6 },
};

/** One case. The queue stays next to it. */
export const caseAddress = (id: string) => `${PLACES.queue.href}/${id}`;
export const WAITING = PLACES.queue.href;
/** As in the reference */
export const CLOSED = `${WAITING}?resolved=1`;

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

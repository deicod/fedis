import type { Connection } from "./connection.svelte.ts";
import type { Reaction, Status } from "./entities.ts";
import { isFailure } from "./failure.ts";
import { post } from "./reading.ts";

const ROUTES: Record<Reaction, [on: string, off: string]> = {
  favourited: ["favourite", "unfavourite"],
  reblogged: ["reblog", "unreblog"],
  bookmarked: ["bookmark", "unbookmark"],
};
/** After a failure nobody waits longer than this for the truth. */
const PATIENCE = 5000;

/**
 * Like, boost or save a post, or undo that. The store shows it at once. If it
 * changes again before the answer, the same call sends the last wish next, so
 * requests never overtake each other.
 *
 * Returns what counts in the end, or undefined if an earlier call will tell.
 * If it fails, the reaction is taken back.
 */
export async function react(
  api: Connection,
  id: string,
  reaction: Reaction,
  on: boolean,
): Promise<boolean | undefined> {
  const { store } = api;
  const me = api.session?.acting?.account.id;
  const underway = store.waits(id, reaction);
  store.wish(id, reaction, on);
  if (underway) return undefined;

  const wanted = () => store.post(id)?.[reaction];
  let sent = on;
  try {
    for (;;) {
      await api.write<Status, void>(
        `/api/v1/statuses/${encodeURIComponent(id)}/${ROUTES[reaction][sent ? 0 : 1]}`,
        { method: "POST" },
        ({ body, asOf }) => {
          store.keepPost(body, asOf);
        },
      );
      const next = wanted() ?? sent;
      if (next === sent) break;
      sent = next;
    }
  } catch (error) {
    if (api.store !== store) throw error;
    // After a lost answer only the post itself tells what counts.
    const signal = AbortSignal.timeout(PATIENCE);
    const reason: unknown = await post(api, id, { signal }).then(
      () => error,
      (other) => (isFailure(other, "missing") ? other : error),
    );
    const last = wanted();
    store.wish(id, reaction);
    if (last === undefined || wanted() !== last) throw reason;
    // It has arrived after all.
    store.wish(id, reaction, last);
    sent = last;
  }
  store.grant(id, reaction);
  if (reaction === "reblogged" && !sent && me) {
    // The event of the deletion can take a while.
    for (const boost of store.boosts(id, me)) store.removePost(boost);
  }
  return sent;
}

import type { Connection } from "./connection.svelte.ts";
import type { Account, Relationship } from "./entities.ts";
import { relationships } from "./reading.ts";

/** What the acting profile can do about somebody else */
export type Command =
  /** Without `notify` the earlier choice stays. */
  | { name: "follow"; notify?: boolean }
  /** Seconds. Zero means until it is taken back. */
  | { name: "mute"; duration: number; notifications: boolean }
  | {
      name:
        "unfollow" | "unmute" | "block" | "unblock" | "remove_from_followers";
    };

/** After a failure nobody waits longer than this for the truth. */
const PATIENCE = 5000;

/** Everything a command changes, as far as anybody can tell before the answer */
function change(
  command: Command,
  { acct, locked }: Pick<Account, "acct" | "locked">,
  now: Relationship | undefined,
): Partial<Relationship> {
  switch (command.name) {
    case "follow": {
      const { notify } = command;
      const notifying = notify === undefined ? {} : { notifying: notify };
      if (now?.following || now?.requested) return notifying;
      // The other server answers later, whoever may follow.
      const asks = locked || acct.includes("@");
      return { following: !asks, requested: asks, ...notifying };
    }
    case "unfollow":
      return { following: false, requested: false, notifying: false };
    case "mute":
      return { muting: true, muting_notifications: command.notifications };
    case "unmute":
      return { muting: false };
    case "block":
      return {
        blocking: true,
        ...{ following: false, requested: false, notifying: false },
        ...{ followed_by: false, requested_by: false },
      };
    case "unblock":
      return { blocking: false };
    case "remove_from_followers":
      return { followed_by: false };
  }
}

/** Whether the relationship is what the command asked for */
function done(command: Command, now: Relationship | undefined): boolean {
  if (!now) return false;
  switch (command.name) {
    case "follow":
      return (
        (now.following || now.requested) &&
        now.notifying === (command.notify ?? now.notifying)
      );
    case "unfollow":
      return !now.following && !now.requested;
    case "mute": {
      const end = now.muting_expires_at;
      return (
        now.muting &&
        now.muting_notifications === command.notifications &&
        // An earlier mute can have another end.
        !!end === !!command.duration &&
        (!end ||
          Math.abs(Date.parse(end) - Date.now() - command.duration * 1000) <
            60_000)
      );
    }
    case "unmute":
      return !now.muting;
    case "block":
      return now.blocking;
    case "unblock":
      return !now.blocking;
    case "remove_from_followers":
      return !now.followed_by;
  }
}

/**
 * Change what somebody is to the acting profile. The store shows it at once.
 * For each person only one command is on its way, so ask `Store.changing`
 * first. If it fails, everything is as before.
 *
 * Returns what counts then, or undefined while another command is on its way.
 */
export async function relate(
  api: Connection,
  person: Pick<Account, "id" | "acct" | "locked">,
  command: Command,
): Promise<Relationship | undefined> {
  const { store } = api;
  const { id } = person;
  if (store.changing(id)) return undefined;
  const { name, ...options } = command;
  store.expect(id, change(command, person, store.relationship(id)));
  try {
    return await api.write<Relationship, Relationship>(
      `/api/v1/accounts/${encodeURIComponent(id)}/${name}`,
      { method: "POST", body: options },
      ({ body }) => {
        store.settle(body);
        return body;
      },
    );
  } catch (error) {
    if (api.store !== store) throw error;
    // After a lost answer only the relationship itself tells what counts. A
    // refusal can mean that the other side has changed it.
    const signal = AbortSignal.timeout(PATIENCE);
    let known = false;
    await relationships(api, [id], { signal }).then(
      () => (known = true),
      () => {},
    );
    store.expect(id);
    const now = store.relationship(id);
    if (known && now && done(command, now)) return now;
    throw error;
  }
}

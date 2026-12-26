import type { Connection, Options } from "./connection.svelte.ts";
import type { AlertType } from "./entities.ts";
import { isFailure } from "./failure.ts";

/** Which alerts a device receives */
export type Types = Record<AlertType, boolean>;

/** What Fedis knows about this browser and the acting profile */
export interface Subscribed {
  endpoint: string;
  alerts: Partial<Types>;
}

const PATH = "/api/v1/push/subscription";

/** Undefined if this browser has no alerts for the acting profile */
export async function subscribed(
  api: Connection,
  options: Options = {},
): Promise<Subscribed | undefined> {
  try {
    return await api.read<Subscribed, Subscribed>(
      PATH,
      options,
      ({ body }) => body,
    );
  } catch (error) {
    if (isFailure(error, "missing")) return undefined;
    throw error;
  }
}

/** Replace whatever this browser had for the acting profile. */
export const subscribe = (
  api: Connection,
  device: PushSubscriptionJSON,
  alerts: Types,
) =>
  api.write<Subscribed, Subscribed>(
    PATH,
    {
      method: "POST",
      body: {
        subscription: { ...device, standard: true },
        data: { policy: "all", alerts },
      },
    },
    ({ body }) => body,
  );

export const chooseTypes = (api: Connection, alerts: Types) =>
  api.write<Subscribed, Subscribed>(
    PATH,
    { method: "PUT", body: { data: { policy: "all", alerts } } },
    ({ body }) => body,
  );

export const unsubscribe = (api: Connection) =>
  api.write<unknown, void>(PATH, { method: "DELETE" }, () => {});

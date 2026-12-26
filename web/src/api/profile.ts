import type { Connection, Options, Received } from "./connection.svelte.ts";
import type { Credentials } from "./entities.ts";

/** How everybody sees the profile. Whatever is absent stays as it is. */
export interface Appearance {
  name?: string;
  note?: string;
  /** All of them in their order */
  fields?: { name: string; value: string }[];
  avatar?: Blob;
  header?: Blob;
}

/** All of it but `source` belongs to the profile, `source` to this member. */
export interface Choices {
  locked?: boolean;
  discoverable?: boolean;
  indexable?: boolean;
  source?: Partial<
    Pick<
      Credentials["source"],
      "privacy" | "language" | "quote_policy" | "home_order"
    >
  >;
}

const PATH = "/api/v1/accounts/update_credentials";

/** Read the acting profile again. A colleague can have changed it. */
export const credentials = (api: Connection, options: Options) =>
  api.read<Credentials, Credentials>(
    "/api/v1/accounts/verify_credentials",
    options,
    keep(api),
  );

/** Change texts and images at once. Either all of it counts or nothing. */
export function present(api: Connection, changes: Appearance) {
  const { name, note, fields, avatar, header } = changes;
  const body = new FormData();
  if (name !== undefined) body.append("display_name", name);
  if (note !== undefined) body.append("note", note);
  // One empty pair removes all of them.
  const pairs = fields?.length ? fields : fields && [{ name: "", value: "" }];
  pairs?.forEach((field, at) => {
    body.append(`fields_attributes[${at}][name]`, field.name);
    body.append(`fields_attributes[${at}][value]`, field.value);
  });
  // The name of a file can tell something about its author.
  if (avatar) body.append("avatar", avatar, "avatar");
  if (header) body.append("header", header, "header");
  return api.write<Credentials, Credentials>(
    PATH,
    // Images can take a while, so only silence ends the request.
    {
      method: "PATCH",
      body,
      ...((avatar || header) && { progress: () => {} }),
    },
    keep(api),
  );
}

export const choose = (api: Connection, choices: Choices) =>
  api.write<Credentials, Credentials>(
    PATH,
    { method: "PATCH", body: choices },
    keep(api),
  );

/** Take an image off the profile. Without one nothing happens. */
export const unveil = (api: Connection, image: "avatar" | "header") =>
  api.write<Credentials, Credentials>(
    `/api/v1/profile/${image}`,
    { method: "DELETE" },
    keep(api),
  );

const keep =
  (api: Connection) =>
  ({ body, store, asOf }: Received<Credentials>): Credentials => {
    store.keepAccount(body, asOf);
    api.adopt(body);
    return body;
  };

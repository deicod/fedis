import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { Connection } from "../api/connection.svelte.ts";
import type { Credentials } from "../api/entities.ts";
import {
  type Call,
  empty,
  json,
  lost,
  opened,
  person,
  serve,
} from "../api/testing.ts";
import { Editor, flaws, written } from "./editor.svelte.ts";

const VERIFY = "/api/v1/accounts/verify_credentials";
const UPDATE = "/api/v1/accounts/update_credentials";

/** The profile as Fedis has it */
let account: Credentials;
let calls: Call[] = [];
let instead: (call: Call) => Response | Promise<Response> | undefined;
let images = 0;

beforeEach(() => {
  account = {
    ...person("1", { display_name: "Alex", avatar_static: "/media/0" }),
    discoverable: false,
    source: {
      ...{ privacy: "public", sensitive: false, language: "de" },
      ...{ quote_policy: "nobody", home_order: "activity", indexable: false },
      ...{ note: "One\r\nTwo", fields: [{ name: "Site", value: "a.test" }] },
    },
  };
  instead = () => undefined;
  calls = serve((call) => {
    if (call.path === "/browser") return opened("bearer");
    return instead(call) ?? respond(call);
  });
});
afterEach(() => vi.unstubAllGlobals());

/** Do what Fedis does with a change. */
function respond({ method, path, body, form }: Call): Response {
  if (method === "DELETE") {
    account = { ...account, [`${path.split("/").pop()}_static`]: "" };
  } else if (form) {
    const text = (name: string) => form.get(name) as string | null;
    const picture = (name: "avatar" | "header") =>
      form.has(name) ? `/media/${++images}` : account[`${name}_static`];
    const pairs = [0, 1, 2, 3].flatMap((at) => {
      const name = text(`fields_attributes[${at}][name]`);
      const value = text(`fields_attributes[${at}][value]`)!;
      return name === null ? [] : [{ name, value }];
    });
    account = {
      ...account,
      display_name: text("display_name") ?? account.display_name,
      avatar_static: picture("avatar"),
      header_static: picture("header"),
      source: {
        ...account.source,
        note: text("note") ?? account.source.note,
        fields: pairs.length
          ? pairs.filter(({ name }) => name)
          : account.source.fields,
      },
    };
  } else if (method === "PATCH") {
    const { source, ...rest } = body as Partial<Credentials>;
    const { indexable = account.source.indexable, ...more } = rest as {
      indexable?: boolean;
    };
    account = {
      ...account,
      ...more,
      source: { ...account.source, ...source, indexable },
    };
  }
  return json(account);
}

/** Somebody else changes the profile. */
const elsewhere = (more: Partial<Credentials>, source = {}) =>
  (account = {
    ...account,
    ...more,
    source: { ...account.source, ...source },
  });

const changes = () =>
  calls.filter(({ method }) => !["GET", "POST"].includes(method));
const forms = () => changes().map(({ form }) => form && [...form.keys()]);
const file = () => new Blob(["x"], { type: "image/jpeg" });

async function start() {
  const api = new Connection();
  await api.open("1");
  const editor = new Editor(api);
  await editor.load({});
  return { api, editor };
}

test("only what somebody has changed is sent", async () => {
  const { api, editor } = await start();
  expect(editor.get("note")).toBe("One\nTwo");
  expect(editor.changed("profile")).toEqual([]);
  editor.set("note", "Three");
  editor.set("name", "Alexa");
  editor.set("name", "Alex");
  editor.set("locked", true);
  expect(editor.changed("profile")).toEqual(["note"]);
  expect(await editor.save("profile")).toBe(true);
  expect(forms()).toEqual([["note"]]);
  expect(editor.changed("profile")).toEqual([]);
  // Another section waits for its own button.
  expect(editor.changed("reach")).toEqual(["locked"]);
  expect(api.session!.acting!.account.source.note).toBe("Three");
  expect(api.session!.profiles[0]!.account).toBe(api.session!.acting!.account);
  expect(api.store.account("1")!.display_name).toBe("Alex");
});

test("nothing is sent without a change", async () => {
  const { editor } = await start();
  editor.set("fields", [
    { name: "Site", value: "a.test" },
    { name: "", value: " " },
  ]);
  for (const section of ["profile", "reach", "posts", "home"] as const) {
    expect(await editor.save(section)).toBe(true);
  }
  expect(changes()).toEqual([]);
});

test("empty texts, rows and choices clear what was there", async () => {
  const { editor } = await start();
  editor.set("name", "");
  editor.set("fields", [{ name: "", value: "" }]);
  editor.set("avatar", "");
  await editor.save("profile");
  expect(changes().map(({ method, path }) => [method, path])).toEqual([
    ["PATCH", UPDATE],
    ["DELETE", "/api/v1/profile/avatar"],
  ]);
  expect(account).toMatchObject({ display_name: "", avatar_static: "" });
  expect(account.source.fields).toEqual([]);
  expect(editor.changed("profile")).toEqual([]);
  editor.set("language", "");
  editor.set("quotes", "manual");
  await editor.save("posts");
  editor.set("order", "original");
  await editor.save("home");
  expect(
    changes()
      .slice(2)
      .map(({ body }) => body),
  ).toEqual([
    { source: { language: null, quote_policy: null } },
    { source: { home_order: "original" } },
  ]);
  expect(editor.get("quotes")).toBe("manual");
});

test("rows without any text are left out", async () => {
  const { editor } = await start();
  const site = { name: "Site", value: "" };
  editor.set("fields", [
    { name: " ", value: "" },
    site,
    { name: "", value: "" },
  ]);
  await editor.save("profile");
  expect(forms()).toEqual([
    ["fields_attributes[0][name]", "fields_attributes[0][value]"],
  ]);
  expect(account.source.fields).toEqual([site]);
  expect(editor.get("fields")).toEqual([site]);
});

test("rules belong to the profile and habits to the member", async () => {
  const { editor } = await start();
  editor.set("locked", true);
  editor.set("indexable", true);
  editor.set("privacy", "private");
  await editor.save("reach");
  await editor.save("posts");
  expect(changes().map(({ body }) => body)).toEqual([
    { locked: true, indexable: true },
    { source: { privacy: "private" } },
  ]);
});

test("a failure keeps what was typed", async () => {
  const { editor } = await start();
  editor.set("note", "Three");
  const picture = file();
  editor.set("header", picture);
  for (const [answer, kind] of [
    [() => json({}, 422), "refused"],
    [() => json({}, 507), "full"],
    [() => json({}, 403), "denied"],
    [lost, "unreachable"],
  ] as const) {
    instead = ({ method }) => (method === "PATCH" ? answer() : undefined);
    await expect(editor.save("profile")).rejects.toMatchObject({ kind });
    expect(editor.busy).toBeUndefined();
    expect(editor.get("note")).toBe("Three");
    expect(editor.get("header")).toBe(picture);
  }
  instead = () => undefined;
  expect(await editor.save("profile")).toBe(true);
  expect(account.source.note).toBe("Three");
});

test("a removal that fails stays open and the rest is saved", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  editor.set("avatar", "");
  instead = ({ method }) => (method === "DELETE" ? empty(503) : undefined);
  await expect(editor.save("profile")).rejects.toMatchObject({
    kind: "unreachable",
  });
  expect(editor.changed("profile")).toEqual(["avatar"]);
  instead = () => undefined;
  await editor.save("profile");
  expect(changes().map(({ method }) => method)).toEqual([
    "PATCH",
    "DELETE",
    "DELETE",
  ]);
  expect(account.avatar_static).toBe("");
});

test("what a colleague has changed elsewhere stays", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  elsewhere({ locked: true }, { note: "Theirs" });
  expect(await editor.save("profile")).toBe(true);
  expect(forms()).toEqual([["display_name"]]);
  expect(editor.get("note")).toBe("Theirs");
  expect(editor.get("locked")).toBe(true);
});

test("nobody replaces the change of a colleague unseen", async () => {
  const { editor } = await start();
  const picture = file();
  editor.set("name", "Alexa");
  editor.set("note", "Mine");
  editor.set("avatar", picture);
  elsewhere(
    { display_name: "Alexis", avatar_static: "/media/theirs" },
    { note: "Mine" },
  );
  expect(await editor.save("profile")).toBe(false);
  expect(editor.newer).toEqual(["name", "avatar"]);
  expect(changes()).toEqual([]);
  expect(editor.get("name")).toBe("Alexa");
  // Their version can be taken over and given up again.
  const mine = editor.drop(editor.newer);
  expect(editor.newer).toEqual([]);
  expect(editor.get("name")).toBe("Alexis");
  expect(editor.get("avatar")).toBe("/media/theirs");
  editor.restore(mine);
  expect(editor.get("name")).toBe("Alexa");
  // A third version is news again. Whoever has seen it can go on.
  elsewhere({ display_name: "Sascha" });
  expect(await editor.save("profile")).toBe(false);
  expect(editor.newer).toEqual(["name"]);
  expect(await editor.save("profile")).toBe(true);
  expect(forms()).toEqual([["display_name", "avatar"]]);
  expect(account.display_name).toBe("Alexa");
});

test("another section does not hide the change of a colleague", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  editor.set("privacy", "unlisted");
  elsewhere({ display_name: "Alexis" });
  expect(await editor.save("posts")).toBe(true);
  // This time it arrives with the answer to a change.
  editor.set("note", "Mine");
  editor.set("order", "original");
  instead = ({ method }) => {
    if (method === "PATCH") elsewhere({}, { note: "Theirs" });
    return undefined;
  };
  expect(await editor.save("home")).toBe(true);
  instead = () => undefined;
  expect(await editor.save("profile")).toBe(false);
  expect(editor.newer).toEqual(["name", "note"]);
  expect(forms().filter(Boolean)).toEqual([]);
  // Whoever has read that can save something else first.
  editor.set("locked", true);
  expect(await editor.save("reach")).toBe(true);
  expect(editor.newer).toEqual(["name", "note"]);
  expect(await editor.save("profile")).toBe(true);
  expect(editor.newer).toEqual([]);
  expect(account.source.note).toBe("Mine");
});

test("what somebody has taken back follows the others", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  editor.set("name", "Alex");
  editor.set("fields", [{ name: "Site", value: "b.test" }]);
  editor.set("fields", [{ name: "Site", value: "a.test" }]);
  editor.set("avatar", "");
  editor.set("order", "original");
  elsewhere(
    { display_name: "Alexis", avatar_static: "/media/theirs" },
    { fields: [] },
  );
  await editor.save("home");
  editor.set("avatar", "/media/0");
  expect(editor.changed("profile")).toEqual([]);
  expect(editor.get("name")).toBe("Alexis");
  expect(editor.get("fields")).toEqual([]);
  expect(editor.get("avatar")).toBe("/media/theirs");
});

test("a lost answer is no change of somebody else", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  editor.set("avatar", file());
  instead = (call) => {
    if (call.method !== "PATCH") return undefined;
    respond(call);
    return lost();
  };
  await expect(editor.save("profile")).rejects.toMatchObject({
    kind: "unreachable",
  });
  instead = () => undefined;
  expect(await editor.save("profile")).toBe(true);
  expect(forms()).toEqual([["display_name", "avatar"], ["avatar"]]);
  // From here on another image is somebody else's.
  editor.set("avatar", file());
  elsewhere({ avatar_static: "/media/theirs" });
  expect(await editor.save("profile")).toBe(false);
});

test("what somebody types during a request is not lost", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  editor.set("note", "Three");
  instead = (call) => {
    if (call.method === "PATCH") editor.set("note", "Three and four");
    return undefined;
  };
  expect(await editor.save("profile")).toBe(true);
  expect(editor.get("note")).toBe("Three and four");
  expect(editor.changed("profile")).toEqual(["note"]);
  // Nobody else has changed it.
  instead = () => undefined;
  expect(await editor.save("profile")).toBe(true);
  expect(account.source.note).toBe("Three and four");
});

test("going back to the old text during a request is a change again", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  instead = ({ method }) => {
    if (method === "PATCH") editor.set("name", "Alex");
    return undefined;
  };
  expect(await editor.save("profile")).toBe(true);
  expect(editor.get("name")).toBe("Alex");
  expect(editor.changed("profile")).toEqual(["name"]);
  instead = () => undefined;
  expect(await editor.save("profile")).toBe(true);
  expect(account.display_name).toBe("Alex");
  // The same after a failure is none.
  editor.set("name", "Alexa");
  instead = ({ method }) => {
    if (method !== "PATCH") return undefined;
    editor.set("name", "Alex");
    return lost();
  };
  await expect(editor.save("profile")).rejects.toMatchObject({
    kind: "unreachable",
  });
  expect(editor.changed("profile")).toEqual([]);
});

test("giving up one change leaves the others", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  editor.set("avatar", "");
  elsewhere({ display_name: "Alexis", avatar_static: "/media/theirs" });
  expect(await editor.save("profile")).toBe(false);
  editor.drop(["avatar"]);
  expect(editor.newer).toEqual(["name"]);
  expect(editor.get("avatar")).toBe("/media/theirs");
  expect(editor.changed("profile")).toEqual(["name"]);
});

test("without a look at the profile nothing is sent", async () => {
  const { editor } = await start();
  editor.set("name", "Alexa");
  instead = ({ path }) => (path === VERIFY ? json({}, 404) : undefined);
  await expect(editor.save("profile")).rejects.toMatchObject({
    kind: "missing",
  });
  expect(changes()).toEqual([]);
  expect(editor.get("name")).toBe("Alexa");
});

test("flaws count like Fedis and name their place", () => {
  const limits = {
    ...{
      max_display_name_length: 2,
      max_note_length: 3,
      max_profile_fields: 4,
    },
    ...{ profile_field_name_limit: 2, profile_field_value_limit: 1 },
  };
  const fine = {
    name: "🦊🦊",
    note: "a\nb",
    fields: [{ name: "a", value: "" }],
  };
  expect(flaws(fine, limits)).toEqual({});
  const fields = [
    { name: " ", value: "🦊🦊" },
    { name: "", value: "" },
    { name: "abcd", value: "" },
  ];
  expect(flaws({ name: "abc", note: "abcde", fields }, limits)).toEqual({
    ...{ name: 1, note: 2, name0: "unnamed", value0: 1, name2: 2 },
  });
  expect(written(fields)).toEqual([fields[0], fields[2]]);
});

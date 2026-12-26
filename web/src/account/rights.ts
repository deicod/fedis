import type { Rights, Role } from "../api/team.ts";

/**
 * What a member can do, in the order in which people read about it. Fedis asks for
 * all permissions behind an entry. Some do nothing without another one.
 */
const NEEDS = {
  public: ["publish_public"],
  editPublic: ["edit_public"],
  quiet: ["publish_unlisted"],
  editQuiet: ["edit_unlisted"],
  files: ["upload_media"],
  readFollowers: ["read_followers_only"],
  writeFollowers: ["read_followers_only"],
  readPrivate: ["read_direct"],
  writePrivate: ["send_direct", "read_direct"],
  react: ["manage_interactions"],
  boostPublic: ["manage_interactions", "publish_public"],
  boostQuiet: ["manage_interactions", "publish_unlisted"],
  profile: ["edit_profile"],
  follow: ["manage_follows"],
  block: ["manage_blocks"],
  inbox: ["manage_notifications"],
  report: ["submit_reports"],
  invite: ["invite"],
  members: ["manage_memberships"],
  owners: ["transfer_ownership", "manage_memberships"],
  end: ["delete_account"],
} as const satisfies Record<string, readonly string[]>;

export type Ability = keyof typeof NEEDS;
export type Permission = (typeof NEEDS)[Ability][number];

export const ABILITIES = Object.keys(NEEDS) as Ability[];
/** The closed list of Fedis. Each one stands first behind something. */
export const PERMISSIONS = [
  ...new Set(ABILITIES.map((ability) => NEEDS[ability][0])),
] as Permission[];

/** Nobody but an owner has these or can get them as an exception. */
const POWERS: string[] = [
  "invite",
  "manage_memberships",
  "transfer_ownership",
  "delete_account",
];

/** No exception lets an editor write to followers. */
const possible = (role: Role, ability: Ability) =>
  role !== "editor" || ability !== "writeFollowers";

/** The permissions that an exception can change for this role */
export const adjustable = (role: Role) =>
  PERMISSIONS.filter((one) => role === "owner" || !POWERS.includes(one));

/** What somebody can really do. Fedis checks each request again. */
export const abilities = (rights: Rights | null): Ability[] =>
  ABILITIES.filter(
    (ability) =>
      rights &&
      possible(rights.role, ability) &&
      NEEDS[ability].every((one) => rights.permissions.includes(one)),
  );

/**
 * What a permission makes of these rights. If it does nothing right now, `without`
 * names the permissions it waits for.
 */
export function meaning(
  permission: Permission,
  { role, permissions }: Rights,
): { abilities: Ability[]; without: Permission[] } {
  const others = permissions.filter((one) => one !== permission);
  const { added } = compare(
    { role, permissions: others },
    { role, permissions: [...others, permission] },
  );
  if (added.length) return { abilities: added, without: [] };
  const first = ABILITIES.find((one) => NEEDS[one][0] === permission)!;
  return {
    abilities: [first],
    without: NEEDS[first].filter(
      (one) => one !== permission && !permissions.includes(one),
    ),
  };
}

export interface Difference {
  gone: Ability[];
  added: Ability[];
}

export function compare(
  before: Rights | null,
  after: Rights | null,
): Difference {
  const [old, now] = [abilities(before), abilities(after)];
  return {
    gone: old.filter((one) => !now.includes(one)),
    added: now.filter((one) => !old.includes(one)),
  };
}

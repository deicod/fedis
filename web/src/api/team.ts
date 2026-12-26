import type { Profile } from "./entities.ts";
import { type Protected, protect } from "./signing-in.ts";

/** What a member may do for a profile */
export type Rights = Pick<Profile, "role" | "permissions">;
export type Role = Rights["role"];

export interface Member extends Rights {
  membership: string;
  /** Rights that this member has or lacks whatever the role says */
  exceptions: Record<string, boolean>;
  /** The profile that was invited. Null for whoever was there before. */
  invited_as: { account: string; username: string } | null;
  /** False while the login is disabled */
  active: boolean;
  /** Whether this is the person who asks */
  current: boolean;
}

export interface Invitation {
  id: string;
  username: string | null;
  role: Role;
  expires_at: string;
}

/** Only owners see it, and only with a fresh login. */
export interface Roster {
  members: Member[];
  invitations: Invitation[];
  /** There are more than these. */
  more: boolean;
}

/** An invitation as the invited person sees it */
export interface Offer extends Rights {
  id: string;
  profile: string;
  username: string;
  expires_at: string;
}

export type Change = { profile: string } & (
  | { action: "invite"; handle: string; role: Role }
  | {
      action: "change";
      membership: string;
      operation: Role | "transfer" | "remove";
    }
  | {
      action: "exception";
      membership: string;
      permission: string;
      setting: "allow" | "deny" | "inherit";
    }
  | { action: "leave" }
);

/** What a change does to each member it concerns */
export interface Effect {
  changes: {
    /** Null for an invitation */
    membership: string | null;
    before: Rights | null;
    after: Rights | null;
  }[];
  /** Somebody can read private mentions now, also all earlier ones. */
  opens_private_messages: boolean;
}

const team = <T>(body: object, own: Protected) =>
  protect<T>("/team", body, own);

export const list = (profile: string, own: Protected) =>
  team<Roster>({ action: "list", profile }, own);

/** The invitations of whoever has signed in. The login may be older. */
export const inbox = (own: Protected) =>
  team<Offer[]>({ action: "inbox" }, own);

export const accept = (invitation: string, own: Protected) =>
  team<{ membership: string }>({ action: "accept", invitation }, own);

export const withdraw = (profile: string, invitation: string, own: Protected) =>
  team<void>({ action: "withdraw", profile, invitation }, own);

/** Fedis makes the change, tells what it does and undoes it. */
export const preview = (change: Change, own: Protected) =>
  team<Effect>({ ...change, preview: true }, own);

export const apply = (change: Change, own: Protected) =>
  team<Effect>(change, own);

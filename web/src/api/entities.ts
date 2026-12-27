/** The parts of the Mastodon v5.0.4 entities that Fedis sends and this client reads. */

export interface Account {
  id: string;
  username: string;
  /** Contains the server for remote people only. */
  acct: string;
  uri: string;
  url: string;
  display_name: string;
  /** Untrusted HTML */
  note: string;
  avatar: string;
  avatar_static: string;
  avatar_description?: string | null;
  header: string;
  header_static: string;
  fields: { name: string; value: string; verified_at: string | null }[];
  locked: boolean;
  bot: boolean;
  /** Moderators here have limited who finds this person. */
  limited?: boolean;
  created_at?: string;
  /** Fedis omits counts it has not learned from the remote server yet. */
  followers_count?: number;
  following_count?: number;
  statuses_count?: number;
}

/** The acting profile. Only its members see how they usually write. */
export interface Credentials extends Account {
  source: {
    privacy: Status["visibility"];
    sensitive: boolean;
    language: string | null;
    quote_policy: "public" | "nobody" | null;
    /** Fedis extension: which time sorts a boost in home */
    home_order: "activity" | "original";
    /** The bio as somebody wrote it */
    note: string;
    fields: { name: string; value: string }[];
    /** Whether searches find the public posts */
    indexable: boolean;
  };
  /** Whether searches find words of the bio */
  discoverable: boolean;
  /** What the person can do as staff. Its bits are those of the reference. */
  role?: { permissions: string };
}

export interface Relationship {
  id: string;
  following: boolean;
  requested: boolean;
  followed_by: boolean;
  requested_by: boolean;
  blocking: boolean;
  blocked_by: boolean;
  muting: boolean;
  /** Whether the mute covers alerts as well */
  muting_notifications: boolean;
  /** Without an end the mute lasts until somebody takes it back. */
  muting_expires_at: string | null;
  /** The acting profile gets an alert about each new post. */
  notifying: boolean;
  showing_reblogs: boolean;
}

export interface Attachment {
  id: string;
  type: "image" | "gifv" | "video" | "audio" | "unknown";
  url: string;
  preview_url: string | null;
  description: string | null;
  meta: {
    focus?: { x: number; y: number };
    original?: { width?: number; height?: number; duration?: number };
    small?: { width: number; height: number };
  };
}

/** What Fedis accepts as a file. Sizes are bytes, durations are seconds. */
export interface FileLimits {
  /** The length of a description */
  description_limit: number;
  image_size_limit: number;
  /** Pixels of an image */
  image_matrix_limit: number;
  /** Fedis extension: pixels of its longer side */
  image_max_dimension: number;
  audio_size_limit: number;
  /** Fedis extension */
  audio_duration_limit: number;
  /** Pixels of one frame. All limits for video hold for animations as well. */
  video_matrix_limit: number;
  /** Frames per second */
  video_frame_rate_limit: number;
  /** Fedis extension */
  video_duration_limit: number;
  /** Fedis extension */
  video_frame_limit: number;
}

/** How much text a profile can hold, in characters */
export interface ProfileLimits {
  max_display_name_length: number;
  max_note_length: number;
  max_profile_fields: number;
  profile_field_name_limit: number;
  profile_field_value_limit: number;
}

/** What Fedis accepts as a poll. Durations are seconds. */
export interface PollLimits {
  max_options: number;
  max_characters_per_option: number;
  min_expiration: number;
  max_expiration: number;
}

export interface Poll {
  id: string;
  /** People can choose several answers. */
  multiple: boolean;
  expires_at: string;
  expired: boolean;
  votes_count: number;
  voters_count: number | null;
  /** The author can hide the votes of each answer until the end. */
  options: { title: string; votes_count: number | null }[];
  /** Only for the signed-in reader */
  voted?: boolean;
  own_votes?: number[];
}

export interface Card {
  url: string;
  title: string;
  description: string;
  image: string | null;
  width: number;
  height: number;
  provider_name: string;
}

/** Everything about a post that does not lead to another entity. */
interface StatusCore {
  id: string;
  uri: string;
  url: string | null;
  created_at: string;
  edited_at: string | null;
  /** Untrusted HTML */
  content: string;
  spoiler_text: string;
  sensitive: boolean;
  language: string | null;
  visibility: "public" | "unlisted" | "private" | "direct";
  media_attachments: Attachment[];
  mentions: { id: string; username: string; acct: string; url: string }[];
  tags: { name: string; url: string }[];
  poll: Poll | null;
  in_reply_to_id: string | null;
  in_reply_to_account_id: string | null;
  replies_count: number;
  reblogs_count: number;
  favourites_count: number;
  quotes_count: number;
  /** Only for the signed-in reader */
  favourited?: boolean;
  reblogged?: boolean;
  bookmarked?: boolean;
  card?: Card | null;
  quote_approval: {
    automatic: string[];
    manual: string[];
    /** What happens if this reader quotes the post. Nobody knows an unknown rule. */
    current_user: "automatic" | "manual" | "unknown" | "denied";
  };
}

/** What a profile can do with a post again and again */
export type Reaction = "favourited" | "reblogged" | "bookmarked";

type QuoteState =
  | "pending"
  | "accepted"
  | "rejected"
  | "revoked"
  | "unauthorized"
  /** It comes along, but the reader has muted its author. */
  | "muted_account";
export type Decision = "approve" | "deny" | "revoke";

/** Before an approval only somebody who can decide sees the quoted post. */
interface Quote<Target> {
  state: QuoteState;
  quoted_status: Target | null;
  /** Fedis extension: what this member can decide as the author of that post */
  decisions?: Decision[];
}

export interface Status extends StatusCore {
  account: Account;
  reblog: Status | null;
  quote?: Quote<Status>;
}

/** A status in the store. It names other entities by ID. */
export interface Post extends StatusCore {
  account: string;
  reblog: string | null;
  /** Absent if there is none or if only a quoted copy is known */
  quote?: Quote<string>;
}

/** What Fedis reports in the inbox */
export type AlertType =
  | "follow"
  | "follow_request"
  | "mention"
  | "status"
  | "quote"
  | "reblog"
  | "favourite"
  | "moderation_warning"
  | "admin.report"
  | "admin.sign_up";

/** Alerts about the same thing, or a single one */
export interface AlertGroup {
  group_key: string;
  type: AlertType;
  notifications_count: number;
  most_recent_notification_id: string;
  latest_page_notification_at: string;
  /** Up to eight people, the latest first */
  sample_account_ids: string[];
  status_id?: string;
  /** A decision about the own profile, in the words of the reference */
  moderation_warning?: { action: string };
  report?: { id: string };
}

export interface Revision {
  created_at: string;
  content: string;
  spoiler_text: string;
  sensitive: boolean;
  language: string | null;
  media_attachments: Attachment[];
  poll: Poll | null;
}

export interface Tag {
  name: string;
  /** Only for somebody who acts for a profile */
  following?: boolean;
}

export interface Instance {
  domain: string;
  title: string;
  description: string;
  version: string;
  contact: { email: string; account: Account | null };
  languages: string[];
  rules: { id: string; text: string }[];
  registrations: { enabled: boolean; url?: string };
  configuration: {
    accounts: ProfileLimits;
    statuses: {
      max_characters: number;
      /** The length of a longer link */
      characters_reserved_per_url: number;
      /** Fedis extension: the length of a warning */
      max_spoiler_characters: number;
      /** 0 on a server that stores no files */
      max_media_attachments: number;
    };
    /** Absent on a server that stores no files */
    media_attachments?: FileLimits;
    polls: PollLimits;
    urls: { streaming: string };
    /** Absent on a server that sends no alerts to devices */
    vapid?: { public_key: string };
  };
}

/** A profile this person can act for. */
export interface Profile {
  membership: string;
  account: Account;
  role: "editor" | "manager" | "owner";
  /** For display only. Fedis checks every request again. */
  permissions: string[];
}

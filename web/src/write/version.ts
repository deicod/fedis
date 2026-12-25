import type { Post } from "../api/entities.ts";
import type { Source } from "../api/reading.ts";
import type { Changes } from "../api/writing.ts";
import { posed, type Question, sameChoices, samePoll } from "./question.ts";

/** Everything about a post that an edit can change */
export interface Version {
  /** Tells versions apart. Null until the first edit. */
  edited_at: string | null;
  text: string;
  warning: string;
  sensitive: boolean;
  /** Empty if the post names none */
  language: string;
  /** Without an ID a file has not arrived yet. */
  files: { id: string | undefined; description: string }[];
  poll: Question | undefined;
}

/** A published post that somebody edits */
export interface Edited {
  id: string;
  /** What the edit began with. Only differences from it are saved. */
  opened: Version;
  /** What Fedis was asked to save without a usable answer */
  sent?: Version | undefined;
}

export const versionOf = (post: Post, source: Source): Version => ({
  edited_at: post.edited_at,
  // A text field has no other line breaks.
  text: source.text.replace(/\r\n?/g, "\n"),
  warning: source.spoiler_text,
  sensitive: post.sensitive,
  language: post.language ?? "",
  files: post.media_attachments.map(({ id, description }) => ({
    ...{ id, description: description ?? "" },
  })),
  poll: post.poll
    ? {
        choices: post.poll.options.map(({ title }) => title),
        multiple: post.poll.multiple,
        // After the end nobody can tell any more.
        hidden: post.poll.options.some((one) => one.votes_count === null),
        duration: 0,
        ends: post.poll.expires_at,
      }
    : undefined,
});

/** What Fedis has to change. Other members can change the rest meanwhile. */
export function changes(before: Version, after: Version): Changes {
  const { text, warning, sensitive, language, poll } = after;
  const files = after.files.map(({ id, description }) => ({
    ...{ id: id!, description },
  }));
  return {
    ...(text !== before.text && { status: text }),
    ...(warning !== before.warning && { spoiler_text: warning }),
    ...(sensitive !== before.sensitive && { sensitive }),
    ...(language !== before.language && { language }),
    ...(!sameFiles(files, before.files) && {
      media_ids: files.map(({ id }) => id),
      media_attributes: files,
    }),
    ...(!sameQuestion(poll, before.poll) && {
      poll: poll ? posed(poll) : null,
    }),
  };
}

export const differ = (before: Version, after: Version) =>
  Object.keys(changes(before, after)).length > 0;

/** Whether an edit deletes the votes. New answers or another mode do. */
export const losesVotes = (before: Version, after: Version) =>
  !!before.poll && !(after.poll && sameChoices(before.poll, after.poll));

/**
 * What the post has from an edit without an answer, or undefined if that has not
 * arrived. Fedis removes some parameters of links. Such a text counts as it is
 * there now, so the next edit sends it again, which changes nothing.
 */
export function arrived(
  { opened, sent }: Pick<Edited, "opened" | "sent">,
  post: Post,
  source: Source,
): Version | undefined {
  const now = versionOf(post, source);
  if (!sent || !now.edited_at) return undefined;
  const changed = changes(opened, sent);
  // A poll that kept its end has no duration that began with the edit.
  const end = sent.poll?.duration ? undefined : sent.poll?.ends;
  const all =
    (!("status" in changed) ||
      (now.text !== opened.text && isFiltered(now.text, sent.text))) &&
    (!("spoiler_text" in changed) || now.warning === sent.warning) &&
    (!("sensitive" in changed) || now.sensitive === sent.sensitive) &&
    (!("language" in changed) || now.language === sent.language) &&
    (!("media_ids" in changed) || sameFiles(now.files, sent.files)) &&
    (!("poll" in changed) ||
      samePoll(
        { poll: post.poll, created_at: now.edited_at },
        changed.poll ?? undefined,
        end,
      ));
  if (!all) return undefined;
  const text = "status" in changed ? now.text : sent.text;
  return { ...sent, text, edited_at: now.edited_at };
}

const LINKS = /(https?:\/\/[^\s?#]*)(?:\?([^\s#]*))?/gi;

/** Whether a text differs only by parameters that its links have lost */
function isFiltered(text: string, sent: string): boolean {
  const bare = (one: string) => one.replace(LINKS, "$1");
  const parameters = (one: string) =>
    [...one.matchAll(LINKS)].map(([, , query]) => query?.split("&") ?? []);
  const before = parameters(sent);
  return (
    bare(text) === bare(sent) &&
    parameters(text).every((rest, at) =>
      rest.every((one) => before[at]!.includes(one)),
    )
  );
}

const sameFiles = (one: Version["files"], other: Version["files"]) =>
  one.length === other.length &&
  one.every(
    ({ id, description }, at) =>
      id === other[at]!.id && description === other[at]!.description,
  );

const sameQuestion = (one?: Question, other?: Question) =>
  one === other ||
  (!!one &&
    !!other &&
    sameChoices(one, other) &&
    one.hidden === other.hidden &&
    one.duration === other.duration &&
    one.ends === other.ends);

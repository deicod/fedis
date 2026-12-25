import type { PollLimits, Status } from "../api/entities.ts";
import type { Letter } from "../api/writing.ts";
import { scalars } from "./length.ts";

/** A poll that somebody writes */
export interface Question {
  /** What people can choose. Empty ones do not count. */
  choices: string[];
  /** People can choose several answers. */
  multiple: boolean;
  /** Nobody sees the votes of each answer before the end. */
  hidden: boolean;
  /** How long people can vote, in seconds. 0 keeps the end below. */
  duration: number;
  /** When the poll of a published post ends */
  ends?: string | undefined;
}

/** Why Fedis would refuse a choice */
export interface Flaw {
  /** The field to correct. -1 is the duration at the end. */
  at: number;
  reason: "few" | "twice" | "long" | "ended";
  /** How many characters are too many */
  over: number;
}

const MINUTE = 60;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;
const DURATIONS = [
  ...[5 * MINUTE, 30 * MINUTE, HOUR, 6 * HOUR],
  ...[DAY, 3 * DAY, 7 * DAY, 30 * DAY],
];
/** How many choices fit until the server has told */
const MOST = 4;

export const newQuestion = (): Question => ({
  choices: [],
  multiple: false,
  hidden: false,
  duration: DAY,
});

export const durations = (limits?: PollLimits): number[] =>
  DURATIONS.filter(
    (one) =>
      !limits || (one >= limits.min_expiration && one <= limits.max_expiration),
  );

/** How many fields to show. An empty one waits at the end while more fit. */
export function fields(choices: string[], limits?: PollLimits): number {
  const used = choices.findLastIndex((choice) => choice.trim()) + 1;
  return Math.max(2, used, Math.min(used + 1, limits?.max_options ?? MOST));
}

/** Whether somebody has written a choice */
export const isBegun = ({ choices }: Question) =>
  choices.some((choice) => choice.trim());

const written = ({ choices }: Question) =>
  choices.map((choice) => choice.trim()).filter(Boolean);

/** Whether votes for one still count for the other */
export function sameChoices(one: Question, other: Question): boolean {
  const [mine, theirs] = [written(one), written(other)];
  return (
    one.multiple === other.multiple &&
    mine.length === theirs.length &&
    mine.every((choice, at) => choice === theirs[at])
  );
}

/** How many seconds are left until the poll of a published post ends */
const rest = (ends = "") => Math.ceil((Date.parse(ends) - Date.now()) / 1000);

/** The first thing to correct before Fedis is asked */
export function flaw(
  { choices, duration, ends }: Question,
  limits?: PollLimits,
): Flaw | undefined {
  const texts = choices.map((choice) => choice.trim());
  const most = limits?.max_characters_per_option ?? Infinity;
  const long = texts.findIndex((text) => scalars(text) > most);
  if (long >= 0) {
    return { at: long, reason: "long", over: scalars(texts[long]!) - most };
  }
  const twice = texts.findIndex(
    (text, at) => text && texts.indexOf(text) !== at,
  );
  if (twice >= 0) return { at: twice, reason: "twice", over: 0 };
  if (texts.filter(Boolean).length > 1) {
    return duration || rest(ends) >= (limits?.min_expiration ?? 1)
      ? undefined
      : { at: -1, reason: "ended", over: 0 };
  }
  const open = texts.indexOf("");
  return { at: open < 0 ? texts.length : open, reason: "few", over: 0 };
}

/** What Fedis gets. Spaces around a choice mean nothing. */
export const posed = (question: Question): NonNullable<Letter["poll"]> => ({
  options: written(question),
  expires_in: question.duration || rest(question.ends),
  multiple: question.multiple,
  hide_totals: question.hidden,
});

/**
 * Whether Fedis has made the poll of a post from the letter. After the end
 * nobody can tell any more whether its votes were hidden. An edit can keep the
 * end that the poll had.
 */
export function samePoll(
  { poll, created_at }: Pick<Status, "poll" | "created_at">,
  sent: Letter["poll"],
  end?: string,
): boolean {
  if (!poll || !sent) return !poll === !sent;
  const { options, multiple, expires_at, expired } = poll;
  const wanted = end
    ? Date.parse(end)
    : Date.parse(created_at) + sent.expires_in * 1000;
  const late = (Date.parse(expires_at) - wanted) / 1000;
  const hidden = options.some(({ votes_count }) => votes_count === null);
  return (
    multiple === sent.multiple &&
    options.length === sent.options.length &&
    options.every(({ title }, at) => title === sent.options[at]) &&
    // Fedis counts from the moment it has saved the text.
    Math.abs(late) < MINUTE &&
    (expired || hidden === sent.hide_totals)
  );
}

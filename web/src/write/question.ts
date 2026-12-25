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
  /** How long people can vote, in seconds */
  duration: number;
}

/** Why Fedis would refuse a choice */
export interface Flaw {
  /** The field to correct */
  at: number;
  reason: "few" | "twice" | "long";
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

/** The first thing to correct before Fedis is asked */
export function flaw(
  { choices }: Question,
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
  if (texts.filter(Boolean).length > 1) return undefined;
  const open = texts.indexOf("");
  return { at: open < 0 ? texts.length : open, reason: "few", over: 0 };
}

/** What Fedis gets. Spaces around a choice mean nothing. */
export const posed = ({
  choices,
  multiple,
  hidden,
  duration,
}: Question): NonNullable<Letter["poll"]> => ({
  options: choices.map((choice) => choice.trim()).filter(Boolean),
  expires_in: duration,
  multiple,
  hide_totals: hidden,
});

/**
 * Whether Fedis has made the poll of a post from the letter. After the end
 * nobody can tell any more whether its votes were hidden.
 */
export function samePoll(
  { poll, created_at }: Pick<Status, "poll" | "created_at">,
  sent: Letter["poll"],
): boolean {
  if (!poll || !sent) return !poll === !sent;
  const { options, multiple, expires_at, expired } = poll;
  const duration = (Date.parse(expires_at) - Date.parse(created_at)) / 1000;
  const hidden = options.some(({ votes_count }) => votes_count === null);
  return (
    multiple === sent.multiple &&
    options.length === sent.options.length &&
    options.every(({ title }, at) => title === sent.options[at]) &&
    // Fedis counts from the moment it has saved the text.
    Math.abs(duration - sent.expires_in) < MINUTE &&
    (expired || hidden === sent.hide_totals)
  );
}

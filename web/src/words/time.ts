import type { Language } from "../shell/preferences.svelte.ts";

/** For the one post somebody has opened */
export const exact = (time: string, language: Language): string =>
  new Intl.DateTimeFormat(language, {
    dateStyle: "long",
    timeStyle: "short",
  }).format(new Date(time));

/** For something that seldom changes */
export const day = (time: string, language: Language): string =>
  new Intl.DateTimeFormat(language, { dateStyle: "long" }).format(
    new Date(time),
  );

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
const DAY = 24 * HOUR;

/** A length of time in the largest unit that fits, given in seconds */
export function span(seconds: number, language: Language): string {
  const time = seconds * 1000;
  const [unit, size] =
    time >= DAY
      ? ["day", DAY]
      : time >= HOUR
        ? ["hour", HOUR]
        : ["minute", MINUTE];
  return new Intl.NumberFormat(language, {
    ...{ style: "unit", unit, unitDisplay: "long" },
  }).format(time / size);
}

/** How long ago something was. Something that waits counts its days. */
export function ago(time: string, now: number, language: Language): string {
  const past = Math.max(0, now - Date.parse(time));
  const format = new Intl.RelativeTimeFormat(language, { numeric: "auto" });
  if (past < MINUTE) return format.format(0, "second");
  if (past < HOUR) return format.format(-Math.trunc(past / MINUTE), "minute");
  return past < DAY
    ? format.format(-Math.trunc(past / HOUR), "hour")
    : new Intl.RelativeTimeFormat(language).format(
        -Math.trunc(past / DAY),
        "day",
      );
}

/** Relative within one day in both directions, then a date */
export function when(time: string, now: number, language: Language): string {
  const date = new Date(time);
  const distance = date.getTime() - now;
  const size = Math.abs(distance);
  if (size >= DAY) {
    return new Intl.DateTimeFormat(language, {
      day: "numeric",
      month: "short",
      ...(date.getFullYear() !== new Date(now).getFullYear() && {
        year: "numeric",
      }),
    }).format(date);
  }
  const format = new Intl.RelativeTimeFormat(language, { numeric: "auto" });
  if (size < MINUTE) return format.format(0, "second");
  return size < HOUR
    ? format.format(Math.trunc(distance / MINUTE), "minute")
    : format.format(Math.trunc(distance / HOUR), "hour");
}

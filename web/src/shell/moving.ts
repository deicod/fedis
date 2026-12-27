import { tick } from "svelte";
import type { Seen } from "./memory.ts";

/** Lists put each post into an element with its ID, but no quoted one. */
const POST = "[data-id] > article";
const PANE = "#list, #detail";

/** The second pane scrolls by itself. Everywhere else the window does. */
export function scroller(node: Element): Element {
  const pane = node.closest("#detail");
  return pane && getComputedStyle(pane).overflowY === "auto"
    ? pane
    : document.scrollingElement!;
}

/** The point right before a post. It stays there when the post is gone. */
function before(post: Element): Range {
  const point = new Range();
  point.setStartBefore(post);
  point.collapse(true);
  return point;
}

const postsIn = (pane: Element | null | undefined) => [
  ...(pane?.querySelectorAll<HTMLElement>(POST) ?? []),
];

/** The first post after a point. Without one it is the length of the list. */
function after(point: Range, posts: Element[]): number {
  const at = posts.findIndex((post) => point.comparePoint(post, 0) > 0);
  return at < 0 ? posts.length : at;
}

const paneOf = (node: Node | null | undefined) =>
  node instanceof Element ? node.closest(PANE) : null;

/** Where the last post with the focus is or was */
let last: Range | undefined;

/** Call this for each `focusin`. */
export function follow({ target }: FocusEvent): void {
  const post = target instanceof Element && target.closest(POST);
  if (post) last = before(post);
}

/**
 * Measure how far the posts on screen are from the upper edge. The one with the
 * focus comes first, because the reader continues there.
 */
export function onScreen(rows: HTMLElement[]): Seen {
  let at = 0;
  for (let end = rows.length; at < end;) {
    const middle = (at + end) >> 1;
    if (rows[middle]!.getBoundingClientRect().bottom > 0) end = middle;
    else at = middle + 1;
  }
  const found: Seen = [];
  for (const row of rows.slice(Math.min(at, rows.length - 1))) {
    const { top } = row.getBoundingClientRect();
    if (found.length && top >= innerHeight) break;
    const focused = row.contains(document.activeElement);
    found[focused ? "unshift" : "push"]([row.dataset["id"]!, top]);
  }
  return found;
}

/**
 * Whether the focus is on another post than the first of these. Only then
 * measure them again, because rounding adds up.
 */
export function focusMoved(seen: Seen, rows: HTMLElement[]): boolean {
  const row = rows.find((row) => row.contains(document.activeElement));
  return !!row && visible(row) && row.dataset["id"] !== seen[0]?.[0];
}

/**
 * Find an element again after the page has changed. If its post is gone, the
 * next one has taken its place.
 */
export function bookmark(
  element: Element | null,
): () => Element | null | undefined {
  const post = element?.closest(POST);
  if (!post) return () => element;
  const point = before(post);
  return () => {
    if (element!.isConnected) return element;
    const posts = postsIn(paneOf(point.startContainer));
    const at = after(point, posts);
    return posts[at] ?? posts[at - 1];
  };
}

/**
 * Call this before a step and the result after it. If the focus is lost by
 * then, it returns to this element, its neighbor or the title of the page.
 * Whoever has gone on in the meantime keeps it.
 */
export function keepFocus(element: Element): () => Promise<void> {
  const next = bookmark(element);
  const title = element.closest("section")?.querySelector("h1");
  return async () => {
    await tick();
    if (document.activeElement !== document.body) return;
    const found = next();
    const target = found?.isConnected ? found : title;
    if (target instanceof HTMLElement) target.focus({ preventScroll: true });
  };
}

/**
 * Give the focus to the next or the previous post, so Tab continues inside it.
 * Begin with the first one on screen if the focus is somewhere else.
 */
export function move(step: 1 | -1): boolean {
  const { activeElement: active, body } = document;
  const post = active?.closest<HTMLElement>(POST);
  // A post that was deleted took the focus along.
  let lost = active === body ? last : undefined;
  let pane = paneOf(lost ? lost.startContainer : active);
  if (!pane?.checkVisibility()) {
    lost = undefined;
    pane = document.querySelector("#detail") ?? document.querySelector("#list");
  }
  const posts = postsIn(pane);
  const at = post ? posts.indexOf(post) : lost ? after(lost, posts) : -1;
  const near = post ? [post] : [posts[at - 1], posts[at]];
  const next = near.some((one) => one && visible(one))
    ? posts[step < 0 ? at - 1 : post ? at + 1 : at]
    : (posts.find(begins) ?? posts.find(visible));
  if (!next) return false;
  reveal(next);
  next.focus({ preventScroll: true });
  return true;
}

function begins(post: Element): boolean {
  const { top } = post.getBoundingClientRect();
  return top >= 0 && top < innerHeight;
}

function visible(post: Element): boolean {
  const { top, bottom } = post.getBoundingClientRect();
  return bottom > 0 && top < innerHeight;
}

/**
 * Show a post from its beginning, unless all of it is in sight already or
 * nothing else is. The styles know what covers the edges.
 */
function reveal(post: Element): void {
  const box = scroller(post);
  const start =
    Math.max(0, box.getBoundingClientRect().top) +
    parseFloat(getComputedStyle(post).scrollMarginTop);
  const end =
    innerHeight - (parseFloat(getComputedStyle(box).scrollPaddingBottom) || 0);
  const { top, bottom } = post.getBoundingClientRect();
  if (top < start !== bottom > end) box.scrollTop += top - start;
}

/** Use an action of the post with the focus. It carries the key of the action. */
export function act({ key }: KeyboardEvent): boolean {
  const post = document.activeElement?.closest(POST);
  // Only one post in here has actions. An entry of the inbox contains it.
  const action = post?.querySelector<HTMLElement>(`[data-key="${key}"]`);
  action?.click();
  return !!action;
}

/**
 * Open the post with the focus. Inside it Enter belongs to links and buttons.
 * An entry of the inbox marks its link if it does not contain the post itself.
 */
export function openPost({ key }: KeyboardEvent): boolean {
  const { activeElement: active } = document;
  const post = active?.closest(POST);
  const link = post?.querySelector<HTMLAnchorElement>(
    "a:has(> time), a[data-open]",
  );
  if (!link || (key === "Enter" && post !== active)) return false;
  // The conversation of the chosen post is already here.
  const here = link.href === location.href && link.closest("#detail");
  if (!here) link.click();
  return true;
}

import type { Link } from "./links.ts";

interface Policy {
  createHTML(html: string): string;
}

const { trustedTypes } = globalThis as {
  trustedTypes?: { createPolicy(name: string, rules: Policy): Policy };
};
const rules: Policy = { createHTML: disarm };
/** Only for the parser below, which copies from an inert document */
const policy = trustedTypes?.createPolicy("fedis-html", rules) ?? rules;

/**
 * Chromium and WebKit report a violation of the policy for each style attribute
 * they parse, even in an inert document. Text and the value of an attribute
 * read a character reference as its letter, but the name of one does not.
 */
export function disarm(html: string): string {
  return html.replace(
    /s(?=tyle\s*=)/gi,
    (letter) => `&#${letter.charCodeAt(0)};`,
  );
}

/** What each element becomes. Of all others only the contents remain. */
const KEPT = new Map<string, keyof HTMLElementTagNameMap>([
  ["p", "p"],
  ["div", "div"],
  ["br", "br"],
  ["ul", "ul"],
  ["ol", "ol"],
  ["li", "li"],
  ["blockquote", "blockquote"],
  ["pre", "pre"],
  ["code", "code"],
  ["em", "em"],
  ["i", "em"],
  ["strong", "strong"],
  ["b", "strong"],
  ["del", "del"],
  ["s", "del"],
  ...["h1", "h2", "h3", "h4", "h5", "h6"].map((name) => [name, "p"] as const),
]);
/** Their contents are no text of the post. */
const DROPPED =
  "script, style, title, template, noscript, noembed, noframes, iframe, object, textarea, select";
const CONTAINERS = "blockquote, ul, ol";
const BLOCKS = `${CONTAINERS}, p, div, li, pre, h1, h2, h3, h4, h5, h6`;
/** Quotes and lists inside each other, so that the innermost keeps its width */
const NESTED = 4;
/** Below this many elements inside each other only the text remains. */
const DEEPEST = 100;

/**
 * Parse untrusted HTML without loading or running anything and rebuild it from
 * new elements. The target of a link is the only attribute that is read.
 */
export function rebuild(
  html: string,
  lead: (address: string | null, text: string) => Link | undefined,
): DocumentFragment {
  const template = document.createElement("template");
  // A fragment has no properties that a name inside it could replace.
  template.innerHTML = policy.createHTML(html);
  const result = document.createDocumentFragment();
  copy(template.content, result, 0, 0);
  return result;

  function copy(from: Node, to: Node, depth: number, nested: number): void {
    if (depth > DEEPEST) {
      room(to).append(from.textContent ?? "");
      return;
    }
    for (const node of from.childNodes) {
      if (node instanceof Text) {
        // Line breaks between paragraphs are no text.
        const between = block(node.previousSibling) || block(node.nextSibling);
        if (!between || node.data.trim()) room(to).append(node.data);
        continue;
      }
      // A form can hide its own properties behind the names of its fields.
      if (!(node instanceof HTMLElement) || node instanceof HTMLFormElement) {
        continue;
      }
      if (node.matches(DROPPED)) continue;
      const link =
        node instanceof HTMLAnchorElement &&
        lead(node.getAttribute("href"), node.textContent);
      if (link) {
        room(to).append(anchor(link));
        continue;
      }
      const container = node.matches(CONTAINERS);
      const name = KEPT.get(node.localName);
      if (!name || (container && nested === NESTED)) {
        copy(node, to, depth + 1, nested);
        continue;
      }
      const item = name === "li";
      const element = document.createElement(item && !list(to) ? "div" : name);
      (item ? to : room(to)).appendChild(element);
      copy(node, element, depth + 1, nested + Number(container));
    }
  }
}

/** The text of a post in one line without its links */
export function excerpt(html: string): string {
  const text = rebuild(html, () => undefined);
  for (const node of text.querySelectorAll(`${BLOCKS}, br`)) node.after(" ");
  return text.textContent.replace(/\s+/g, " ").trim();
}

const block = (node: Node | null) =>
  node instanceof HTMLElement && node.matches(BLOCKS);

const list = (node: Node) =>
  node instanceof HTMLUListElement || node instanceof HTMLOListElement;

/** A list holds nothing but items. */
const room = (to: Node) =>
  (list(to) ? to.appendChild(document.createElement("li")) : to) as ParentNode;

export function anchor({ href, text, host }: Link): HTMLAnchorElement {
  const link = document.createElement("a");
  link.href = href;
  // Controls for the direction in the text must not move the host.
  const said = document.createElement("bdi");
  said.append(text);
  link.append(said);
  if (host) {
    const place = document.createElement("small");
    place.append(`(${host})`);
    link.append(" ", place);
  }
  return link;
}

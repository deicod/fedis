import { type Link, web } from "./links.ts";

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
  linkText = false,
): DocumentFragment {
  const template = document.createElement("template");
  // A fragment has no properties that a name inside it could replace.
  template.innerHTML = policy.createHTML(html);
  const result = document.createDocumentFragment();
  copy(template.content, result, 0, 0, linkText);
  return result;

  function copy(
    from: Node,
    to: Node,
    depth: number,
    nested: number,
    linkText: boolean,
  ): void {
    if (depth > DEEPEST) {
      room(to).append(from.textContent ?? "");
      return;
    }
    for (const node of from.childNodes) {
      if (node instanceof Text) {
        // Line breaks between paragraphs are no text.
        const between = block(node.previousSibling) || block(node.nextSibling);
        if (!between || node.data.trim()) {
          if (linkText) appendLinks(room(to), node.data);
          else room(to).append(node.data);
        }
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
      // Code and the text of a refused anchor keep their original meaning.
      const linkInside = linkText && !node.matches("a, pre, code");
      const container = node.matches(CONTAINERS);
      const name = KEPT.get(node.localName);
      if (!name || (container && nested === NESTED)) {
        copy(node, to, depth + 1, nested, linkInside);
        continue;
      }
      const item = name === "li";
      const element = document.createElement(item && !list(to) ? "div" : name);
      (item ? to : room(to)).appendChild(element);
      copy(node, element, depth + 1, nested + Number(container), linkInside);
    }
  }

  function appendLinks(to: ParentNode, text: string) {
    let done = 0;
    for (const { index, address } of addresses(text)) {
      const link = lead(address, address);
      if (!link) continue;
      to.append(text.slice(done, index), anchor(link));
      done = index + address.length;
    }
    to.append(text.slice(done));
  }
}

/** Never part of an address, as in fedis.text_html of the server */
const OUTSIDE =
  '\\s\\p{Cc}<>"\\\\`“”„«»「」『』【】《》〈〉（）\\u200B\\u200E\\u200F\\u2028-\\u202E\\u2060-\\u206F\\uFEFF';
/** Part of an address only if more of it follows */
const STOPS = ".,;:!?'’…。、，．！？；：";
const LETTER = `[^\\p{P}$+=|~^${OUTSIDE}]`;
const LABEL = `${LETTER}+(?:-+${LETTER}+)*`;
/** Nothing is a link if only a part of what looks like the host is one. */
const HOST = new RegExp(
  `(?<![-a-zA-Z0-9_@./\\u00C0-\\u024F])[hH][tT][tT][pP][sS]?://(?:${LABEL}\\.)+(?![0-9])${LABEL}(?:\\.(?=/))?(?::[1-9][0-9]{0,4})?(?![-_@%]|[.:]?${LETTER})`,
  "gu",
);
const REST = new RegExp(`[/?#][^${OUTSIDE}]*`, "uy");

function* addresses(text: string) {
  let done = 0;
  for (const { 0: host, index } of text.matchAll(HOST)) {
    if (index < done) continue;
    REST.lastIndex = index + host.length;
    const address = host + trim(REST.exec(text)?.[0] ?? "");
    if (!web(address)) continue;
    done = index + address.length;
    yield { index, address };
  }
}

/**
 * The HTML of a plain text with paragraphs, in which addresses become links.
 * Fedis does the same with the long texts of an instance as soon as they are
 * saved. Everything else that others send comes as HTML.
 */
export function paragraphs(text: string): string {
  let html = "";
  for (const part of text.replace(/\r\n?/g, "\n").split(/\n[ \t]*\n\s*/)) {
    let done = 0;
    let inside = "";
    for (const { index, address } of addresses(part)) {
      inside += escape(part.slice(done, index));
      inside += `<a href="${escape(address)}">${escape(address)}</a>`;
      done = index + address.length;
    }
    inside += escape(part.slice(done));
    if (inside.trim()) html += `<p>${inside.replace(/\n/g, "<br>")}</p>`;
  }
  return html;
}

/**
 * What follows the host of an address. Some signs belong to it only if more of
 * it follows, and a closing bracket needs its counterpart.
 */
function trim(rest: string): string {
  const open: string[] = [];
  let end = 1;
  for (let at = 1; at < rest.length; at++) {
    const sign = rest[at]!;
    const pair = ")]}".indexOf(sign);
    if ("([{".includes(sign)) open.push(sign);
    else if (pair >= 0) {
      const counterpart = open.lastIndexOf("([{"[pair]!);
      if (counterpart < 0) break;
      open.length = counterpart;
      end = at + 1;
    } else if (!STOPS.includes(sign)) end = at + 1;
  }
  // Without a path nothing but the host remains.
  return end > 1 || rest[0] === "/" ? rest.slice(0, end) : "";
}

const escape = (text: string) =>
  text.replace(/[&<>"]/g, (sign) => `&#${sign.charCodeAt(0)};`);

/** A plain text as something to show like a post */
export const plain = (text: string) => ({
  content: paragraphs(text),
  language: null,
  mentions: [],
  tags: [],
});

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

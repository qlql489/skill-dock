// Safe Markdown rendering & link handling for WebView panes.
// Strips active HTML/SVG/style payloads and javascript:/file: URIs before
// mounting parsed Markdown into the DOM, and opens external links explicitly.

import { marked } from "marked";
import { api } from "./api";
import { toast } from "./toast";

const FORBIDDEN_ELEMENTS =
  "script, style, iframe, object, embed, link, meta, base, form, svg, math";

const SAFE_EXTERNAL_SCHEME = /^(https?:|mailto:)/i;
const SAFE_DATA_IMAGE = /^data:image\/(?:png|jpe?g|gif|webp);base64,/i;
const HAS_SCHEME = /^[a-z][a-z0-9+.-]*:/i;

function normalizeUri(raw: string): string {
  // Strip ASCII control characters & whitespace that browsers ignore when sniffing schemes.
  return raw.replace(/[\u0000-\u0020\u007f]/g, "");
}

function isAllowedUri(attrName: string, rawValue: string): boolean {
  const cleaned = normalizeUri(rawValue);
  if (!cleaned) return false;
  if (!HAS_SCHEME.test(cleaned)) {
    // Relative path or fragment — allowed unless protocol-relative `//...`
    return !cleaned.startsWith("//");
  }
  if (SAFE_EXTERNAL_SCHEME.test(cleaned)) return true;
  if (attrName === "src" && SAFE_DATA_IMAGE.test(cleaned)) return true;
  return false;
}

/** Parse Markdown into a sanitized DocumentFragment safe for DOM insertion. */
export function renderSafeMarkdown(markdown: string): DocumentFragment {
  const template = document.createElement("template");
  let html = "";
  try {
    html = marked.parse(markdown, { async: false }) as string;
  } catch {
    template.content.append(document.createTextNode(markdown));
    return template.content;
  }
  if (!html) {
    template.content.append(document.createTextNode(markdown));
    return template.content;
  }

  template.innerHTML = html;

  for (const el of template.content.querySelectorAll(FORBIDDEN_ELEMENTS)) {
    el.remove();
  }

  for (const el of template.content.querySelectorAll<HTMLElement>("*")) {
    for (const attr of Array.from(el.attributes)) {
      const name = attr.name.toLowerCase();
      if (
        name.startsWith("on") ||
        name === "srcdoc" ||
        name === "formaction" ||
        name === "xlink:href" ||
        name === "style"
      ) {
        el.removeAttribute(attr.name);
        continue;
      }
      if (name === "href" || name === "src" || name === "action") {
        if (!isAllowedUri(name, attr.value)) {
          el.removeAttribute(attr.name);
        }
      }
    }
  }

  return template.content;
}

/** Intercept anchor clicks inside a rendered Markdown container so links never
 *  navigate the WebView away or invoke local file execution. */
export function bindSafeMarkdownLinks(container: HTMLElement): void {
  container.addEventListener("click", (event) => {
    const anchor = (event.target as HTMLElement).closest("a");
    if (!anchor) return;
    event.preventDefault();
    const href = anchor.getAttribute("href")?.trim();
    if (!href) return;
    const cleaned = normalizeUri(href);
    if (SAFE_EXTERNAL_SCHEME.test(cleaned)) {
      void api.openPath(href).catch((err) => toast(String(err), "error"));
    }
  });
}

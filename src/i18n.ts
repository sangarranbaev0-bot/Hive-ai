import { EN } from "./i18n.en";

// Interface language without touching every component: static texts are swapped in the page itself.
// Texts with inserted values, messages from the engine and chat content stay as they are.
let lang = "ru";
try { lang = localStorage.getItem("ui_lang") === "en" ? "en" : "ru"; } catch { /* storage unavailable */ }

const orig = new WeakMap<Node, string>();
const wrote = new WeakMap<Node, string>();
const ATTRS = ["placeholder", "title", "aria-label"];
const swap = (s: string) => { const t = s.trim(); return EN[t] ? s.replace(t, EN[t]) : s; };
const skip = (n: Node) => !!(n.parentElement?.closest(".msg, pre, code, textarea, script, style, .xterm-host"));

function text(n: Text) {
  const cur = n.nodeValue ?? "";
  if (wrote.get(n) === cur) return;
  orig.set(n, cur);
  wrote.delete(n);
  if (lang === "en" && !skip(n)) {
    const e = swap(cur);
    if (e !== cur) { wrote.set(n, e); n.nodeValue = e; }
  }
}

const attrKey = (a: string) => "@" + a;
function attrs(el: Element) {
  for (const a of ATTRS) {
    const cur = el.getAttribute(a);
    if (cur === null) continue;
    const k = attrKey(a);
    const w = (wrote as unknown as WeakMap<Node, Record<string, string>>).get(el) ?? {};
    if (w[k] === cur) continue;
    (orig as unknown as WeakMap<Node, Record<string, string>>).set(el, { ...((orig as unknown as WeakMap<Node, Record<string, string>>).get(el) ?? {}), [k]: cur });
    delete w[k];
    if (lang === "en" && !skip(el)) {
      const e = swap(cur);
      if (e !== cur) { w[k] = e; el.setAttribute(a, e); }
    }
    (wrote as unknown as WeakMap<Node, Record<string, string>>).set(el, w);
  }
}

function walk(root: Node) {
  if (root.nodeType === Node.TEXT_NODE) return text(root as Text);
  if (root.nodeType !== Node.ELEMENT_NODE) return;
  attrs(root as Element);
  const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
  for (let n = w.nextNode(); n; n = w.nextNode()) n.nodeType === Node.TEXT_NODE ? text(n as Text) : attrs(n as Element);
}

function restore(root: Node) {
  const w = document.createTreeWalker(root, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
  for (let n: Node | null = w.currentNode; n; n = w.nextNode()) {
    if (n.nodeType === Node.TEXT_NODE) {
      if (wrote.has(n) && orig.has(n)) { const o = orig.get(n)!; wrote.delete(n); n.nodeValue = o; }
    } else if (n.nodeType === Node.ELEMENT_NODE) {
      const o = (orig as unknown as WeakMap<Node, Record<string, string>>).get(n);
      const wr = (wrote as unknown as WeakMap<Node, Record<string, string>>).get(n);
      if (o && wr) for (const a of ATTRS) if (wr[attrKey(a)] !== undefined) { (n as Element).setAttribute(a, o[attrKey(a)]); delete wr[attrKey(a)]; }
    }
  }
}

export const getLang = () => lang;

export function setLang(l: "ru" | "en") {
  lang = l;
  try { localStorage.setItem("ui_lang", l); } catch { /* storage unavailable */ }
  document.documentElement.lang = l;
  if (l === "en") walk(document.body); else restore(document.body);
}

export function initI18n() {
  document.documentElement.lang = lang;
  new MutationObserver((ms) => {
    for (const m of ms) {
      if (m.type === "characterData") text(m.target as Text);
      else if (m.type === "attributes") attrs(m.target as Element);
      else m.addedNodes.forEach(walk);
    }
  }).observe(document.body, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ATTRS });
  if (lang === "en") walk(document.body);
}

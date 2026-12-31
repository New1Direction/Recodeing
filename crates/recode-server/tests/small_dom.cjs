"use strict";
// As much of a page as the tests need that run its scripts without a browser: elements and texts that know their
// neighbours, simple selectors, and events that bubble. There is no layout, so every size is 0 and nothing scrolls by
// itself. A real browser runs the same scripts in bench/two-chats.

class Node {
  static DOCUMENT_POSITION_FOLLOWING = 4;
  constructor(nodeName) {
    Object.assign(this, { nodeName, childNodes: [], parentNode: null });
  }
  near(step) {
    const near = this.parentNode?.childNodes ?? [];
    return near[near.indexOf(this) + step] ?? null;
  }
  get localName() {
    return this.nodeName.toLowerCase();
  }
  get nextSibling() {
    return this.near(1);
  }
  get previousSibling() {
    return this.near(-1);
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get lastChild() {
    return this.childNodes.at(-1) ?? null;
  }
  get parentElement() {
    return this.parentNode instanceof Element ? this.parentNode : null;
  }
  get isConnected() {
    let top = this;
    while (top.parentNode) top = top.parentNode;
    return top.nodeName === "#document";
  }
  get textContent() {
    return this.childNodes.map((child) => child.textContent).join("");
  }
  set textContent(text) {
    this.replaceChildren(...(String(text ?? "") === "" ? [] : [new Text(text)]));
  }
  contains(other) {
    for (let one = other; one; one = one.parentNode) if (one === this) return true;
    return false;
  }
  compareDocumentPosition(other) {
    const all = [...(this.isConnected ? topOf(this) : this).all()];
    return all.indexOf(other) > all.indexOf(this) ? Node.DOCUMENT_POSITION_FOLLOWING : 0;
  }
  remove() {
    // As in a browser, what is taken out loses the keys, also when it is put in again somewhere else.
    const page = topOf(this);
    if (page !== this && page.activeElement && this.contains(page.activeElement)) page.activeElement = page.body;
    if (this.parentNode) this.parentNode.childNodes = this.parentNode.childNodes.filter((one) => one !== this);
    this.parentNode = null;
  }
  put(nodes, before) {
    const added = nodes.flatMap((one) => (one.nodeName === "#document-fragment" ? [...one.childNodes] : [one]))
      .map((one) => (one instanceof Node ? one : new Text(one)));
    for (const one of added) {
      one.remove();
      one.parentNode = this;
    }
    this.childNodes.splice(before ? this.childNodes.indexOf(before) : this.childNodes.length, 0, ...added);
  }
  append(...nodes) {
    this.put(nodes, null);
  }
  appendChild(node) {
    this.put([node], null);
    return node;
  }
  prepend(...nodes) {
    this.put(nodes, this.firstChild);
  }
  insertBefore(node, before) {
    this.put([node], before);
    return node;
  }
  before(...nodes) {
    this.parentNode?.put(nodes, this);
  }
  after(...nodes) {
    this.parentNode?.put(nodes, this.nextSibling);
  }
  replaceChildren(...nodes) {
    for (const child of [...this.childNodes]) child.remove();
    this.append(...nodes);
  }
  replaceWith(...nodes) {
    this.before(...nodes);
    this.remove();
  }
  isEqualNode(other) {
    return markup(this) === markup(other);
  }
  /** The elements below this one, in the order of the page. */
  all() {
    return this.childNodes.filter((one) => one instanceof Element).flatMap((one) => [one, ...one.all()]);
  }
  querySelectorAll(selector) {
    return this.all().filter((one) => isMatch(one, selector, this));
  }
  querySelector(selector) {
    return this.all().find((one) => isMatch(one, selector, this)) ?? null;
  }
  // ---- events
  addEventListener(name, run, options) {
    const early = options === true || Boolean(options?.capture);
    ((this.listeners ??= {})[name] ??= []).push({ run, early, once: Boolean(options?.once) });
  }
  removeEventListener(name, run) {
    if (this.listeners?.[name]) this.listeners[name] = this.listeners[name].filter((one) => one.run !== run);
  }
  /** Runs what listens, from the page down and then up again. Gives what the last listener gave. */
  dispatchEvent(event) {
    const path = [];
    for (let one = this; one; one = one.parentNode) path.push(one);
    event.target = this;
    event.composedPath = () => path;
    const down = [...path].reverse().map((at) => [at, true]);
    for (const [at, early] of [...down, ...path.map((one) => [one, false])]) {
      if (event.stopped || (!early && at !== this && !event.bubbles)) break;
      for (const one of [...(at.listeners?.[event.type] ?? [])]) {
        if (one.early !== early || event.stopped === "now") continue;
        if (one.once) at.removeEventListener(event.type, one.run);
        event.currentTarget = at;
        event.result = one.run.call(at, event);
      }
    }
    return event;
  }
}

class Text extends Node {
  constructor(data) {
    super("#text");
    this.data = String(data);
  }
  get textContent() {
    return this.data;
  }
  replaceData(offset, count, data) {
    this.data = this.data.slice(0, offset) + data + this.data.slice(offset + count);
  }
}

class Event {
  constructor(type, more = {}) {
    Object.assign(this, { type, bubbles: false, defaultPrevented: false, stopped: false }, more);
  }
  preventDefault() {
    this.defaultPrevented = true;
  }
  stopPropagation() {
    this.stopped = "here";
  }
  stopImmediatePropagation() {
    this.stopped = "now";
  }
}

/** Attributes that a script reads and writes as a property of the same name. */
const FLAGS = ["hidden", "disabled", "checked", "open", "multiple"];
const VOID = new Set(["AREA", "BASE", "BR", "COL", "EMBED", "HR", "IMG", "INPUT", "LINK", "META", "SOURCE", "TRACK", "WBR"]);
const camel = (name) => name.replace(/-(\w)/g, (_, letter) => letter.toUpperCase());

class Element extends Node {
  constructor(tag) {
    super(tag.toUpperCase());
    Object.assign(this, { className: "", dataset: {}, attributes: {}, scrollTop: 0, scrollLeft: 0, scrollHeight: 0, clientHeight: 0 });
    this.style = { setProperty() {}, removeProperty() {} };
    if (["INPUT", "TEXTAREA"].includes(tag.toUpperCase())) Object.assign(this, { value: "", selectionStart: 0, selectionEnd: 0 });
  }
  get tagName() {
    return this.nodeName;
  }
  get nodeType() {
    return 1;
  }
  get id() {
    return this.attributes.id ?? "";
  }
  set id(id) {
    this.attributes.id = String(id);
  }
  setAttribute(name, value) {
    if (name === "class") this.className = String(value);
    else if (name.startsWith("data-")) this.dataset[camel(name.slice(5))] = String(value);
    else if (FLAGS.includes(name)) this[name] = true;
    else this.attributes[name] = String(value);
    if (["type", "value", "title", "name", "placeholder"].includes(name)) this[name] = String(value);
  }
  getAttribute(name) {
    if (name === "class") return this.className;
    if (name.startsWith("data-")) return this.dataset[camel(name.slice(5))] ?? null;
    if (FLAGS.includes(name)) return this[name] ? "" : null;
    return this.attributes[name] ?? null;
  }
  hasAttribute(name) {
    return this.getAttribute(name) !== null;
  }
  removeAttribute(name) {
    if (name.startsWith("data-")) delete this.dataset[camel(name.slice(5))];
    else if (FLAGS.includes(name)) this[name] = false;
    else delete this.attributes[name];
  }
  get classList() {
    const names = () => this.className.split(/\s+/).filter(Boolean);
    const contains = (name) => names().includes(name);
    const toggle = (name, on = !contains(name)) => {
      if (on !== contains(name)) this.className = (on ? [...names(), name] : names().filter((one) => one !== name)).join(" ");
      return on;
    };
    const each = (on) => (...all) => all.forEach((name) => toggle(name, on));
    return { contains, toggle, add: each(true), remove: each(false) };
  }
  get children() {
    return this.childNodes.filter((one) => one instanceof Element);
  }
  get childElementCount() {
    return this.children.length;
  }
  get firstElementChild() {
    return this.children[0] ?? null;
  }
  get lastElementChild() {
    return this.children.at(-1) ?? null;
  }
  get previousElementSibling() {
    const near = this.parentNode?.children ?? [];
    return near[near.indexOf(this) - 1] ?? null;
  }
  get nextElementSibling() {
    const near = this.parentNode?.children ?? [];
    return near[near.indexOf(this) + 1] ?? null;
  }
  get options() {
    return this.querySelectorAll("option");
  }
  /** Of an option: its place in its list. */
  get index() {
    return this.closest("select")?.options.indexOf(this) ?? -1;
  }
  /** Of a list: the place of the chosen option. Without a choice that is the first. */
  get selectedIndex() {
    const { options, value } = this;
    return value === undefined ? Math.min(0, options.length - 1) : options.findIndex((one) => one.value === value);
  }
  set selectedIndex(at) {
    this.value = this.options[at]?.value ?? "";
  }
  insertAdjacentElement(where, node) {
    if (where === "beforebegin") this.before(node);
    else if (where === "afterend") this.after(node);
    else throw new Error(`the small page does not know the place ${where}`);
    return node;
  }
  set innerHTML(html) {
    this.replaceChildren();
    fill(this, html, this.ownerDocument);
  }
  matches(selector) {
    return isMatch(this, selector, null);
  }
  closest(selector) {
    for (let one = this; one instanceof Element; one = one.parentNode) if (one.matches(selector)) return one;
    return null;
  }
  cloneNode(deep) {
    const copy = new Element(this.nodeName);
    const { className, dataset, attributes, type, value, title, ownerDocument } = this;
    Object.assign(copy, { className, dataset: { ...dataset }, attributes: { ...attributes }, type, value, title, ownerDocument });
    for (const flag of FLAGS) copy[flag] = this[flag];
    if (deep) copy.append(...this.childNodes.map((one) => (one instanceof Element ? one.cloneNode(true) : new Text(one.data))));
    return copy;
  }
  setRangeText(text, from, to) {
    this.value = this.value.slice(0, from) + text + this.value.slice(to);
    this.setSelectionRange(from, from + text.length);
  }
  setSelectionRange(from, to, direction = "none") {
    Object.assign(this, { selectionStart: from, selectionEnd: to, selectionDirection: direction });
  }
  focus() {
    const page = topOf(this);
    if (page.nodeName !== "#document" || page.activeElement === this || this.disabled) return;
    page.activeElement?.blur?.();
    page.activeElement = this;
    this.dispatchEvent(new Event("focus"));
    this.dispatchEvent(new Event("focusin", { bubbles: true }));
  }
  blur() {
    const page = topOf(this);
    if (page.activeElement !== this) return;
    page.activeElement = page.body;
    this.dispatchEvent(new Event("blur"));
    this.dispatchEvent(new Event("focusout", { bubbles: true }));
  }
  click() {
    if (this.disabled) return undefined;
    return this.dispatchEvent(new Event("click", { bubbles: true, cancelable: true })).result;
  }
  requestSubmit() {
    return this.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })).result;
  }
  getBoundingClientRect() {
    return { left: 0, top: 0, right: 0, bottom: 0, width: 0, height: 0 };
  }
  scrollTo({ top }) {
    this.scrollTop = top;
  }
  scrollIntoView() {}
  /** Of a canvas: this page draws nothing. */
  getContext() {
    return null;
  }
}

function topOf(node) {
  let top = node;
  while (top.parentNode) top = top.parentNode;
  return top;
}

// ---- selectors --------------------------------------------------------------------------------------------------------

const PART = /^(?:([a-zA-Z][\w-]*|\*)|#([\w-]+)|\.([\w-]+)|\[([\w-]+)(?:=["']?([^"'\]]*)["']?)?\]|:not\(([^)]*)\)|:(scope|checked|focus|active))/;

/** Whether `node` is what one part of a selector asks for, such as `button.active[data-x="1"]`. */
function isOne(node, selector, scope) {
  for (let rest = selector; rest; ) {
    const [whole, tag, id, name, attribute, value, not, state] = rest.match(PART) ?? [];
    if (!whole) throw new Error(`the small page does not know the selector ${selector}`);
    const is =
      tag ? tag === "*" || node.nodeName === tag.toUpperCase()
      : id ? node.id === id
      : name ? node.classList.contains(name)
      : attribute ? node.hasAttribute(attribute) && (value === undefined || node.getAttribute(attribute) === value)
      : not ? !isOne(node, not, scope)
      : state === "scope" ? node === scope
      : state === "checked" ? Boolean(node.checked)
      : state === "active" ? node.isPressed || node.querySelectorAll("*").some((one) => one.isPressed)
      : topOf(node).activeElement === node;
    if (!is) return false;
    rest = rest.slice(whole.length);
  }
  return true;
}

function isMatch(node, selectors, scope) {
  return selectors.split(",").some((selector) => {
    const steps = selector.trim().replace(/\s*>\s*/g, " > ").split(/\s+/);
    const fits = (at, step) => {
      if (!(at instanceof Element) || !isOne(at, steps[step], scope)) return false;
      if (step === 0) return true;
      if (steps[step - 1] === ">") return fits(at.parentNode, step - 2);
      for (let up = at.parentNode; up; up = up.parentNode) if (fits(up, step - 1)) return true;
      return false;
    };
    return fits(node, steps.length - 1);
  });
}

// ---- a page from its markup --------------------------------------------------------------------------------------------

const TOKEN = /<!--[\s\S]*?-->|<!doctype[^>]*>|<\/([\w-]+)\s*>|<([\w-]+)((?:\s+[^\s=>/]+(?:\s*=\s*(?:"[^"]*"|'[^']*'))?)*)\s*\/?>|[^<]+/gi;

function fill(top, html, ownerDocument = top) {
  let at = top;
  for (const [token, end, start, said] of html.matchAll(TOKEN)) {
    if (end) {
      while (at.nodeName !== end.toUpperCase()) at = at.parentNode;
      at = at.parentNode;
    } else if (start) {
      const node = Object.assign(new Element(start), { ownerDocument });
      for (const [, name, , a, b] of said.matchAll(/([^\s=>/]+)(\s*=\s*(?:"([^"]*)"|'([^']*)'))?/g)) node.setAttribute(name, a ?? b ?? "");
      at.append(node);
      if (!VOID.has(node.nodeName) && !token.endsWith("/>")) at = node;
    } else if (!token.startsWith("<")) {
      at.append(new Text(token));
    }
  }
}

/** What a reader and a click would find: tags, texts and what an element says about itself. */
function markup(node) {
  if (node instanceof Text) return JSON.stringify(node.data);
  const { type, value, title, href, className, dataset, attributes } = node;
  const flags = Object.fromEntries(FLAGS.filter((flag) => node[flag]).map((flag) => [flag, true]));
  const said = JSON.stringify({ type, value, title, href, className, dataset, attributes, ...flags });
  return `<${node.nodeName} ${said}>${node.childNodes.map(markup).join("")}</>`;
}

Object.assign(exports, { Element, Event, Node, Text, markup });

/** A `document` that counts what it makes, in `document.made`. With `html` it is a whole page. */
exports.smallDocument = (html = "<html><head></head><body></body></html>") => {
  const document = new Node("#document");
  fill(document, html);
  const make = (node) => (document.made++, Object.assign(node, { ownerDocument: document }));
  Object.assign(document, {
    made: 0,
    documentElement: document.querySelector("html"),
    head: document.querySelector("head"),
    body: document.querySelector("body"),
    createElement: (tag) => make(new Element(tag)),
    createElementNS: (_, tag) => make(new Element(tag)),
    createTextNode: (text) => make(new Text(text)),
    createDocumentFragment: () => new Node("#document-fragment"),
    getElementById: (id) => document.all().find((one) => one.id === id) ?? null,
    elementFromPoint: () => null,
  });
  document.activeElement = document.body;
  return document;
};

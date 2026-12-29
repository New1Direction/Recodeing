"use strict";
// As much of a page as drawing a reply needs, for tests without a browser: elements and texts that know their
// neighbours. A real browser runs the same code in bench/two-chats.

class Node {
  constructor(nodeName) {
    Object.assign(this, { nodeName, childNodes: [], parentNode: null });
  }
  get nextSibling() {
    const near = this.parentNode?.childNodes ?? [];
    return near[near.indexOf(this) + 1] ?? null;
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get textContent() {
    return this.childNodes.map((child) => child.textContent).join("");
  }
  set textContent(text) {
    this.replaceChildren(...(text === "" ? [] : [new Text(text)]));
  }
  remove() {
    if (this.parentNode) this.parentNode.childNodes = this.parentNode.childNodes.filter((one) => one !== this);
    this.parentNode = null;
  }
  put(nodes, at) {
    const added = nodes.flatMap((one) => (one.nodeName === "#document-fragment" ? [...one.childNodes] : [one]));
    for (const one of added) {
      one.remove();
      one.parentNode = this;
    }
    this.childNodes.splice(at, 0, ...added);
  }
  append(...nodes) {
    this.put(nodes, this.childNodes.length);
  }
  replaceChildren(...nodes) {
    for (const child of [...this.childNodes]) child.remove();
    this.append(...nodes);
  }
  replaceWith(node) {
    const { parentNode } = this;
    const at = parentNode.childNodes.indexOf(this);
    this.remove();
    parentNode.put([node], at);
  }
  isEqualNode(other) {
    return markup(this) === markup(other);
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

class Element extends Node {
  constructor(tag) {
    super(tag.toUpperCase());
    Object.assign(this, { className: "", dataset: {}, attributes: {}, listeners: {} });
  }
  setAttribute(name, value) {
    this.attributes[name] = String(value);
  }
  addEventListener(name, run) {
    this.listeners[name] = run;
  }
  click() {
    return this.listeners.click?.();
  }
  all() {
    return this.childNodes.filter((one) => one instanceof Element).flatMap((one) => [one, ...one.all()]);
  }
  /** `.name` or a tag's name. */
  querySelector(selector) {
    const isHere = selector.startsWith(".")
      ? (one) => one.className.split(" ").includes(selector.slice(1))
      : (one) => one.nodeName === selector.toUpperCase();
    return this.all().find(isHere) ?? null;
  }
}

/** What a reader and a click would find: tags, texts and what an element says about itself. */
function markup(node) {
  if (node instanceof Text) return JSON.stringify(node.data);
  const { type, value, title, href, className, dataset, attributes } = node;
  const said = JSON.stringify({ type, value, title, href, className, dataset, attributes });
  return `<${node.nodeName} ${said}>${node.childNodes.map(markup).join("")}</>`;
}

exports.markup = markup;

/** A `document` that counts what it makes, in `document.made`. */
exports.smallDocument = () => {
  const document = {
    made: 0,
    createElement: (tag) => (document.made++, new Element(tag)),
    createTextNode: (text) => (document.made++, new Text(text)),
    createDocumentFragment: () => new Node("#document-fragment"),
  };
  return document;
};

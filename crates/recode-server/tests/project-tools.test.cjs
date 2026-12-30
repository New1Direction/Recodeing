"use strict";
const test = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

test("v1 draft commands validate, reject collisions and unload independently", () => {
  const context = {document:{getElementById: () => null}};
  vm.runInNewContext(fs.readFileSync(path.join(__dirname,"../ui/project-tools.js"),"utf8"), context);
  const api = context.RecodeExtensions;
  const item = {version:1, id:"audit", label:"Review", prompt:"Review my changes"};
  const unload = api.register({...item, run:"never evaluated"});
  assert.deepEqual(JSON.parse(JSON.stringify(api.list())),[item]);
  assert.throws(() => api.register(item));
  unload();
  for (const fields of [{version:2},{id:"a b"},{prompt:""},{label:"x".repeat(61)}]) {
    assert.throws(() => api.register({...item,...fields}));
  }
  api.register(item);
  unload();
  assert.equal(api.list().length,1);
});

test("the plus menu has one choice to draw on a picture, after the one to attach it", () => {
  const controls = [];
  const attach = {after: (control) => controls.push(control)};
  const document = {
    getElementById(id) {
      return id === "composer-attach-btn" ? attach : controls.find(item => item.id === id);
    },
    createElement: tag => ({
      tag,
      said: "",
      setAttribute(name, value) { this[name] = value; },
      append(child) { this.said += child.textContent; },
    }),
  };
  const source = fs.readFileSync(path.join(__dirname, "../ui/project-tools.js"), "utf8");
  vm.runInNewContext(source, {document});
  vm.runInNewContext(source, {document});
  assert.equal(controls.length, 1);
  const [control] = controls;
  assert.equal(control.id, "composer-annotate");
  assert.equal(control.type, "button");
  assert.equal(control.role, "menuitem");
  assert.equal(control.said, "Draw on a picture");
  assert.equal(typeof control.onclick, "function");
});

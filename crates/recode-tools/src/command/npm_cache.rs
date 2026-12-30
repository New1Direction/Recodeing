//! A cache that npm can write in the booth.
//!
//! npm keeps every package it downloaded, and what `npx` installed, in `~/.npm`, and stops when it cannot write
//! there. The booth makes that folder read-only, so with the network on `npm install` still failed. npm then
//! says that the folder "contains root-owned files" and to repair it with `sudo chown`, which is wrong and
//! changes the person's files. A project gets a cache of its own instead: see [`super::tool_cache`].
//!
//! # Limits
//!
//! - A project downloads its packages again, once.
//! - pnpm, Yarn and Bun keep their own caches and do not need this one.

use super::tool_cache::Tool;
use std::path::PathBuf;

pub(super) const NPM: Tool = Tool {
    folder: "npm",
    variable: "npm_config_cache",
    programs: &["npm", "npx"],
    files: &["package.json"],
    usual: |var| Some(PathBuf::from(var("HOME")?).join(".npm")),
};

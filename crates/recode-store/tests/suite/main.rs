//! Integration tests for recode-store, built as one test binary.
//!
//! Every test opens its own database: in memory, or in a fresh temporary directory. Nothing
//! touches the network or the real home directory.

mod common;

mod branch;
mod claims;
mod compaction;
mod durability;
mod export;
mod journal;
mod keeping;
mod markdown;
mod messages;
mod open;
mod pages;
mod recovery;
mod reel;
mod review;
mod takes;

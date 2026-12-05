//! Recodeing's decision kernel: the rules that decide what a run may do, written as plain
//! functions over plain values.
//!
//! The kernel has no `std`, no heap, no `unsafe` and no dependencies. It reads no clock, makes no
//! random choice and has no effect, so the same events always give the same results, on any
//! target, and a model checker can cover every input. The runtime crates keep its state behind
//! their own locks, do the work (sending requests, saving them) and map its refusals to their own
//! error codes.
//!
//! Every step takes a state and returns the next one, or a refusal and nothing else, so a refused
//! step cannot change anything.
//!
//! What is proved, what is tested and what is assumed: `docs/KERNEL.md`.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

pub mod budget;

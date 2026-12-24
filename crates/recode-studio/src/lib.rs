//! The engines behind the built-in riffs.
//!
//! Each module does one job a language model does unreliably by hand, and does it the same way
//! every time: scales and label layout ([`chart`]), graph layout ([`diagram`]), scroll scenes
//! ([`scene`]), measuring a rendered page ([`audit`]), checking quotes and numbers against their
//! sources ([`evidence`]), deciding whether an experiment beat its baseline ([`trial`]), and
//! making images with whichever provider is set up ([`image`]).
//!
//! Nothing here asks a person for permission or decides whether a call may run. `recode-agent`
//! puts every call through the gate first, and these functions only touch the paths, commands
//! and addresses they are given.
//!
//! # Where the ideas come from
//!
//! The visual rules, the scroll-scene model and the research procedure were studied in
//! [google-gemini/demolab](https://github.com/google-gemini/demolab) (Apache License 2.0,
//! Copyright 2026 Google LLC). The code here is written for Recodeing; the parts that follow
//! DemoLab closely say so where they appear, and `THIRD_PARTY_NOTICES.md` holds the notice.

pub mod audit;
pub mod chart;
pub mod color;
pub mod diagram;
pub mod evidence;
pub mod image;
pub mod scene;
pub mod svg;
pub mod trial;
pub mod web;

//! depclaim finds dependency names that someone else could claim on a public
//! registry: the way into a build through dependency confusion.
//!
//! The library exists for the program and its tests, and may change in any release.

pub mod demo;
pub mod http;
pub mod manifest;
pub mod registry;
pub mod report;
pub mod scan;

//! Shoal library crate.
//!
//! This target holds the GUI-independent core shared by the player binary
//! (`shoal`) and headless tools such as tag/encoding maintenance. Modules added
//! here must not depend on `egui`, `eframe`, or the application UI.

pub mod legacy_text;
pub mod playlist_text;
pub mod tag_repair;
pub mod tag_report;
pub mod tagging;

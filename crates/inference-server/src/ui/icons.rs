//! Shared feather icon set for the web UI.
//!
//! Expanded once here so every page and layout renders icons from the same
//! compile-time-checked constants: `use crate::ui::icons::feather;` then
//! `feather::LAYOUT`. The set is staged by `build.rs`.

use topcoat::icon::iconify;

iconify::include!(pub(crate) "feather");

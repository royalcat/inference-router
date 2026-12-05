//! Web fonts for the UI.
//!
//! The stylesheet names Geist as `--font-sans`. `host: Asset` keeps that
//! promise without a runtime CDN dependency: the faces are downloaded while
//! `topcoat asset bundle` runs and served from our own origin, content-hashed
//! like any other asset. The layout renders the `<link>` with
//! `topcoat::font::link`.

use topcoat::font::fontsource::*;
use topcoat::font::*;

/// Geist, the family `styles.css` names as `--font-sans`.
///
/// Only the weights the UI uses are pulled, and only the default Latin subset.
pub const GEIST: Font = fontsource_font!(
    GEIST,
    weight: [400, 500, 600, 700],
    style: Normal,
    subset: Latin,
    host: Asset,
);

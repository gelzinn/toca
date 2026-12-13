//! Everything toca does that has no window: listing folders, sorting, the sidebar's places,
//! the Omarchy theme, and handing files to other programs. The GUI crate draws on top of this,
//! and every piece here is tested without a display.

pub mod address;
pub mod archive;
pub mod chooser;
pub mod cloud;
pub mod cloud_transfer;
pub mod cloud_trash;
pub mod drives;
pub mod facts;
pub mod fmt;
pub mod git;
pub mod keep;
pub mod launch;
pub mod layout;
pub mod listing;
pub mod mime;
mod mounts;
pub mod natural;
pub mod ops;
pub mod places;
pub mod preview;
pub mod search;
pub mod settings;
pub mod shown;
pub mod sidebar;
pub mod sign_in;
pub mod sizes;
pub mod store;
pub mod theme;
pub mod thumbnails;
pub mod trash;

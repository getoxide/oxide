//! The Settings of the Oxide desktop app (ADR-0036): eight pages over the whole window, their search
//! and the reset of each option.
//!
//! # Owns
//!
//! - [`catalogue`]: every option once, with its page, group, words and choices, and the search over
//!   them. The pages, the search results and the resets are all drawn from it.
//! - [`shortcuts`]: the rules of the Shortcuts page: categories, search, keys in use.
//! - [`code_options`]: how the editor options are read, written and compared with their defaults.
//! - [`view::SettingsView`]: the navigation, the page and the controls.
//! - [`components`]: the rows and choices only Settings draw.
//!
//! # Does not own
//!
//! The preferences themselves, their storage and the theme (`oxide-ui`), the update check
//! (Core) and how the shell opens Settings and gives the focus back. It depends on `gpui-kit`,
//! `oxide-ui` and Core only, never on another capability or on `oxide-app`.
//!
//! # Entry points
//!
//! [`view::SettingsView`] and [`catalogue::SettingsPage`], which the shell uses to open a page.

pub mod catalogue;
pub mod code_options;
pub mod components;
pub mod shortcuts;
pub mod view;

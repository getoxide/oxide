//! The Settings page of the Oxide desktop app (ADR-0036): Appearance, Terminal, Code, Session,
//! Shortcuts, GitHub and Updates.
//!
//! # Owns
//!
//! - [`view::SettingsView`]: the page, its sections and the controls that read and write each
//!   preference.
//! - [`components`]: the rows and groups only Settings draws.
//!
//! # Does not own
//!
//! The preferences themselves, their storage and the theme (`oxide-ui`), the update check
//! (Core) and how the shell opens the page and moves focus to it. It depends on `gpui-kit`,
//! `oxide-ui` and Core only, never on another capability or on `oxide-app`.
//!
//! # Entry points
//!
//! [`view::SettingsView`] and [`view::SettingsSectionId`], which the shell uses to open a section.

pub mod components;
pub mod view;

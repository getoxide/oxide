//! Standalone UI-free persistent PTY daemon and wire protocol (`oxide-remote`).
//!
//! Keeps remote PTY sessions alive across SSH network drops, explicit disconnects, and Oxide
//! restarts while piping raw terminal bytes untouched (Kitty Keyboard Protocol, OSC 7501,
//! OSC 633, OSC 52, OSC 0/1/2, alternate screen).

pub mod daemon;
pub mod passive_state;
pub mod protocol;
pub mod scrollback;

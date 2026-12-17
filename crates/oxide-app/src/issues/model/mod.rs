//! The Issues Surface's model: the state of the list, the open issue and the new issue form, and
//! the rules that change it, with no window. The view owns it; input, focus, scrolling, popovers,
//! background work and drawing stay in the view (ADR-0036).

pub(super) mod detail;
pub(super) mod list;

#[cfg(test)]
mod tests;

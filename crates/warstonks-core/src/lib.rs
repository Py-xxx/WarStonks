//! WarStonks market maths: one copy for the desktop app and the Pulse Discord bot.
//!
//! The rule (user, 2026-12-16): the bot always uses the same calculations as the app. So the
//! calculations live here, with no SQLite, network, Tauri or clock in them. The app depends on
//! this crate by path; the bot loads it compiled to WebAssembly.
//!
//! Callers fetch bytes and store rows. This crate turns them into figures: raw Warframe.Market
//! bodies and stored rows in, the same response structs the app's frontend reads out.

mod analysis;
mod history;
/// Market-wide opportunity scoring. Kept as its own namespace: the app's personal plays use the
/// same names for their inputs.
pub mod opportunities;
mod relics;
mod scanner;
mod signals;
mod stats;
mod types;
mod versions;
mod wfm;
mod zones;

pub use analysis::*;
pub use history::*;
pub use relics::*;
pub use scanner::*;
pub use signals::*;
pub use stats::*;
pub use types::*;
pub use versions::*;
pub use wfm::*;
pub use zones::*;

#[cfg(test)]
mod tests;

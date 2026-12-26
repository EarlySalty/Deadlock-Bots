//! dl-activity — Phase 5 des Rewrites.
//!
//! - [`analyzer`] — Aktivitätsmuster + Co-Spieler-Graph aus
//!   `voice_session_log` (Datenbasis für LFG, Retention, Stats).
//! - LFG, player_finder (Flag aus) und Retention folgen.

pub mod analyzer;
mod db;
pub mod glue;
pub mod join_source;
pub mod journey;
pub mod lfg;
pub mod lfg_freetext;
pub mod message_archive;
pub mod outbox;
pub mod player_finder;
pub mod qualified_invite_voice;
pub mod qualified_invites;
pub mod stats_cmd;
pub mod survey_pulse;
#[cfg(all(test, feature = "testing"))]
mod test_support;
pub mod text_stats;

pub use db::{ActivityDbError, ActivityDbResult};

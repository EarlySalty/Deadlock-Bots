//! dl-community — Phase 6/7-Dienste.
//!
//! - [`tags`] — Tag-System (Single Source of Truth für User-/Mod-Tags);
//!   versorgt TempVoice-Tag-Filter, Moderation (Ragebaiter) und Concierge.
//! - FAQ, Clips, Leave-Survey, Bug-Reporter folgen.

mod answer_support;
pub mod brain_daily_limit;
pub mod brain_gate;
pub mod brain_privacy;
pub mod brain_reply_owner;
pub mod coaching;
pub mod coaching_requests;
pub mod coaching_rework;
pub mod concierge;
pub mod concierge_community;
mod db;
pub mod faq;
pub mod feedback_hub;
pub mod invite_lounge;
mod invite_privacy;
pub mod invites;
pub mod leave_survey;
pub mod onboarding;
pub mod panel_post;
pub mod passive_help;
pub mod privacy;
mod privacy_export_parts;
pub mod privacy_ui;
pub mod reaction_roles;
pub mod retention;
pub mod scout_privacy;
pub mod scrim_signup;
pub mod streamer_suggest;
pub mod tags;
pub mod tags_ui;
pub mod team_applications;
pub mod user_queue;
pub mod voice_change_hint;

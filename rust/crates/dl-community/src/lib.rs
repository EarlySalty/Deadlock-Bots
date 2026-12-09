//! dl-community — Phase 6/7-Dienste.
//!
//! - [`tags`] — Tag-System (Single Source of Truth für User-/Mod-Tags);
//!   versorgt TempVoice-Tag-Filter, Moderation (Ragebaiter) und Concierge.
//! - FAQ, Clips, Leave-Survey, Bug-Reporter folgen.

mod answer_support;
pub mod brain_reply_owner;
pub mod clip_contest;
pub mod clips;
pub mod coaching;
pub mod coaching_requests;
pub mod coaching_rework;
pub mod community_clips_discord;
mod community_clips_privacy;
pub use community_clips_privacy::erase as erase_community_clips_subjects;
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
pub mod passive_help;
pub mod privacy;
pub mod privacy_ui;
pub mod reaction_roles;
pub mod retention;
pub mod scout_privacy;
pub mod scrim_signup;
pub mod streamer_suggest;
pub mod tags;
pub mod tags_ui;
pub mod team_applications;
pub mod voice_change_hint;

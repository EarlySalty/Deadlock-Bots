use std::collections::BTreeSet;

pub const BRAIN_NO_ANSWER_VOICED_TEXT: &str =
    "Da muss ich passen, dazu finde ich nichts Handfestes. Frag genauer, dann schau ich nochmal.";
pub const BRAIN_UNAVAILABLE_VOICED_TEXT: &str =
    "Ich komme gerade nicht an meine Daten. Probier es gleich nochmal.";
pub const BRAIN_TIMEOUT_VOICED_TEXT: &str =
    "Das hat mir zu lange gedauert, ich hab abgebrochen. Frag gleich nochmal.";
pub const BRAIN_DAILY_LIMIT_VOICED_TEXT: &str =
    "Für heute hast du mich leer gefragt. Morgen geht es weiter.";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoiceSwitch {
    everywhere: bool,
    voiced_channels: BTreeSet<u64>,
    serious_channels: BTreeSet<u64>,
}

impl VoiceSwitch {
    pub fn new(
        everywhere: bool,
        voiced_channels: impl IntoIterator<Item = u64>,
        serious_channels: impl IntoIterator<Item = u64>,
    ) -> Self {
        Self {
            everywhere,
            voiced_channels: voiced_channels.into_iter().collect(),
            serious_channels: serious_channels.into_iter().collect(),
        }
    }

    pub fn active(&self, channel_id: u64) -> bool {
        !self.serious_channels.contains(&channel_id)
            && (self.everywhere || self.voiced_channels.contains(&channel_id))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrainNotice {
    NoAnswer,
    Unavailable,
    Timeout,
    DailyLimit,
    OutcomeUnknown,
}

impl BrainNotice {
    pub const fn text(self, voiced: bool) -> &'static str {
        match (self, voiced) {
            (Self::NoAnswer, false) => crate::BRAIN_NO_ANSWER_TEXT,
            (Self::NoAnswer, true) => BRAIN_NO_ANSWER_VOICED_TEXT,
            (Self::Unavailable, false) => crate::BRAIN_UNAVAILABLE_TEXT,
            (Self::Unavailable, true) => BRAIN_UNAVAILABLE_VOICED_TEXT,
            (Self::Timeout, false) => crate::BRAIN_TIMEOUT_TEXT,
            (Self::Timeout, true) => BRAIN_TIMEOUT_VOICED_TEXT,
            (Self::DailyLimit, false) => crate::BRAIN_DAILY_LIMIT_TEXT,
            (Self::DailyLimit, true) => BRAIN_DAILY_LIMIT_VOICED_TEXT,
            (Self::OutcomeUnknown, _) => crate::BRAIN_OUTCOME_UNKNOWN_TEXT,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::VoiceSwitch;

    #[test]
    fn the_serious_list_beats_every_switch_and_the_voiced_list_needs_no_global_one() {
        let everywhere = VoiceSwitch::new(true, [1], [1, 2]);
        assert!(!everywhere.active(1));
        assert!(!everywhere.active(2));
        assert!(everywhere.active(3));
        let listed = VoiceSwitch::new(false, [4], []);
        assert!(listed.active(4));
        assert!(!listed.active(3));
    }
}

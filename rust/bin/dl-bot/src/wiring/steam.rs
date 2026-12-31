/// Legacy-Anbieterwahl des Streamer-Matchers.
///
/// Gesetzt und bekannt: der Wert wandert als Gate-Schluessel weiter, das
/// Compliance-Gate entscheidet darueber. Gesetzt und unbekannt (frueher der
/// `_ => NoAi`-Zweig, etwa `gemini` oder `off`): kein KI-Scoring. Nicht
/// gesetzt: es gilt der Standard aus `DL_LLM_PROVIDER_STREAMER_MATCHER`.
pub(crate) enum MatcherProviderChoice {
    Gate(Option<String>),
    Off(String),
}

pub(crate) fn matcher_provider_choice(raw: Option<String>) -> MatcherProviderChoice {
    let Some(raw) = raw
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    else {
        return MatcherProviderChoice::Gate(None);
    };
    match raw.parse::<dl_ai::LlmProviderKind>() {
        Ok(kind) => MatcherProviderChoice::Gate(Some(kind.as_str().to_string())),
        Err(_) => MatcherProviderChoice::Off(raw),
    }
}

#[cfg(test)]
mod tests {
    use super::matcher_provider_choice;
    use super::MatcherProviderChoice;

    #[test]
    fn matcher_anbieterwahl_bleibt_an_streamer_link_ai_provider() {
        assert!(matches!(
            matcher_provider_choice(Some("openai".to_string())),
            MatcherProviderChoice::Gate(Some(provider)) if provider == "openai"
        ));
        assert!(matches!(
            matcher_provider_choice(Some("MiniMax".to_string())),
            MatcherProviderChoice::Gate(Some(provider)) if provider == "minimax"
        ));
        assert!(matches!(
            matcher_provider_choice(None),
            MatcherProviderChoice::Gate(None)
        ));
        assert!(matches!(
            matcher_provider_choice(Some("   ".to_string())),
            MatcherProviderChoice::Gate(None)
        ));
        // gemini kennt das Gate nicht — frueher der `_ => NoAi`-Zweig.
        assert!(matches!(
            matcher_provider_choice(Some("gemini".to_string())),
            MatcherProviderChoice::Off(raw) if raw == "gemini"
        ));
    }
}

pub const EXPERIENCE_LABELS: [(&str, &str); 4] = [
    ("neu", "Neu (unter 50 Spiele)"),
    ("fortgeschritten", "Fortgeschritten (50 bis 300 Spiele)"),
    ("erfahren", "Erfahren (300 bis 1000 Spiele)"),
    ("veteran", "Veteran (über 1000 Spiele)"),
];

pub const COACH_EXPERIENCE_LABELS: [(&str, &str); 3] = [
    ("einsteiger", "Neu als Coach"),
    ("einige", "Einige Coachings gegeben"),
    ("erfahren", "Erfahrener Coach"),
];

pub const TIME_LABELS: [(&str, &str); 5] = [
    ("werktags_nachmittag", "Werktags nachmittags"),
    ("werktags_abend", "Werktags abends"),
    ("wochenende_tagsueber", "Wochenende tagsüber"),
    ("wochenende_abend", "Wochenende abends"),
    ("flexibel", "Flexibel"),
];

fn lookup<'a>(table: &[(&'static str, &'static str)], key: &'a str) -> &'a str {
    table
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map_or(key, |(_, label)| *label)
}

pub fn experience_label(key: &str) -> &str {
    lookup(&EXPERIENCE_LABELS, key)
}

pub fn coach_experience_label(key: &str) -> &str {
    lookup(&COACH_EXPERIENCE_LABELS, key)
}

pub fn time_label(key: &str) -> &str {
    lookup(&TIME_LABELS, key)
}

pub fn time_labels(keys: &[String]) -> String {
    keys.iter()
        .map(|key| time_label(key))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_keys_render_contract_labels() {
        assert_eq!(experience_label("veteran"), "Veteran (über 1000 Spiele)");
        assert_eq!(coach_experience_label("erfahren"), "Erfahrener Coach");
        assert_eq!(time_label("wochenende_tagsueber"), "Wochenende tagsüber");
    }

    #[test]
    fn unknown_keys_render_as_key() {
        assert_eq!(experience_label("profi"), "profi");
        assert_eq!(coach_experience_label("neu"), "neu");
        assert_eq!(
            time_labels(&["flexibel".to_string(), "nachts".to_string()]),
            "Flexibel, nachts"
        );
    }
}

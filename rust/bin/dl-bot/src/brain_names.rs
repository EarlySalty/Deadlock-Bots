use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

use regex::Regex;

const SOFT_HYPHEN: char = '\u{ad}';
const GENERIC: &[&str] = &[
    "Abwurf",
    "Bosheit",
    "Combo",
    "Eingraben",
    "Flug",
    "Heilungstempo",
    "Irreführung",
    "Kombo",
    "Laser",
    "Melee",
    "Nahbereich",
    "Nahkampf",
    "Offenbarung",
    "Patron",
    "Raserei",
    "Reisender",
    "Spott",
    "Sprung",
    "Überfall",
    "Verfall",
    "Waffenschaden",
    "Widerstand",
    "Zerlegen",
    "Zähigkeit",
];

static PROTECTED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?s:```.*?(?:```|\z))",
        r"|(?s:~~~.*?(?:~~~|\z))",
        r"|``[^\n]*?``",
        r"|`[^`\n]*`",
        r"|\[(?:[^\[\]\n]|\[[^\[\]\n]*\])*\](?:\((?:[^()\n]|\([^()\n]*\))*\)|\[[^\[\]\n]*\])",
        r"|<[^<>\n]*(?:://|[@#:])[^<>\n]*>",
        r"|[a-zA-Z][a-zA-Z0-9+.-]*://[^\s<>]+",
        r"|\b(?:www\.|discord\.gg/)[^\s<>]+",
        r"|\b[a-z0-9-]+(?:\.[a-z0-9-]+)*\.(?:de|com|gg|org|net)/[^\s<>]*",
    ))
    .ok()
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrainName {
    pub english: String,
    pub german: Option<String>,
    pub markup: Option<String>,
}

#[derive(Debug, Clone)]
struct Term {
    english: String,
    markup: Option<String>,
}

#[derive(Debug, Default)]
struct NameTable {
    pattern: Option<Regex>,
    terms: HashMap<String, Term>,
}

struct Found<'a> {
    range: Range<usize>,
    term: &'a Term,
}

#[derive(Debug, Default)]
pub struct BrainEmojiIndex {
    table: RwLock<Arc<NameTable>>,
}

impl BrainEmojiIndex {
    #[cfg(test)]
    pub fn from_names(names: &[BrainName]) -> Self {
        let index = Self::default();
        index.replace(names);
        index
    }

    pub fn replace(&self, names: &[BrainName]) {
        let table = Arc::new(NameTable::new(names));
        *self.table.write().unwrap_or_else(PoisonError::into_inner) = table;
    }

    pub fn annotate(&self, text: &str, max_units: usize) -> String {
        self.annotate_parts([text], max_units).into_iter().collect()
    }

    pub fn annotate_parts<const N: usize>(
        &self,
        parts: [&str; N],
        max_units: usize,
    ) -> [String; N] {
        let table = Arc::clone(&self.table.read().unwrap_or_else(PoisonError::into_inner));
        let parts = parts.map(|part| part.replace(SOFT_HYPHEN, ""));
        let found = parts.each_ref().map(|part| table.find(part));
        let translated: usize = parts
            .iter()
            .zip(&found)
            .map(|(part, found)| translated_units(part, found))
            .sum();
        let mut spare = max_units.saturating_sub(translated);
        let mut rendered = parts.iter().zip(&found);
        std::array::from_fn(|_| {
            rendered
                .next()
                .map(|(part, found)| render(part, found, &mut spare))
                .unwrap_or_default()
        })
    }
}

fn units(value: &str) -> usize {
    value.encode_utf16().count()
}

fn translated_units(text: &str, found: &[Found<'_>]) -> usize {
    found.iter().fold(units(text), |total, hit| {
        total + units(&hit.term.english) - units(&text[hit.range.clone()])
    })
}

fn render(text: &str, found: &[Found<'_>], spare: &mut usize) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for hit in found {
        out.push_str(&text[last..hit.range.start]);
        if let Some(markup) = &hit.term.markup {
            let cost = units(markup) + 1;
            if cost <= *spare {
                *spare -= cost;
                out.push_str(markup);
                out.push(' ');
            }
        }
        out.push_str(&hit.term.english);
        last = hit.range.end;
    }
    out.push_str(&text[last..]);
    out
}

fn german_terms(names: &[BrainName]) -> HashMap<String, Term> {
    let mut terms: HashMap<String, Term> = HashMap::new();
    let mut ambiguous = HashSet::new();
    for name in names {
        let Some(german) = name.german.as_deref() else {
            continue;
        };
        let german = german.replace(SOFT_HYPHEN, "").trim().to_owned();
        if german.is_empty() || GENERIC.contains(&german.as_str()) {
            continue;
        }
        match terms.get(&german) {
            Some(existing) if existing.english != name.english => {
                ambiguous.insert(german);
            }
            Some(_) => {}
            None => {
                terms.insert(german, term(name));
            }
        }
    }
    terms.retain(|german, _| !ambiguous.contains(german));
    terms
}

fn term(name: &BrainName) -> Term {
    Term {
        english: name.english.clone(),
        markup: name.markup.clone(),
    }
}

impl NameTable {
    fn new(names: &[BrainName]) -> Self {
        let mut terms = german_terms(names);
        let mut english: HashMap<&str, Term> = HashMap::new();
        for name in names {
            if name.english.is_empty() || GENERIC.contains(&name.english.as_str()) {
                continue;
            }
            let entry = english.entry(&name.english).or_insert_with(|| term(name));
            if entry.markup.is_none() {
                entry.markup.clone_from(&name.markup);
            }
        }
        for hit in terms.values_mut() {
            if let Some(known) = english.get(hit.english.as_str()) {
                hit.markup.clone_from(&known.markup);
            }
        }
        terms.extend(
            english
                .into_iter()
                .map(|(name, term)| (name.to_owned(), term)),
        );
        let mut keys: Vec<&String> = terms.keys().collect();
        keys.sort_by(|left, right| right.len().cmp(&left.len()).then(left.cmp(right)));
        let alternation = keys
            .iter()
            .map(|key| regex::escape(key))
            .collect::<Vec<_>>()
            .join("|");
        let pattern = (!alternation.is_empty())
            .then(|| Regex::new(&alternation).ok())
            .flatten();
        Self { pattern, terms }
    }

    fn find(&self, text: &str) -> Vec<Found<'_>> {
        let Some(pattern) = &self.pattern else {
            return Vec::new();
        };
        let protected: Vec<Range<usize>> = PROTECTED
            .as_ref()
            .map(|spans| spans.find_iter(text).map(|span| span.range()).collect())
            .unwrap_or_else(|| std::iter::once(0..text.len()).collect());
        let mut found = Vec::new();
        let mut at = 0;
        while let Some(hit) = pattern.find_at(text, at) {
            let free = !protected
                .iter()
                .any(|span| span.start < hit.end() && hit.start() < span.end);
            match self.terms.get(hit.as_str()) {
                Some(term) if free && stands_alone(text, &hit.range()) => {
                    found.push(Found {
                        range: hit.range(),
                        term,
                    });
                    at = hit.end();
                }
                _ => {
                    at = hit.start() + text[hit.start()..].chars().next().map_or(1, char::len_utf8);
                }
            }
        }
        found
    }
}

fn stands_alone(text: &str, range: &Range<usize>) -> bool {
    let joins = |c: char| c.is_alphanumeric() || c == '_' || c == '&';
    !text[..range.start].chars().next_back().is_some_and(joins)
        && !text[range.end..].chars().next().is_some_and(joins)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(english: &str, german: Option<&str>, markup: Option<&str>) -> BrainName {
        BrainName {
            english: english.to_owned(),
            german: german.map(str::to_owned),
            markup: markup.map(str::to_owned),
        }
    }

    fn index() -> BrainEmojiIndex {
        BrainEmojiIndex::from_names(&[
            name("Haze", Some("Haze"), Some("<:dlh_haze:1>")),
            name(
                "Extended Magazine",
                Some("Erweitertes Magazin"),
                Some("<:dli_em:2>"),
            ),
            name("Melee Lifesteal", Some("Nahkampf\u{ad}lebensraub"), None),
            name("Melee", Some("Nahkampf"), Some("<:dla_melee:3>")),
            name("Colossus", Some("Koloss"), Some("<:dli_colossus:4>")),
        ])
    }

    #[test]
    fn german_names_become_english_names_with_icons() {
        assert_eq!(
            index().annotate("Kauf Erweitertes Magazin und Koloss auf Haze.", 4000),
            "Kauf <:dli_em:2> Extended Magazine und <:dli_colossus:4> Colossus auf <:dlh_haze:1> Haze."
        );
    }

    #[test]
    fn names_are_translated_without_any_emoji() {
        assert_eq!(
            index().annotate("Nahkampf\u{ad}lebensraub hilft im Nahkampf.", 4000),
            "Melee Lifesteal hilft im Nahkampf."
        );
    }

    #[test]
    fn links_code_markup_and_longer_words_stay_untouched() {
        for text in [
            "[Haze](https://a.test/Haze)",
            "<https://a.test/Koloss>",
            "https://a.test/?q=Haze",
            "deutsche-deadlock-community.de/Haze",
            "`Haze` und ``Koloss``",
            "```\nErweitertes Magazin\n```",
            "<:Haze:12>",
            "Kolossal, Hazelnuss, Erweitertes Magazine, x_Haze",
        ] {
            assert_eq!(index().annotate(text, 4000), text, "{text}");
        }
    }

    #[test]
    fn icons_never_exceed_the_limit() {
        let text = "Haze Haze Haze";
        let limit = units(text) + units("<:dlh_haze:1> ");
        assert_eq!(
            index().annotate(text, limit),
            "<:dlh_haze:1> Haze Haze Haze"
        );
        assert_eq!(index().annotate(text, 3), text);
    }

    #[test]
    fn words_of_normal_language_stay_as_written() {
        let index = BrainEmojiIndex::from_names(&[
            name("Patron", Some("Patron"), Some("<:dla_patron:5>")),
            name("Laser", Some("Laser"), Some("<:dla_laser:6>")),
        ]);
        assert_eq!(
            index.annotate("Der Patron hat einen Laser.", 4000),
            "Der Patron hat einen Laser."
        );
    }

    #[test]
    fn a_german_word_for_two_things_is_not_translated() {
        let index = BrainEmojiIndex::from_names(&[
            name("Silencer", Some("Verstummer"), None),
            name("Silence Wave", Some("Verstummer"), None),
        ]);
        assert_eq!(index.annotate("Verstummer", 4000), "Verstummer");
    }
}

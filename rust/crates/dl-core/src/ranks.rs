#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rank {
    pub tier: i64,
    pub key: &'static str,
    pub name: &'static str,
    pub short: &'static str,
    pub color: &'static str,
    pub emoji_id: &'static str,
    pub unverified_role_id: u64,
}

macro_rules! rank {
    ($tier:literal, $key:literal, $name:literal, $short:literal, $color:literal, $emoji:literal, $unverified:literal) => {
        Rank {
            tier: $tier,
            key: $key,
            name: $name,
            short: $short,
            color: $color,
            emoji_id: $emoji,
            unverified_role_id: $unverified,
        }
    };
}

pub const LADDER: [Rank; 11] = [
    rank!(
        1,
        "initiate",
        "Initiate",
        "ini",
        "#8fa4b4",
        "1546480749845418037",
        1492960891619250408
    ),
    rank!(
        2,
        "seeker",
        "Seeker",
        "see",
        "#72aa5a",
        "1546480757155827752",
        1492959966284218611
    ),
    rank!(
        3,
        "acolyte",
        "Acolyte",
        "aco",
        "#3dbb44",
        "1546480764093202542",
        1492960350755225730
    ),
    rank!(
        4,
        "sentinel",
        "Sentinel",
        "sen",
        "#18bba8",
        "1546480771131514991",
        1492960274096066831
    ),
    rank!(
        5,
        "mystic",
        "Mystic",
        "mys",
        "#2288ee",
        "1546480778496581734",
        1492960262184239178
    ),
    rank!(
        6,
        "ritualist",
        "Ritualist",
        "rit",
        "#5055ee",
        "1546480786763415567",
        1492960184920834110
    ),
    rank!(
        7,
        "emissary",
        "Emissary",
        "emi",
        "#8833dd",
        "1546480793961107476",
        1492959936513052672
    ),
    rank!(
        8,
        "oracle",
        "Oracle",
        "ora",
        "#cc33bb",
        "1546480801032704000",
        1492959889767534602
    ),
    rank!(
        9,
        "phantom",
        "Phantom",
        "pha",
        "#dd3344",
        "1546480809433763902",
        1492959474468655134
    ),
    rank!(
        10,
        "ascendant",
        "Ascendant",
        "asc",
        "#ee9922",
        "1546480817046298675",
        1491935935414276198
    ),
    rank!(
        11,
        "eternus",
        "Eternus",
        "ete",
        "#f5cc11",
        "1546480824222748674",
        1492959003700101180
    ),
];

pub const KEYS: [&str; 11] = keys();

const fn keys() -> [&'static str; 11] {
    let mut out = [""; 11];
    let mut index = 0;
    while index < LADDER.len() {
        out[index] = LADDER[index].key;
        index += 1;
    }
    out
}

const RETIRED_NAMES: [(&str, i64); 3] = [("alchemist", 3), ("arcanist", 4), ("archon", 7)];

const RETIRED_SHORTS: [(&str, i64); 3] = [("alc", 3), ("arc", 4), ("arch", 7)];

const CHAT_WORDS: [(&str, i64); 13] = [
    ("seek", 2),
    ("alchemist", 3),
    ("alch", 3),
    ("acoly", 3),
    ("arcanist", 4),
    ("arkanist", 4),
    ("senti", 4),
    ("myst", 5),
    ("emiss", 7),
    ("archon", 7),
    ("ascendent", 10),
    ("et", 11),
    ("ethernus", 11),
];

const GERMAN_WORD_SHORT: &str = "see";

fn by_alias(word: &str, aliases: &[(&str, i64)]) -> Option<&'static Rank> {
    aliases
        .iter()
        .find(|(alias, _)| *alias == word)
        .and_then(|(_, tier)| by_tier(*tier))
}

pub fn by_tier(tier: i64) -> Option<&'static Rank> {
    LADDER.iter().find(|rank| rank.tier == tier)
}

pub fn by_key(word: &str) -> Option<&'static Rank> {
    let word = word.trim().to_lowercase();
    LADDER.iter().find(|rank| rank.key == word)
}

pub fn by_name(word: &str) -> Option<&'static Rank> {
    let word = word.trim().to_lowercase();
    by_key(&word).or_else(|| by_alias(&word, &RETIRED_NAMES))
}

pub fn by_role_word(word: &str) -> Option<&'static Rank> {
    let word = word.trim().to_lowercase();
    by_name(&word)
        .or_else(|| LADDER.iter().find(|rank| rank.short == word))
        .or_else(|| by_alias(&word, &RETIRED_SHORTS))
}

pub fn by_chat_word(word: &str) -> Option<&'static Rank> {
    let word = word.trim().to_lowercase();
    by_key(&word)
        .or_else(|| {
            LADDER
                .iter()
                .find(|rank| rank.short == word && rank.short != GERMAN_WORD_SHORT)
        })
        .or_else(|| by_alias(&word, &RETIRED_SHORTS))
        .or_else(|| by_alias(&word, &CHAT_WORDS))
}

pub fn by_unverified_role(role_id: u64) -> Option<&'static Rank> {
    LADDER
        .iter()
        .find(|rank| rank.unverified_role_id == role_id)
}

fn sub_role_rank(role_name: &str) -> Option<&'static Rank> {
    let (word, sub) = role_name.trim().rsplit_once(char::is_whitespace)?;
    let sub: i64 = sub.parse().ok()?;
    (1..=6).contains(&sub).then(|| by_role_word(word)).flatten()
}

pub fn ranks_without_role<'a>(role_names: impl IntoIterator<Item = &'a str>) -> Vec<&'static str> {
    let found: Vec<i64> = role_names
        .into_iter()
        .filter_map(sub_role_rank)
        .map(|rank| rank.tier)
        .collect();
    LADDER
        .iter()
        .filter(|rank| !found.contains(&rank.tier))
        .map(|rank| rank.name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leiter_entspricht_dem_matchmaking_update() {
        assert_eq!(
            KEYS,
            [
                "initiate",
                "seeker",
                "acolyte",
                "sentinel",
                "mystic",
                "ritualist",
                "emissary",
                "oracle",
                "phantom",
                "ascendant",
                "eternus"
            ]
        );
        assert!(LADDER.iter().zip(1..).all(|(rank, tier)| rank.tier == tier));
    }

    #[test]
    fn alte_namen_bleiben_auf_ihrer_stufe() {
        assert_eq!(by_role_word("Alchemist").map(|r| r.name), Some("Acolyte"));
        assert_eq!(by_role_word("arch").map(|r| r.name), Some("Emissary"));
        assert_eq!(by_chat_word("arkanist").map(|r| r.name), Some("Sentinel"));
        assert_eq!(by_chat_word("see"), None);
        for (short, name) in [("aco", "Acolyte"), ("sen", "Sentinel"), ("mys", "Mystic")] {
            assert_eq!(by_chat_word(short).map(|r| r.name), Some(name));
        }
    }

    #[test]
    fn jedes_rangkuerzel_wird_im_chat_gelesen() {
        for rank in LADDER.iter().filter(|rank| rank.short != GERMAN_WORD_SHORT) {
            assert_eq!(by_chat_word(rank.short).map(|r| r.tier), Some(rank.tier));
        }
        for (short, tier) in RETIRED_SHORTS {
            assert_eq!(by_chat_word(short).map(|r| r.tier), Some(tier));
        }
    }

    #[test]
    fn fehlende_rollen_werden_benannt() {
        let names = ["Initiate 1", "Alchemist 3", "Emi 2", "Acolyte"];
        let missing = ranks_without_role(names);
        assert!(!missing.contains(&"Initiate"));
        assert!(!missing.contains(&"Acolyte"));
        assert!(!missing.contains(&"Emissary"));
        assert!(missing.contains(&"Seeker"));
    }
}

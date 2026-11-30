use super::labels::{experience_label, time_labels};
use super::matching::MatchReason;

pub const COACHING_BASE_URL: &str = "https://deutsche-deadlock-community.de/coaching";

pub const COLLECTED_DM: &str = "Hey {coach_name}, ab heute laufen Coaching-Anfragen neu: Jede Anfrage bekommt eine Karte in {kanal_anfragen}, und passende Anfragen schicke ich dir zusätzlich per DM mit „Coaching übernehmen“ und „Keine Zeit“.

Gerade warten dort {anzahl_offen} ältere Anfragen auf einen Coach. Schau rein und übernimm, was zu dir passt.

Wie alles genau läuft, steht in der Coach-Hilfe: https://deutsche-deadlock-community.de/coaching/coach/hilfe";

pub const WELCOME_FIRST_NEW: &str = "Hey {coach_name}, schön, dass du als Coach dabei bist!";

pub const WELCOME_FIRST_EXISTING: &str =
    "Hey {coach_name}, das Coaching hat ein Update bekommen, und dafür brauche ich kurz deine Hilfe.";

pub const WELCOME_BODY: &str = "Damit du passende Anfragen vorgeschlagen bekommst, füll bitte dein Profil aus: Main Heroes, Wunsch-Helden, Rangbereich, Erfahrung und Zeiten. Das dauert etwa zwei Minuten: https://deutsche-deadlock-community.de/coaching/coach/profil

So läuft es: Neue Anfragen kommen in {kanal_anfragen} und per DM. Wer zuerst „Coaching übernehmen“ drückt, bekommt die Anfrage, danach geht es in einem Thread im {kanal_chat} weiter. Bist du eine Weile weg, trag im Profil Urlaub ein, dann bekommst du in der Zeit nichts.

Alles Weitere findest du in der Coach-Hilfe: https://deutsche-deadlock-community.de/coaching/coach/hilfe";

pub const LEGACY_THREAD_MESSAGE: &str = "{coach_mention} {spieler_mention} Ab heute läuft jedes Coaching in einem eigenen Thread, und eure Anfrage ist hierher umgezogen. Hier könnt ihr euch absprechen und einen Termin finden.

Sobald ihr gemeinsam im Coaching-Voice wart, ist das Coaching abgeschlossen. Klappt es bei dir als Coach doch nicht, gib die Anfrage unten mit „Freigeben“ an einen anderen Coach weiter.";

pub const COACH_FAQ_PINNED: &str = "Hier ist Platz für alle Fragen rund ums Coachen. Den Ablauf, eure Werkzeuge und was wir von Coaches erwarten, findet ihr in der Coach-Hilfe: https://deutsche-deadlock-community.de/coaching/coach/hilfe";

pub const SUGGESTION_DM: &str = "Neue Coaching-Anfrage von {spieler}

{details}

Warum du sie bekommst: {grund}{precheck}

Wer zuerst „Coaching übernehmen“ drückt, bekommt die Anfrage. Alle Infos findest du hier: {link}";

pub const WISH_DM: &str = "{spieler} hat dich als Wunschcoach angegeben!

{details}

Die Anfrage ist gleichzeitig für alle anderen Coaches offen. Wer zuerst „Coaching übernehmen“ drückt, bekommt sie.{precheck}

Alle Infos findest du hier: {link}";

pub const ASSIGNMENT_DM: &str = "Die Anfrage von {spieler} wartet seit 7 Tagen auf einen Coach, deshalb habe ich sie dir zugewiesen.

{details}

Bitte antworte bis {frist}: Drück „Coaching übernehmen“ oder „Keine Zeit“. Ohne Antwort geht die Anfrage an den nächsten Coach. Alle Infos findest du hier: {link}";

pub const HANDOFF_DM: &str = "Das Coaching von {spieler} ist seit 21 Tagen angenommen, aber es gab noch kein gemeinsames Voice. Deshalb gebe ich es an dich weiter.

{details}

Bitte antworte bis {frist}: Drück „Coaching übernehmen“ oder „Keine Zeit“. Ohne Antwort geht es an den nächsten Coach. Alle Infos findest du hier: {link}";

pub const OWNER_FALLBACK_DM: &str = "Die Anfrage von {spieler} hat bisher kein Coach übernommen, alle wurden schon gefragt. Sie liegt jetzt bei dir.

{details}

Alle Infos findest du hier: {link}";

pub const ALREADY_CLAIMED: &str = "Diese Anfrage ist bereits vergeben.";

pub const SESSION_NOT_ACTIVE: &str = "Diese Session läuft nicht mehr.";

pub const THREAD_PANEL: &str = "{coach_mention} {spieler_mention} Hier läuft euer Coaching. Sprecht euch ab und findet einen Termin.

Sobald ihr gemeinsam im Coaching-Voice wart, ist das Coaching abgeschlossen. Klappt es bei dir als Coach doch nicht, gib die Anfrage unten mit „Freigeben“ an einen anderen Coach weiter.";

pub const THREAD_NAME: &str = "Coaching {spieler}";

pub const THREAD_NAME_HERO: &str = "Coaching {spieler} ({held})";

pub const CLAIM_SUCCESS: &str = "Die Anfrage gehört jetzt dir. Weiter geht es im Thread: {thread}";

pub const CLAIM_SUCCESS_NO_THREAD: &str = "Die Anfrage gehört jetzt dir. Den Thread konnte ich gerade nicht anlegen, ich versuche es gleich noch einmal.";

pub const RELEASED_AFTER_CLAIM: &str = "Du hast die Anfrage freigegeben. Sie ist wieder für alle Coaches offen, und du stehst bei ihr unter „Keine Zeit“.";

pub const COACH_CHAT_FALLBACK: &str =
    "{coach_mention} Ich konnte dir keine DM schicken, deshalb schreibe ich dir hier: {nachricht}";

pub const REMINDER_14: &str = "{coach_mention} {spieler_mention} Euer Coaching ist seit 14 Tagen angenommen, aber ihr wart noch nicht zusammen im Coaching-Voice. Sucht euch am besten gleich einen Termin. Klappt es bei dir als Coach nicht, gib die Anfrage unten mit „Freigeben“ weiter.";

pub const TAKEAWAY_LINK_DM: &str = "Danke für dein Coaching mit {spieler}! Trag hier kurz die wichtigsten Punkte für deinen Spieler ein, das dauert nur ein paar Minuten: {link}";

pub const TAKEAWAY_REMINDER_DM: &str = "Kleine Erinnerung: Für dein Coaching mit {spieler} fehlen noch die Key Takeaways. Hier kannst du sie eintragen: {link}";

pub const PLAYER_DASHBOARD_DM: &str = "Dein Coaching mit {coach} ist abgeschlossen. Deine Takeaways, Ziele und Termine findest du unter Mein Coaching: https://deutsche-deadlock-community.de/coaching/mein-coaching

Möchtest du noch ein Coaching, stell einfach eine neue Anfrage.";

pub const PLAYER_DASHBOARD_THREAD: &str = "{spieler_mention} Das Coaching ist abgeschlossen. Deine Takeaways, Ziele und Termine findest du unter Mein Coaching: https://deutsche-deadlock-community.de/coaching/mein-coaching

Für ein weiteres Coaching stell einfach eine neue Anfrage.";

pub const ONBOARDING_REMINDER: &str = "Hey {coach_name}, dein Coach-Profil ist noch nicht vollständig. Trag Main Heroes, Wunsch-Helden, Rangbereich, Erfahrung und Zeiten ein, dann bekommst du Anfragen, die zu dir passen: https://deutsche-deadlock-community.de/coaching/coach/profil";

pub const BUTTON_CLAIM: &str = "Coaching übernehmen";

pub const BUTTON_NO_TIME: &str = "Keine Zeit";

pub const HANDOFF_DECLINED: &str =
    "Alles klar, du stehst bei dieser Anfrage unter „Keine Zeit“. Ich frage den nächsten Coach.";

const DETAILS: &str = "Held: {held}
Rang: {rang}
Erfahrung: {erfahrung}
Zeiten: {zeiten}";

const PRECHECK: &str =
    "\n\nPre-Check: {spiele} Spiele, {siegquote} % Siegquote, KDA {kda}, meist gespielt: {helden}";

const NO_HERO: &str = "Kein bestimmter Held";
const NO_VALUE: &str = "Keine Angabe";

const REASON_HERO: &str = "Der Held steht in deinem Profil.";
const REASON_RANK: &str = "Der Rang liegt in deinem Bereich.";
const REASON_HERO_RANK: &str = "Held und Rang passen zu deinem Profil.";
const REASON_EMPTY_PROFILE: &str = "Dein Profil ist noch leer, deshalb bekommst du alle Anfragen.";
const REASON_WISH: &str = "Du wurdest als Wunschcoach angegeben.";
const REASON_NO_MATCH: &str =
    "Die Anfrage passt auf niemanden genau, deshalb geht sie an alle Coaches.";

pub struct RequestDetails<'a> {
    pub bot_request_id: i32,
    pub player: &'a str,
    pub hero: Option<&'a str>,
    pub rank: &'a str,
    pub experience_key: Option<&'a str>,
    pub time_keys: &'a [String],
}

pub struct PrecheckSummary {
    pub matches: u32,
    pub win_rate_percent: f64,
    pub avg_kda: String,
    pub top_heroes: Vec<String>,
}

fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let value = after.find('}').and_then(|end| {
            values
                .iter()
                .find(|(key, _)| *key == &after[..end])
                .map(|(_, value)| (end, *value))
        });
        match value {
            Some((end, value)) => {
                out.push_str(value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn non_empty<'a>(value: &'a str, fallback: &'a str) -> &'a str {
    if value.trim().is_empty() {
        fallback
    } else {
        value
    }
}

pub fn request_link(bot_request_id: i32) -> String {
    format!("{COACHING_BASE_URL}/coach/anfragen#anfrage-{bot_request_id}")
}

pub fn session_link(session_id: &str) -> String {
    format!("{COACHING_BASE_URL}/coach/coachings/{session_id}")
}

pub fn discord_timestamp(unix: i64) -> String {
    format!("<t:{unix}:f>")
}

pub fn reason_text(reason: MatchReason) -> &'static str {
    match reason {
        MatchReason::Hero => REASON_HERO,
        MatchReason::Rank => REASON_RANK,
        MatchReason::HeroRank => REASON_HERO_RANK,
        MatchReason::EmptyProfile => REASON_EMPTY_PROFILE,
        MatchReason::Wish => REASON_WISH,
        MatchReason::NoMatch => REASON_NO_MATCH,
    }
}

pub fn request_details(details: &RequestDetails<'_>) -> String {
    let times = time_labels(details.time_keys);
    fill(
        DETAILS,
        &[
            (
                "held",
                details
                    .hero
                    .map_or(NO_HERO, |hero| non_empty(hero, NO_HERO)),
            ),
            ("rang", non_empty(details.rank, NO_VALUE)),
            (
                "erfahrung",
                details.experience_key.map_or(NO_VALUE, experience_label),
            ),
            ("zeiten", non_empty(&times, NO_VALUE)),
        ],
    )
}

pub fn precheck_block(summary: Option<&PrecheckSummary>) -> String {
    let Some(summary) = summary else {
        return String::new();
    };
    let heroes = summary.top_heroes.join(", ");
    fill(
        PRECHECK,
        &[
            ("spiele", &summary.matches.to_string()),
            ("siegquote", &format!("{:.0}", summary.win_rate_percent)),
            ("kda", non_empty(&summary.avg_kda, NO_VALUE)),
            ("helden", non_empty(&heroes, NO_VALUE)),
        ],
    )
}

pub fn collected_dm(coach_name: &str, kanal_anfragen: &str, anzahl_offen: usize) -> String {
    fill(
        COLLECTED_DM,
        &[
            ("coach_name", coach_name),
            ("kanal_anfragen", kanal_anfragen),
            ("anzahl_offen", &anzahl_offen.to_string()),
        ],
    )
}

pub fn welcome_dm(
    coach_name: &str,
    existing_coach: bool,
    kanal_anfragen: &str,
    kanal_chat: &str,
) -> String {
    let first = if existing_coach {
        WELCOME_FIRST_EXISTING
    } else {
        WELCOME_FIRST_NEW
    };
    let text = format!("{first}\n\n{WELCOME_BODY}");
    fill(
        &text,
        &[
            ("coach_name", coach_name),
            ("kanal_anfragen", kanal_anfragen),
            ("kanal_chat", kanal_chat),
        ],
    )
}

pub fn legacy_thread_message(coach_mention: &str, spieler_mention: &str) -> String {
    fill(
        LEGACY_THREAD_MESSAGE,
        &[
            ("coach_mention", coach_mention),
            ("spieler_mention", spieler_mention),
        ],
    )
}

pub fn coach_faq_pinned() -> &'static str {
    COACH_FAQ_PINNED
}

pub fn suggestion_dm(
    details: &RequestDetails<'_>,
    reason: MatchReason,
    precheck: Option<&PrecheckSummary>,
) -> String {
    fill(
        SUGGESTION_DM,
        &[
            ("spieler", details.player),
            ("details", &request_details(details)),
            ("grund", reason_text(reason)),
            ("precheck", &precheck_block(precheck)),
            ("link", &request_link(details.bot_request_id)),
        ],
    )
}

pub fn wish_dm(details: &RequestDetails<'_>, precheck: Option<&PrecheckSummary>) -> String {
    fill(
        WISH_DM,
        &[
            ("spieler", details.player),
            ("details", &request_details(details)),
            ("precheck", &precheck_block(precheck)),
            ("link", &request_link(details.bot_request_id)),
        ],
    )
}

pub fn assignment_dm(details: &RequestDetails<'_>, respond_by_unix: i64) -> String {
    window_dm(ASSIGNMENT_DM, details, respond_by_unix)
}

pub fn handoff_dm(details: &RequestDetails<'_>, respond_by_unix: i64) -> String {
    window_dm(HANDOFF_DM, details, respond_by_unix)
}

fn window_dm(template: &str, details: &RequestDetails<'_>, respond_by_unix: i64) -> String {
    fill(
        template,
        &[
            ("spieler", details.player),
            ("details", &request_details(details)),
            ("frist", &discord_timestamp(respond_by_unix)),
            ("link", &request_link(details.bot_request_id)),
        ],
    )
}

pub fn owner_fallback_dm(details: &RequestDetails<'_>) -> String {
    fill(
        OWNER_FALLBACK_DM,
        &[
            ("spieler", details.player),
            ("details", &request_details(details)),
            ("link", &request_link(details.bot_request_id)),
        ],
    )
}

pub fn session_not_active() -> &'static str {
    SESSION_NOT_ACTIVE
}

pub fn already_claimed() -> &'static str {
    ALREADY_CLAIMED
}

pub fn thread_panel(coach_mention: &str, spieler_mention: &str) -> String {
    fill(
        THREAD_PANEL,
        &[
            ("coach_mention", coach_mention),
            ("spieler_mention", spieler_mention),
        ],
    )
}

pub fn thread_name(spieler: &str, hero: Option<&str>) -> String {
    let name = match hero.map(str::trim).filter(|hero| !hero.is_empty()) {
        Some(hero) => fill(THREAD_NAME_HERO, &[("spieler", spieler), ("held", hero)]),
        None => fill(THREAD_NAME, &[("spieler", spieler)]),
    };
    name.chars().take(100).collect()
}

pub fn claim_success(thread_id: Option<u64>) -> String {
    match thread_id {
        Some(thread_id) => fill(CLAIM_SUCCESS, &[("thread", &format!("<#{thread_id}>"))]),
        None => CLAIM_SUCCESS_NO_THREAD.to_string(),
    }
}

pub fn released_after_claim() -> &'static str {
    RELEASED_AFTER_CLAIM
}

pub fn coach_chat_fallback(coach_mention: &str, nachricht: &str) -> String {
    fill(
        COACH_CHAT_FALLBACK,
        &[("coach_mention", coach_mention), ("nachricht", nachricht)],
    )
}

pub fn reminder_14(coach_mention: &str, spieler_mention: &str) -> String {
    fill(
        REMINDER_14,
        &[
            ("coach_mention", coach_mention),
            ("spieler_mention", spieler_mention),
        ],
    )
}

pub fn takeaway_link_dm(spieler: &str, session_id: &str) -> String {
    fill(
        TAKEAWAY_LINK_DM,
        &[("spieler", spieler), ("link", &session_link(session_id))],
    )
}

pub fn takeaway_reminder_dm(spieler: &str, session_id: &str) -> String {
    fill(
        TAKEAWAY_REMINDER_DM,
        &[("spieler", spieler), ("link", &session_link(session_id))],
    )
}

pub fn player_dashboard_dm(coach: &str) -> String {
    fill(PLAYER_DASHBOARD_DM, &[("coach", coach)])
}

pub fn player_dashboard_thread(spieler_mention: &str) -> String {
    fill(
        PLAYER_DASHBOARD_THREAD,
        &[("spieler_mention", spieler_mention)],
    )
}

pub fn onboarding_reminder(coach_name: &str) -> String {
    fill(ONBOARDING_REMINDER, &[("coach_name", coach_name)])
}

pub fn handoff_declined() -> &'static str {
    HANDOFF_DECLINED
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_templates() -> Vec<&'static str> {
        vec![
            COLLECTED_DM,
            WELCOME_FIRST_NEW,
            WELCOME_FIRST_EXISTING,
            WELCOME_BODY,
            LEGACY_THREAD_MESSAGE,
            COACH_FAQ_PINNED,
            SUGGESTION_DM,
            WISH_DM,
            ASSIGNMENT_DM,
            HANDOFF_DM,
            OWNER_FALLBACK_DM,
            HANDOFF_DECLINED,
            ALREADY_CLAIMED,
            THREAD_PANEL,
            THREAD_NAME,
            THREAD_NAME_HERO,
            CLAIM_SUCCESS,
            CLAIM_SUCCESS_NO_THREAD,
            RELEASED_AFTER_CLAIM,
            COACH_CHAT_FALLBACK,
            REMINDER_14,
            TAKEAWAY_LINK_DM,
            TAKEAWAY_REMINDER_DM,
            PLAYER_DASHBOARD_DM,
            PLAYER_DASHBOARD_THREAD,
            ONBOARDING_REMINDER,
            DETAILS,
            PRECHECK,
        ]
    }

    #[test]
    fn texts_avoid_dashes_and_admin_host() {
        for text in all_templates() {
            assert!(!text.contains('\u{2014}'), "em dash in {text}");
            assert!(!text.contains('\u{2013}'), "en dash in {text}");
            assert!(!text.contains(" - "), "dash break in {text}");
            assert!(!text.contains("admin."), "admin host in {text}");
            for url in text.split_whitespace().filter(|w| w.starts_with("http")) {
                assert!(url.starts_with(COACHING_BASE_URL), "foreign link {url}");
            }
        }
    }

    #[test]
    fn launch_texts_fill_every_placeholder() {
        let collected = collected_dm("Gara", "<#1>", 4);
        assert!(collected.starts_with("Hey Gara, ab heute"));
        assert!(collected.contains("Gerade warten dort 4 ältere Anfragen"));
        let welcome = welcome_dm("Gara", true, "<#1>", "<#2>");
        assert!(welcome.starts_with(
            "Hey Gara, das Coaching hat ein Update bekommen, und dafür brauche ich kurz deine Hilfe.\n\nDamit du"
        ));
        assert!(welcome.contains("im <#2> weiter"));
        let thread = legacy_thread_message("<@1>", "<@2>");
        assert!(thread.starts_with("<@1> <@2> Ab heute"));
        for text in [collected, welcome, thread] {
            assert!(!text.contains('{'), "unfilled placeholder in {text}");
        }
    }

    #[test]
    fn fill_does_not_expand_placeholders_inside_values() {
        assert_eq!(
            coach_chat_fallback("<@1>", "{coach_mention} {x"),
            "<@1> Ich konnte dir keine DM schicken, deshalb schreibe ich dir hier: {coach_mention} {x"
        );
    }

    #[test]
    fn suggestion_dm_names_reason_details_precheck_and_card_link() {
        let keys = vec!["werktags_abend".to_string(), "flexibel".to_string()];
        let details = RequestDetails {
            bot_request_id: 81,
            player: "Spieler",
            hero: Some("Haze"),
            rank: "Oracle",
            experience_key: Some("erfahren"),
            time_keys: &keys,
        };
        let precheck = PrecheckSummary {
            matches: 20,
            win_rate_percent: 55.4,
            avg_kda: "3.1".to_string(),
            top_heroes: vec!["Haze".to_string(), "Vindicta".to_string()],
        };
        let text = suggestion_dm(&details, MatchReason::HeroRank, Some(&precheck));
        assert!(text.contains("Held: Haze\nRang: Oracle\nErfahrung: Erfahren (300 bis 1000 Spiele)\nZeiten: Werktags abends, Flexibel"));
        assert!(text.contains(REASON_HERO_RANK));
        assert!(text.contains(
            "Pre-Check: 20 Spiele, 55 % Siegquote, KDA 3.1, meist gespielt: Haze, Vindicta"
        ));
        assert!(text.ends_with(
            "https://deutsche-deadlock-community.de/coaching/coach/anfragen#anfrage-81"
        ));
        assert!(!text.contains('{'));
        let without = suggestion_dm(&details, MatchReason::NoMatch, None);
        assert!(!without.contains("Pre-Check"));
    }
}

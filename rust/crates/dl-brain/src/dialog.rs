pub use brain_contracts::bot_tasks::{MAX_DISCORD_QUESTION_CHARS, MAX_DISCORD_USER_QUESTIONS};
use brain_contracts::discord_task::bounded_user_exchanges;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UserDialog {
    questions: Vec<String>,
    answers: Vec<String>,
}

impl UserDialog {
    pub fn bounded(history: &[(String, String)], current: &str) -> Self {
        let (questions, answers): (Vec<String>, Vec<String>) = history.iter().cloned().unzip();
        let (questions, answers) = bounded_user_exchanges(&questions, &answers, current);
        Self { questions, answers }
    }

    pub fn questions(&self) -> &[String] {
        &self.questions
    }

    pub fn answers(&self) -> &[String] {
        &self.answers
    }

    pub fn is_empty(&self) -> bool {
        self.questions.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use brain_contracts::discord_task::DiscordTaskRequest;

    fn request(dialog: &UserDialog, current: &str) -> DiscordTaskRequest {
        DiscordTaskRequest {
            query: brain_contracts::Query {
                answer_context: None,
                request_id: "dialog-1".into(),
                conversation_id: "dialog-1".into(),
                text: current.into(),
                domain: None,
                requested_scopes: ["bot.public".to_owned()].into(),
                profile: brain_contracts::AnswerProfile::Explain,
                patch: None,
                mode: None,
                images: Vec::new(),
                dialog: Vec::new(),
            },
            user_questions: dialog.questions().to_vec(),
            user_answers: dialog.answers().to_vec(),
        }
    }

    #[test]
    fn worst_case_history_stays_paired_and_valid_for_the_brain() {
        let history: Vec<(String, String)> = (0..6)
            .map(|index| {
                (
                    format!("Frage {index} {}", "ä".repeat(900)),
                    format!("Antwort {index} {}", "ö".repeat(3800)),
                )
            })
            .collect();
        let dialog = UserDialog::bounded(&history, "Und jetzt?");
        assert!(!dialog.is_empty());
        assert_eq!(dialog.questions().len(), dialog.answers().len());
        for (question, answer) in dialog.questions().iter().zip(dialog.answers()) {
            let index = question.split(' ').nth(1).expect("Index");
            assert!(answer.starts_with(&format!("Antwort {index} ")), "{answer}");
        }
        assert_eq!(
            dialog.questions().last().map(String::as_str),
            Some(history[5].0.as_str())
        );
        request(&dialog, "Und jetzt?")
            .validate()
            .expect("Brain nimmt den begrenzten Verlauf an");
    }

    #[test]
    fn unanswered_current_question_and_empty_questions_drop_out() {
        let history = vec![
            (
                "Welche Items passen zu Abrams?".to_owned(),
                "Spirit-Items.".to_owned(),
            ),
            (" ".to_owned(), "verwaist".to_owned()),
            ("Und für Haze?".to_owned(), String::new()),
        ];
        let dialog = UserDialog::bounded(&history, "Und für Haze?");
        assert_eq!(dialog.questions(), ["Welche Items passen zu Abrams?"]);
        assert_eq!(dialog.answers(), ["Spirit-Items."]);
        request(&dialog, "Und für Haze?")
            .validate()
            .expect("gültiger Verlauf");
    }

    #[test]
    fn answered_repeat_of_the_current_question_stays_as_context() {
        let history = vec![("Und für Haze?".to_owned(), "Waffen-Items.".to_owned())];
        let dialog = UserDialog::bounded(&history, "Und für Haze?");
        assert_eq!(dialog.questions(), ["Und für Haze?"]);
        assert_eq!(dialog.answers(), ["Waffen-Items."]);
        request(&dialog, "Und für Haze?")
            .validate()
            .expect("gültiger Verlauf");
    }
}

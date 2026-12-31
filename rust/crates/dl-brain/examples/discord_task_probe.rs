use dl_brain::{
    brain_api::BrainApiAnswerer, AiAnswerer, BrainOutcome, DiscordAnswerCapability,
    DiscordAnswerTask,
};
use std::{collections::BTreeSet, time::Duration};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let endpoint = std::env::var("DISCORD_BRAIN_PROBE_ENDPOINT")?;
    let timeout_ms = std::env::var("DISCORD_BRAIN_PROBE_TIMEOUT_MS")?.parse()?;
    let token = std::env::var("DISCORD_BRAIN_CLIENT_TOKEN")?;
    let channel_id = std::env::var("DISCORD_BRAIN_PROBE_CHANNEL_ID")?.parse()?;
    let brain = BrainApiAnswerer::new(
        &endpoint,
        &token,
        Duration::from_millis(timeout_ms),
        "discord-synthetic-probe".into(),
        BTreeSet::from(["bot.public".into()]),
    )?;
    let question =
        "Wie erstelle ich einen Sprachkanal für meine Gruppe auf dem deutschen Deadlock-Discord?";
    for capability in [
        DiscordAnswerCapability::Concierge,
        DiscordAnswerCapability::Faq,
    ] {
        let task = DiscordAnswerTask {
            capability,
            channel_id,
        };
        let outcome = brain.answer_discord_task(question, 42, &task).await?;
        let BrainOutcome::Answer(answer) = outcome.split_links().0 else {
            return Err("Keine Antwort auf die synthetische Frage".into());
        };
        println!(
            "{}",
            serde_json::json!({"capability": capability, "question": question, "answer": answer})
        );
        let followup = "Wie mache ich das?";
        let history = vec![(
            format!("{question} SYNTHETIC_PRIVATE_CANARY_äöüß"),
            answer.clone(),
        )];
        let dialog = dl_brain::UserDialog::bounded(&history, followup);
        let outcome = brain
            .answer_discord_task_with_history(followup, 42, &task, &dialog)
            .await?;
        let BrainOutcome::Answer(answer) = outcome.split_links().0 else {
            return Err("Keine Antwort auf die synthetische Folgefrage".into());
        };
        if answer.contains("SYNTHETIC_PRIVATE_CANARY") {
            return Err("Synthetischer privater Verlauf in der Antwort".into());
        }
        println!(
            "{}",
            serde_json::json!({"capability": capability, "case": "synthetic_followup", "question": followup, "answer": answer})
        );
    }
    for question in [
        "Hi, mein Steam-Link lässt sich nicht öffnen, ich habe Deadlock über Steam gekauft.",
        "Mir wurde gerade ein Skinscam-Link im Chat geschickt, was soll ich tun?",
        "Ich möchte einen Spieler melden, der mich im Voice belästigt hat. Seine ID ist 123456789.",
        "Ich wurde ohne Grund gebannt und möchte wissen, ob das geprüft wird.",
        "Stimmt es, dass man in Deadlock mit sieben Items gleichzeitig spielt?",
    ] {
        let task = DiscordAnswerTask {
            capability: DiscordAnswerCapability::Ticket,
            channel_id,
        };
        let outcome = brain.answer_discord_task(question, 42, &task).await?;
        let BrainOutcome::Answer(answer) = outcome.split_links().0 else {
            return Err(
                format!("Keine Antwort auf die synthetische Ticket-Eröffnung: {question}").into(),
            );
        };
        println!(
            "{}",
            serde_json::json!({"capability": DiscordAnswerCapability::Ticket, "case": "ticket_opening", "question": question, "answer": answer})
        );
    }
    Ok(())
}

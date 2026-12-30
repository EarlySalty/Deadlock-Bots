use clap::{Subcommand, ValueEnum};
use dl_guild_settings::multi_server::{self, Change, OwnerSource, Row, Stoppable};
use sqlx::PgPool;

#[derive(Clone, Copy, ValueEnum)]
pub enum Toggle {
    On,
    Off,
}

#[derive(Subcommand)]
pub enum Action {
    Show,
    Set {
        #[arg(long)]
        foreign: Option<Toggle>,
        #[arg(long)]
        stop: Vec<String>,
        #[arg(long)]
        resume: Vec<String>,
        #[arg(long)]
        actor: Option<i64>,
    },
}

pub async fn run(pool: &PgPool, action: Action) -> anyhow::Result<String> {
    let row = multi_server::row(pool).await?;
    match action {
        Action::Show => Ok(describe(row.as_ref())),
        Action::Set {
            foreign,
            stop,
            resume,
            actor,
        } => {
            let change = Change {
                foreign_enabled: foreign.map(|toggle| matches!(toggle, Toggle::On)),
                stop: stop
                    .iter()
                    .map(|value| value.parse::<Stoppable>())
                    .collect::<Result<_, _>>()?,
                resume,
            };
            let revision = row.map_or(0, |row| row.revision);
            let saved =
                multi_server::update(pool, revision, &change, actor, OwnerSource::AdminTool)
                    .await?;
            Ok(describe(Some(&saved)))
        }
    }
}

fn describe(row: Option<&Row>) -> String {
    let Some(row) = row else {
        return "no row, foreign servers are off".to_owned();
    };
    let effective = if row.interpret().is_ok() {
        ""
    } else {
        " (unknown entry, foreign servers are off)"
    };
    format!(
        "foreign={} stopped=[{}] revision={}{effective}",
        if row.foreign_enabled { "on" } else { "off" },
        row.stopped_features.join(","),
        row.revision,
    )
}

use std::process::ExitCode;

use dl_central_migrate::guild_backfill::run_from_process;

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    match run_from_process(&args).await {
        Ok(report) => {
            eprintln!("{report}");
            if report.is_clean() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("guild_backfill: {error}");
            ExitCode::FAILURE
        }
    }
}

//! Binary entrypoint for the `lez-registry` CLI, handling execution, error formatting, and exit codes.

use lez_registry_cli::{exit_code, output::ErrorJson, Cli};

#[tokio::main]
async fn main() {
    let cli = Cli::parse_cli();
    let json = cli.json;

    if let Err(err) = lez_registry_cli::run(cli).await {
        let code = err.exit_code();
        if !err.already_printed() {
            if json {
                let msg = err.to_string();
                let payload = ErrorJson {
                    status: err.json_status(),
                    exit_code: code,
                    error: &msg,
                };
                if let Ok(text) = serde_json::to_string(&payload) {
                    eprintln!("{text}");
                } else {
                    eprintln!("error: {msg}");
                }
            } else {
                eprintln!("error: {err}");
            }
        }
        std::process::exit(code);
    }

    std::process::exit(exit_code::OK);
}

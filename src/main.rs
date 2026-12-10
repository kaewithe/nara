use std::process::ExitCode;

use console::style;

fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .without_time()
        .init();

    match nara::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{} {error}", style("error:").red().bold());
            for cause in error.chain().skip(1) {
                eprintln!("  {} {cause}", style("cause:").dim());
            }
            ExitCode::FAILURE
        }
    }
}

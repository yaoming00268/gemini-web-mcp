use anyhow::Result;
use gemini_web_mcp::cli;
use gemini_web_mcp::config::AppConfig;
use gemini_web_mcp::mcp;
use std::path::PathBuf;

fn main() -> Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let mut data_dir: Option<PathBuf> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < raw_args.len() {
        if raw_args[i] == "--data-dir" && i + 1 < raw_args.len() {
            data_dir = Some(PathBuf::from(&raw_args[i + 1]));
            i += 2;
        } else {
            positional.push(raw_args[i].clone());
            i += 1;
        }
    }

    let cfg = AppConfig::load_or_create(data_dir)?;
    let mode = positional.first().map(String::as_str).unwrap_or("gui");

    match mode {
        "mcp" | "serve-mcp" => {
            let no_autostart = positional.iter().any(|a| a == "--no-autostart");
            mcp::run_stdio_server(cfg, !no_autostart)
        }
        "cli" => cli::run_cli(&cfg, &positional[1..]),
        "help" | "-h" | "--help" => {
            cli::print_help();
            Ok(())
        }
        "daemon" => {
            #[cfg(target_os = "windows")]
            {
                gemini_web_mcp::gui::run_gui(cfg, true)
            }
            #[cfg(not(target_os = "windows"))]
            {
                anyhow::bail!("embedded WebView2 daemon is currently targeted for Windows; use `mcp` or `cli`")
            }
        }
        "gui" => {
            #[cfg(target_os = "windows")]
            {
                let start_hidden = positional.iter().any(|a| a == "--hidden" || a == "--background");
                gemini_web_mcp::gui::run_gui(cfg, start_hidden)
            }
            #[cfg(not(target_os = "windows"))]
            {
                anyhow::bail!("embedded WebView2 GUI is currently targeted for Windows; use `mcp` or `cli`")
            }
        }
        other => {
            // Convenience: allow direct subcommand invocation without `cli` prefix if it matches help/status/etc.
            cli::run_cli(&cfg, &[other.to_string()].into_iter().chain(positional.into_iter().skip(1)).collect::<Vec<_>>())
        }
    }
}

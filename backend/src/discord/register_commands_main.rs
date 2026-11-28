//! `cargo run --bin register-discord-commands`: registers the planner's slash commands with Discord, with the bot token of
//! the settings (`discord.token`, or `DISCORD_TOKEN`), removes the copies JDA registered in each server, and uploads the
//! gamemode emojis the bot doesn't have yet (the PNGs of `discord-emojis/`, built into this binary).
//!
//! A step done by hand once for each bot (docs/rust-switch.md), and again only when the commands or emojis change.

use std::process::ExitCode;

use bnplanner::config::Config;
use bnplanner::discord::DiscordApi;
use bnplanner::discord::commands::register_commands;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    tracing_subscriber::fmt().with_ansi(false).init();

    let config = match Config::from_environment() {
        Ok(config) => config,
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    };
    if config.discord.token.is_empty() {
        eprintln!("Set the bot token in discord.token, or DISCORD_TOKEN");
        return ExitCode::FAILURE;
    }

    match register_commands(&DiscordApi::new(&config.discord.token)).await {
        Ok(registered) => {
            println!(
                "Registered /planner for application {}, removed JDA's copies from {} servers",
                registered.application_id,
                registered.cleared_guilds.len()
            );
            if registered.uploaded_emojis.is_empty() {
                println!("The bot has all gamemode emojis already");
            } else {
                println!(
                    "Uploaded the emojis {}",
                    registered.uploaded_emojis.join(", ")
                );
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("Could not register the commands: {error}");
            ExitCode::FAILURE
        }
    }
}

use clap::Parser;
use polyphony::ui::app::{LaunchArgs, run};

#[derive(Parser, Debug)]
#[command(name = "polyphony", version, about = "Native Rust YouTube Music client")]
struct Cli {
    #[arg(short, long)]
    search: Option<String>,
    #[arg(long)]
    play_song: Option<String>,
    #[arg(long)]
    play_group: Option<String>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    artist: Option<String>,
    #[arg(trailing_var_arg = true)]
    query: Vec<String>,
}

fn main() {
    polyphony::log::init();
    let cli = Cli::parse();
    let search = cli.search.or_else(|| {
        if cli.play_song.is_none() && cli.play_group.is_none() && !cli.query.is_empty() {
            Some(cli.query.join(" "))
        } else {
            None
        }
    });
    run(LaunchArgs {
        search,
        play_song: cli.play_song,
        play_group: cli.play_group,
        title: cli.title,
        artist: cli.artist,
    });
}

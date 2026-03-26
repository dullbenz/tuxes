use clap::Parser;

#[derive(Parser)]
#[command(name = "tuxes", about = "Monorepo productivity platform")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Hash files and directories using BLAKE3
    Hash {
        /// Path to scan
        #[arg(default_value = ".")]
        path: String,
    },
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();

    match cli.command {
        Command::Hash { path } => {
            let root = std::path::Path::new(&path);
            match tuxes_hash::scan(root) {
                Ok(tree) => {
                    println!("{}", tree.root_hash());
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
}

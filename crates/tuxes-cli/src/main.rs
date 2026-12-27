use clap::Parser;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use tuxes_hash::{IncrementalScanner, ScanOptions};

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
        path: PathBuf,
        /// After printing the initial root, read one JSON array of relative paths per line.
        #[arg(long)]
        updates: bool,
        /// Read all included file contents without using the disk cache.
        #[arg(long)]
        no_cache: bool,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    match Cli::parse().command {
        Command::Hash {
            path,
            updates,
            no_cache,
        } => {
            let options = ScanOptions {
                max_file_size: u64::MAX,
                ..ScanOptions::default()
            };
            let ci = std::env::var_os("CI")
                .is_some_and(|value| value != "false" && value != "0" && !value.is_empty());
            let directory = if no_cache || ci {
                None
            } else {
                dirs::cache_dir()
            };
            let mut scanner = match directory {
                Some(directory) => IncrementalScanner::new_with_cache(
                    &path,
                    options,
                    &directory.join("tuxes").join("scanner"),
                )?,
                None => IncrementalScanner::new(&path, options)?,
            };
            let mut out = io::stdout().lock();
            writeln!(out, "{}", scanner.tree().root_hash())?;
            out.flush()?;
            save_cache(&mut scanner);
            if updates {
                let result = process_updates(&mut scanner, io::stdin().lock(), out);
                save_cache(&mut scanner);
                result?;
            }
        }
    }
    Ok(())
}

fn save_cache(scanner: &mut IncrementalScanner) {
    if let Err(error) = scanner.save_cache() {
        tracing::warn!(%error, "Could not save the local hash cache");
    }
}

fn process_updates(
    scanner: &mut IncrementalScanner,
    input: impl BufRead,
    mut output: impl Write,
) -> Result<(), Box<dyn std::error::Error>> {
    for line in input.lines() {
        let changes: Vec<PathBuf> = serde_json::from_str(&line?)?;
        scanner.update(&changes)?;
        writeln!(output, "{}", scanner.tree().root_hash())?;
        output.flush()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_batch_emits_a_root_and_malformed_input_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a");
        std::fs::write(&file, "hello").unwrap();
        let mut scanner = IncrementalScanner::new(tmp.path(), ScanOptions::default()).unwrap();
        let initial = *scanner.tree().root_hash();
        std::fs::rename(&file, tmp.path().join("b")).unwrap();
        let mut output = Vec::new();
        process_updates(&mut scanner, b"[\"a\",\"b\"]\n[]\n".as_slice(), &mut output).unwrap();
        let fresh = *tuxes_hash::scan(tmp.path()).unwrap().root_hash();
        assert_ne!(initial, fresh);
        assert_eq!(output, format!("{fresh}\n{fresh}\n").as_bytes());
        assert!(process_updates(&mut scanner, b"bad\n".as_slice(), output).is_err());
    }
}

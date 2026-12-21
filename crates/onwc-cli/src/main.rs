use clap::{Parser, Subcommand, ValueEnum};
use onwc_core::text::{self, LineEnding};
use std::{fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(name = "onwc", version, about = "OwnConv: conversor local de archivos")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Eol {
    Lf,
    Crlf,
}

#[derive(Subcommand)]
enum Cmd {
    /// Convierte un archivo de texto (codificación y saltos de línea).
    Text {
        input: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
        /// Codificación de origen.
        #[arg(long, default_value = "utf-8")]
        from: String,
        /// Codificación de destino.
        #[arg(long, default_value = "utf-8")]
        to: String,
        /// Saltos de línea de destino (por defecto se conservan).
        #[arg(long, value_enum)]
        eol: Option<Eol>,
    },
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    match cli.cmd {
        Cmd::Text { input, output, from, to, eol } => {
            let mut s = text::decode(&fs::read(&input)?, &from)?;
            if let Some(e) = eol {
                let e = match e {
                    Eol::Lf => LineEnding::Lf,
                    Eol::Crlf => LineEnding::Crlf,
                };
                s = text::convert_line_endings(&s, e);
            }
            let bytes = text::encode(&s, &to)?;
            // Escritura atómica: temporal + renombrado.
            let tmp = output.with_extension("onwc-tmp");
            fs::write(&tmp, bytes)?;
            fs::rename(&tmp, &output)?;
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("onwc: {e}");
            ExitCode::FAILURE
        }
    }
}

//! `onwc`: interfaz de consola de OwnConv.
use clap::{Parser, Subcommand, ValueEnum};
use onwc_core::{text::LineEnding, Error, Format, Options, Registry};
use std::{
    fs::{self, File},
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicUsize, Ordering},
};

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
    /// Convierte uno o varios archivos.
    Convert {
        /// Archivos de entrada; «-» lee de la entrada estándar.
        #[arg(required = true)]
        inputs: Vec<String>,
        /// Formato de destino (por defecto, el de la extensión de -o).
        #[arg(short, long)]
        to: Option<Format>,
        /// Formato de origen (obligatorio con «-» o extensión desconocida).
        #[arg(short, long)]
        from: Option<Format>,
        /// Archivo de salida (uno solo) o carpeta (varios); «-» escribe en la salida estándar.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Codificación del texto de entrada.
        #[arg(long, default_value = "utf-8")]
        from_encoding: String,
        /// Codificación del texto de salida.
        #[arg(long, default_value = "utf-8")]
        to_encoding: String,
        /// Saltos de línea de la salida (por defecto se conservan).
        #[arg(long, value_enum)]
        eol: Option<Eol>,
        /// Hoja de cálculo a exportar (nombre o número desde 1).
        #[arg(long)]
        sheet: Option<String>,
        /// Sobrescribe archivos de salida existentes.
        #[arg(long)]
        force: bool,
        /// Archivos en paralelo (por defecto, núcleos − 1, entre 1 y 4).
        #[arg(short, long)]
        jobs: Option<usize>,
        /// No muestra avisos ni progreso.
        #[arg(short, long)]
        quiet: bool,
    },
    /// Lista los formatos conocidos.
    Formats,
    /// Muestra la ruta de conversión entre dos formatos.
    Routes { from: Format, to: Format },
}

fn registry() -> Registry {
    let mut r = Registry::new();
    onwc_codecs_text::register_all(&mut r);
    onwc_codecs_office::register_all(&mut r);
    r
}

struct Job<'a> {
    reg: &'a Registry,
    opts: Options,
    to: Option<Format>,
    from: Option<Format>,
    output: Option<&'a Path>,
    many: bool,
    force: bool,
    quiet: bool,
}

fn out_path(job: &Job, input: &Path, to: Format) -> Result<PathBuf, Error> {
    let name = format!(
        "{}.{}",
        input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("salida"),
        to.extensions()[0]
    );
    Ok(match job.output {
        Some(o) if job.many => o.join(name),
        Some(o) => o.to_path_buf(),
        None => input.with_file_name(name),
    })
}

fn convert_one(job: &Job, input: &str) -> Result<(), Error> {
    let stdin = input == "-";
    let in_path = Path::new(input);
    let from = job
        .from
        .or_else(|| {
            if stdin {
                None
            } else {
                Format::from_path(in_path)
            }
        })
        .ok_or_else(|| {
            Error::Invalid(format!("{input}: indique el formato de origen con --from"))
        })?;
    let to_stdout = job.output.is_some_and(|o| o == Path::new("-"));
    let to = job
        .to
        .or_else(|| {
            job.output
                .filter(|_| !job.many && !to_stdout)
                .and_then(Format::from_path)
        })
        .ok_or_else(|| Error::Invalid("indique el formato de destino con --to".into()))?;
    let route = job.reg.route(from, to)?;
    if !job.quiet {
        for (a, b, msg) in route.warnings() {
            eprintln!("aviso ({input}, {a} → {b}): {msg}");
        }
    }
    let mut reader: Box<dyn BufRead> = if stdin {
        Box::new(io::stdin().lock())
    } else {
        Box::new(BufReader::with_capacity(64 * 1024, File::open(in_path)?))
    };
    if to_stdout {
        let mut out = BufWriter::new(io::stdout().lock());
        onwc_core::pipeline::run(&route, &mut *reader, &mut out, &job.opts)?;
        out.flush()?;
        return Ok(());
    }
    let dest = if stdin && job.output.is_none() {
        return Err(Error::Invalid("con entrada estándar indique -o".into()));
    } else {
        out_path(job, in_path, to)?
    };
    if !stdin && fs::canonicalize(&dest).ok() == fs::canonicalize(in_path).ok() && dest.exists() {
        return Err(Error::Invalid(format!(
            "{}: la salida coincide con la entrada",
            dest.display()
        )));
    }
    if dest.exists() && !job.force {
        return Err(Error::Invalid(format!(
            "{}: ya existe (use --force)",
            dest.display()
        )));
    }
    if let Some(dir) = dest.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    // Escritura atómica: temporal en la misma carpeta y renombrado final.
    let tmp = dest.with_file_name(format!(
        ".{}.onwc-tmp",
        dest.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("salida")
    ));
    let result = (|| -> Result<(), Error> {
        let mut out = BufWriter::with_capacity(64 * 1024, File::create(&tmp)?);
        onwc_core::pipeline::run(&route, &mut *reader, &mut out, &job.opts)?;
        out.flush()?;
        Ok(())
    })();
    match result {
        Ok(()) => fs::rename(&tmp, &dest)?,
        Err(e) => {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
    }
    if !job.quiet {
        eprintln!("{input} → {}", dest.display());
    }
    Ok(())
}

fn run(cli: Cli) -> Result<bool, Error> {
    match cli.cmd {
        Cmd::Formats => {
            for f in Format::ALL {
                println!("{:<9} {}", f.name(), f.extensions().join(", "));
            }
            Ok(true)
        }
        Cmd::Routes { from, to } => {
            let reg = registry();
            let route = reg.route(from, to)?;
            let names: Vec<_> = route.formats().iter().map(|f| f.to_string()).collect();
            println!("{}", names.join(" → "));
            for (a, b, m) in route.warnings() {
                println!("  {a} → {b}: {m}");
            }
            Ok(true)
        }
        Cmd::Convert {
            inputs,
            to,
            from,
            output,
            from_encoding,
            to_encoding,
            eol,
            sheet,
            force,
            jobs,
            quiet,
        } => {
            let reg = registry();
            let many = inputs.len() > 1;
            if many && output.as_deref().is_some_and(|o| o == Path::new("-")) {
                return Err(Error::Invalid(
                    "«-o -» solo admite un archivo de entrada".into(),
                ));
            }
            let job = Job {
                reg: &reg,
                opts: Options {
                    from_encoding,
                    to_encoding,
                    eol: eol.map(|e| match e {
                        Eol::Lf => LineEnding::Lf,
                        Eol::Crlf => LineEnding::Crlf,
                    }),
                    sheet,
                },
                to,
                from,
                output: output.as_deref(),
                many,
                force,
                quiet,
            };
            let workers = jobs
                .unwrap_or_else(|| {
                    std::thread::available_parallelism()
                        .map_or(1, |n| n.get().saturating_sub(1))
                        .clamp(1, 4)
                })
                .clamp(1, inputs.len());
            let next = AtomicUsize::new(0);
            let failures = AtomicUsize::new(0);
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(input) = inputs.get(i) else { break };
                        if let Err(e) = convert_one(&job, input) {
                            eprintln!("onwc: {input}: {e}");
                            failures.fetch_add(1, Ordering::Relaxed);
                        }
                    });
                }
            });
            Ok(failures.load(Ordering::Relaxed) == 0)
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("onwc: {e}");
            ExitCode::FAILURE
        }
    }
}

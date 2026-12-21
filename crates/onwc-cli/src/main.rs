//! `onwc`: interfaz de consola de OwnConv.
use clap::{Parser, Subcommand, ValueEnum};
use onwc_core::{text::LineEnding, Error, Format, Options, Registry};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Cursor, Read, Write},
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
        /// Opción del formato de destino, `clave=valor` (repetible). Vea `onwc options`.
        #[arg(long = "opt", value_name = "CLAVE=VALOR")]
        opt: Vec<String>,
        /// Exporta cada hoja de un libro a su propio archivo (CSV/TSV).
        #[arg(long, conflicts_with = "sheet")]
        all_sheets: bool,
        /// Sobrescribe archivos de salida existentes.
        #[arg(long)]
        force: bool,
        /// Archivos en paralelo (por defecto, núcleos − 1, entre 1 y 4).
        #[arg(short, long)]
        jobs: Option<usize>,
        /// No muestra avisos ni progreso.
        #[arg(short, long)]
        quiet: bool,
        /// Un objeto JSON por archivo en la salida estándar (para scripts); sustituye los mensajes de texto.
        #[arg(long)]
        json: bool,
    },
    /// Lista los formatos conocidos.
    Formats,
    /// Muestra la ruta de conversión entre dos formatos.
    Routes { from: Format, to: Format },
    /// Lista las opciones de conversión (`--opt clave=valor`), de un formato de destino o todas.
    Options {
        /// Formato de destino; sin él se muestran todas las opciones.
        to: Option<Format>,
    },
    /// Entrada «Extraer con OwnConv…» en el menú contextual del explorador de archivos.
    Shell {
        #[command(subcommand)]
        action: ShellAction,
    },
}

fn registry() -> Registry {
    onwc_engine::registry()
}

struct Job<'a> {
    reg: &'a Registry,
    opts: Options,
    to: Option<Format>,
    from: Option<Format>,
    output: Option<&'a Path>,
    many: bool,
    all_sheets: bool,
    force: bool,
    quiet: bool,
    json: bool,
    /// Avisos de cada entrada, para la salida JSON.
    warnings: std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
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
                onwc_engine::detect(in_path)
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
    let warnings: Vec<String> = route
        .warnings()
        .into_iter()
        .map(|(a, b, m)| format!("{a} → {b}: {m}"))
        .collect();
    if !job.quiet && !job.all_sheets {
        for (a, b, msg) in route.warnings() {
            eprintln!("aviso ({input}, {a} → {b}): {msg}");
        }
        for msg in route.inapplicable_options(&job.opts) {
            eprintln!("aviso ({input}): {msg}");
        }
    }
    let mut warnings = warnings;
    warnings.extend(route.inapplicable_options(&job.opts));
    if job.json {
        if let Ok(mut w) = job.warnings.lock() {
            w.insert(input.to_string(), warnings);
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
    if job.all_sheets {
        if stdin
            || !matches!(from, Format::Xlsx | Format::Xls | Format::Ods)
            || !matches!(to, Format::Csv | Format::Tsv)
        {
            return Err(Error::Invalid(
                "--all-sheets solo sirve para libros (XLSX, XLS, ODS) hacia CSV o TSV".into(),
            ));
        }
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        for name in onwc_codecs_office::sheets::sheet_names(bytes.clone())? {
            let safe: String = name
                .chars()
                .map(|c| {
                    if "<>:\"/\\|?*".contains(c) || c.is_control() {
                        '_'
                    } else {
                        c
                    }
                })
                .collect();
            let stem = in_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("salida");
            let file = format!("{stem}-{safe}.{}", to.extensions()[0]);
            // Con --all-sheets, -o es siempre una carpeta.
            let dest = match job.output {
                Some(dir) => dir.join(file),
                None => in_path.with_file_name(file),
            };
            let opts = Options {
                sheet: Some(name),
                ..job.opts.clone()
            };
            write_atomic(
                job,
                &route,
                &mut Cursor::new(&bytes),
                &dest,
                in_path,
                &opts,
                input,
            )?;
        }
        return Ok(());
    }
    let dest = if stdin && job.output.is_none() {
        return Err(Error::Invalid("con entrada estándar indique -o".into()));
    } else {
        out_path(job, in_path, to)?
    };
    write_atomic(job, &route, &mut *reader, &dest, in_path, &job.opts, input)
}

/// Escribe de forma atómica (ver `onwc_engine::write_atomic`) y avisa del resultado.
fn write_atomic(
    job: &Job,
    route: &onwc_core::Route,
    reader: &mut dyn BufRead,
    dest: &Path,
    in_path: &Path,
    opts: &Options,
    input: &str,
) -> Result<(), Error> {
    let same_as = if input == "-" { None } else { Some(in_path) };
    onwc_engine::write_atomic(route, reader, dest, same_as, opts, job.force).map_err(
        |e| match e {
            e @ Error::Exists(_) => Error::Invalid(format!("{e} (use --force)")),
            e => e,
        },
    )?;
    if job.json {
        let warnings = job
            .warnings
            .lock()
            .ok()
            .and_then(|w| w.get(input).cloned())
            .unwrap_or_default();
        println!(
            "{}",
            serde_json::json!({"input": input, "output": dest.display().to_string(), "status": "ok", "warnings": warnings})
        );
    } else if !job.quiet {
        eprintln!("{input} → {}", dest.display());
    }
    Ok(())
}

#[derive(Subcommand)]
enum ShellAction {
    /// Instala la entrada (por usuario, sin permisos de administrador).
    Install {
        /// En Linux, instala para todos los gestores de archivos conocidos y no solo los detectados.
        #[arg(long)]
        all: bool,
    },
    /// Quita la entrada.
    Uninstall,
}

fn run(cli: Cli) -> Result<bool, Error> {
    match cli.cmd {
        Cmd::Formats => {
            let reg = registry();
            for &f in Format::ALL {
                let to: Vec<String> = onwc_engine::targets(&reg, f)
                    .iter()
                    .map(|t| t.name().to_string())
                    .collect();
                println!(
                    "{:<9} {:<22} → {}",
                    f.name(),
                    f.extensions().join(", "),
                    if to.is_empty() {
                        "—".to_string()
                    } else {
                        to.join(", ")
                    }
                );
            }
            Ok(true)
        }
        Cmd::Shell { action } => {
            let done = match action {
                ShellAction::Install { all } => onwc_engine::shell::install(all)?,
                ShellAction::Uninstall => onwc_engine::shell::uninstall()?,
            };
            for d in done {
                println!("{d}");
            }
            Ok(true)
        }
        Cmd::Options { to } => {
            let reg = registry();
            let specs = match to {
                Some(t) => reg.options_for_target(t),
                None => reg.all_options(),
            };
            if specs.is_empty() {
                println!("sin opciones declaradas");
            }
            for s in specs {
                let kind = match s.kind {
                    onwc_core::OptionKind::Choice(c) => format!("uno de: {}", c.join(", ")),
                    onwc_core::OptionKind::Int { min, max } => format!("entero de {min} a {max}"),
                    onwc_core::OptionKind::Bool => "sí/no".to_string(),
                    onwc_core::OptionKind::Text => "texto".to_string(),
                };
                println!(
                    "{:<22} {} [{kind}; por defecto {}]",
                    s.key, s.label, s.default
                );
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
            opt,
            all_sheets,
            force,
            jobs,
            quiet,
            json,
        } => {
            let reg = registry();
            let mut values = std::collections::BTreeMap::new();
            for o in &opt {
                let (k, v) = o.split_once('=').ok_or_else(|| {
                    Error::Invalid(format!("--opt «{o}»: use la forma clave=valor"))
                })?;
                reg.check_option(k.trim(), v.trim())?;
                values.insert(k.trim().to_string(), v.trim().to_string());
            }
            let many = inputs.len() > 1;
            if json && output.as_deref().is_some_and(|o| o == Path::new("-")) {
                return Err(Error::Invalid(
                    "--json no se puede combinar con «-o -»".into(),
                ));
            }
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
                    values,
                },
                to,
                from,
                output: output.as_deref(),
                many,
                all_sheets,
                force,
                quiet: quiet || json,
                json,
                warnings: Default::default(),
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
                            if job.json {
                                println!("{}", serde_json::json!({"input": input, "status": "error", "error": e.to_string()}));
                            } else {
                                eprintln!("onwc: {input}: {e}");
                            }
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

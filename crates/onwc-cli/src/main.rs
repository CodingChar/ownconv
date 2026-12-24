//! `onwc`: interfaz de consola de OwnConv.
use clap::{Parser, Subcommand, ValueEnum};
use onwc_core::{
    archive::{ArchiveKind, ArchiveOptions, ArchiveSpec, Compression, Limits},
    text::LineEnding,
    Error, Format, Options, Registry,
};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, IsTerminal, Read, Write},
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

#[derive(clap::Args)]
struct PackArgs {
    /// Archivos y carpetas que se guardan.
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    #[arg(short, long)]
    output: PathBuf,
    /// Nivel de compresión (el rango depende del formato; zip y gz: 0 a 9, xz: 0 a 9, zstd: solo 1; 7z: 0 a 9).
    #[arg(short, long)]
    level: Option<u32>,
    /// Hilos para comprimir (solo xz los aprovecha; por defecto, núcleos − 1, entre 1 y 4).
    #[arg(long)]
    threads: Option<usize>,
    /// Excluye lo que coincida con el patrón (`*` y `?`); se puede repetir.
    #[arg(short = 'x', long = "exclude")]
    exclude: Vec<String>,
    #[command(flatten)]
    pass: PasswordArgs,
    #[arg(long)]
    force: bool,
    #[arg(short, long)]
    quiet: bool,
}

/// Contraseña de un archivo cifrado. Nunca se acepta como argumento (quedaría en el historial y en
/// la lista de procesos): se pide en la terminal sin mostrarla, o se lee de un archivo.
#[derive(clap::Args, Clone)]
struct PasswordArgs {
    /// Pide la contraseña en la terminal (sin mostrarla); sin terminal, la lee de la entrada estándar.
    #[arg(long)]
    password: bool,
    /// Lee la contraseña de la primera línea de un archivo.
    #[arg(long, value_name = "ARCHIVO", conflicts_with = "password")]
    password_file: Option<PathBuf>,
}

/// Topes contra bombas de compresión.
#[derive(clap::Args, Clone)]
struct LimitArgs {
    /// Bytes descomprimidos máximos en total (admite K, M, G, T; por defecto 64G).
    #[arg(long, value_name = "TAMAÑO",value_parser=parse_size)]
    max_size: Option<u64>,
    /// Número máximo de entradas (por defecto 1000000).
    #[arg(long)]
    max_files: Option<u64>,
    /// Razón máxima descomprimido/comprimido, comprobada pasado 1 GiB (por defecto 10000).
    #[arg(long)]
    max_ratio: Option<u64>,
}

fn parse_size(s: &str) -> Result<u64, Error> {
    let t = s.trim();
    let (num, mult) = match t.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&t[..t.len() - 1], 1u64 << 10),
        Some('M') => (&t[..t.len() - 1], 1 << 20),
        Some('G') => (&t[..t.len() - 1], 1 << 30),
        Some('T') => (&t[..t.len() - 1], 1 << 40),
        _ => (t, 1),
    };
    num.trim()
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(mult))
        .ok_or_else(|| Error::Invalid(format!("tamaño no válido: «{s}» (ejemplos: 500M, 2G)")))
}

fn limits_from(a: &LimitArgs) -> Limits {
    let mut l = Limits::default();
    if let Some(s) = a.max_size {
        l.max_total_bytes = s;
    }
    if let Some(n) = a.max_files {
        l.max_entries = n;
    }
    if let Some(n) = a.max_ratio {
        l.max_ratio = n;
    }
    l
}

fn read_password(a: &PasswordArgs, confirm: bool) -> Result<Option<String>, Error> {
    if let Some(f) = &a.password_file {
        let text = std::fs::read_to_string(f)?;
        let line = text.lines().next().unwrap_or("").to_string();
        return Ok(Some(line).filter(|l| !l.is_empty()));
    }
    if !a.password {
        return Ok(None);
    }
    // Sin terminal (una tubería, un script, la integración continua) no se puede preguntar: se lee
    // la primera línea de la entrada estándar en vez de quedarse esperando.
    if !io::stdin().is_terminal() {
        let mut line = String::new();
        io::stdin().lock().read_line(&mut line)?;
        let p = line.trim_end_matches(['\r', '\n']).to_string();
        return Ok(Some(p).filter(|p| !p.is_empty()));
    }
    let ask = |msg: &str| {
        rpassword::prompt_password(msg).map_err(|e| {
            Error::Invalid(format!(
                "no se pudo leer la contraseña ({e}); use --password-file"
            ))
        })
    };
    let p = ask("Contraseña: ")?;
    if confirm && ask("Repita la contraseña: ")? != p {
        return Err(Error::Invalid("las contraseñas no coinciden".into()));
    }
    Ok(Some(p).filter(|p| !p.is_empty()))
}

fn default_threads(n: Option<usize>) -> usize {
    n.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map_or(1, |n| n.get().saturating_sub(1))
            .clamp(1, 4)
    })
    .max(1)
}

fn human(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let (mut v, mut i) = (n as f64, 0);
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

fn run_pack(a: PackArgs) -> Result<bool, Error> {
    let PackArgs {
        inputs,
        output,
        level,
        threads,
        exclude,
        pass,
        force,
        quiet,
    } = a;
    use onwc_engine::archive_ops as ops;
    let reg = ops::archive_registry();
    let st = ops::ArchiveSettings {
        opts: ArchiveOptions {
            level,
            threads: default_threads(threads),
            password: read_password(&pass, true)?,
        },
        ..Default::default()
    };
    let o = ops::pack(&reg, &inputs, &output, &exclude, force, &st).map_err(|e| match e {
        e @ Error::Exists(_) => Error::Invalid(format!("{e} (use --force)")),
        e => e,
    })?;
    for w in &o.warnings {
        eprintln!("aviso: {w}");
    }
    if !quiet {
        let size = std::fs::metadata(&o.output).map_or(0, |m| m.len());
        eprintln!(
            "{} ({} archivos, {} → {})",
            o.output.display(),
            o.files,
            human(o.bytes),
            human(size)
        );
    }
    Ok(true)
}

/// Qué parte de un archivo comprimido extraer.
struct Selection {
    only: Vec<String>,
    file: Option<String>,
}

fn run_unpack(
    archives: Vec<PathBuf>,
    output: Option<PathBuf>,
    pass: PasswordArgs,
    limits: LimitArgs,
    sel: Selection,
    force: bool,
    quiet: bool,
) -> Result<bool, Error> {
    use onwc_engine::archive_ops as ops;
    if sel.file.is_some() && archives.len() > 1 {
        return Err(Error::Invalid(
            "--file extrae de un solo archivo comprimido".into(),
        ));
    }
    if archives.len() > 1 && output.is_some() {
        return Err(Error::Invalid(
            "-o solo vale con un archivo comprimido; sin -o cada uno se extrae junto a sí".into(),
        ));
    }
    if archives.len() > 1 {
        let mut paths = onwc_engine::batch::BatchPaths::new(archives.iter().map(PathBuf::as_path))?;
        for archive in &archives {
            paths.reserve(&ops::default_extract_dest(archive))?;
        }
    }
    let reg = ops::archive_registry();
    let st = ops::ArchiveSettings {
        opts: ArchiveOptions {
            password: read_password(&pass, false)?,
            ..Default::default()
        },
        limits: limits_from(&limits),
        ..Default::default()
    };
    let mut ok = true;
    for a in &archives {
        let r = match &sel.file {
            Some(entry) => {
                let name = entry
                    .trim_end_matches(['/', '\\'])
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default();
                match output.clone() {
                    Some(dest) => ops::extract_file(&reg, a, entry, &dest, force, &st),
                    None if name.is_empty() || name == "." || name == ".." => Err(Error::Invalid(
                        format!("«{entry}»: no es el nombre de un archivo"),
                    )),
                    None => ops::extract_file(&reg, a, entry, &a.with_file_name(name), force, &st),
                }
            }
            None => ops::extract_selected(&reg, a, output.as_deref(), &sel.only, force, &st),
        };
        match r {
            Ok(o) => {
                for w in &o.warnings {
                    eprintln!("aviso ({}): {w}", a.display());
                }
                if !quiet {
                    eprintln!(
                        "{} → {} ({} archivos, {})",
                        a.display(),
                        o.dest.display(),
                        o.files,
                        human(o.bytes)
                    );
                }
            }
            Err(e) => {
                let e = match e {
                    e @ Error::Exists(_) => Error::Invalid(format!("{e} (use --force)")),
                    e => e,
                };
                eprintln!("onwc: {}: {e}", a.display());
                ok = false;
            }
        }
    }
    Ok(ok)
}

fn run_list(
    archive: PathBuf,
    pass: PasswordArgs,
    limits: LimitArgs,
    json: bool,
) -> Result<bool, Error> {
    use onwc_core::archive::EntryKind;
    use onwc_engine::archive_ops as ops;
    let reg = ops::archive_registry();
    let st = ops::ArchiveSettings {
        opts: ArchiveOptions {
            password: read_password(&pass, false)?,
            ..Default::default()
        },
        limits: limits_from(&limits),
        ..Default::default()
    };
    let entries = ops::list(&reg, &archive, &st)?;
    for e in &entries {
        let kind = match e.kind {
            EntryKind::File => "archivo",
            EntryKind::Dir => "carpeta",
            EntryKind::Symlink => "enlace",
            EntryKind::Hardlink => "enlace duro",
            EntryKind::Other => "especial",
        };
        if json {
            println!(
                "{}",
                serde_json::json!({"path": e.path, "kind": kind, "size": e.size,
                    "mode": e.mode, "mtime": e.mtime, "link": e.link_target,
                    "unsafe": e.unsafe_reason})
            );
        } else {
            let size = e.size.map_or("-".to_string(), human);
            let extra = match (&e.link_target, &e.unsafe_reason) {
                (_, Some(r)) => format!("  [RECHAZADA: {r}]"),
                (Some(t), None) => format!(" → {t}"),
                _ => String::new(),
            };
            println!("{size:>10}  {kind:<11} {}{extra}", e.path);
        }
    }
    Ok(!entries.iter().any(|e| e.unsafe_reason.is_some()))
}

fn run_test(archives: Vec<PathBuf>, pass: PasswordArgs, limits: LimitArgs) -> Result<bool, Error> {
    use onwc_engine::archive_ops as ops;
    let reg = ops::archive_registry();
    let st = ops::ArchiveSettings {
        opts: ArchiveOptions {
            password: read_password(&pass, false)?,
            ..Default::default()
        },
        limits: limits_from(&limits),
        ..Default::default()
    };
    let mut ok = true;
    for a in &archives {
        match ops::test_archive(&reg, a, &st) {
            Ok(r) => {
                for w in &r.warnings {
                    eprintln!("aviso ({}): {w}", a.display());
                }
                println!(
                    "{}: correcto ({} archivos, {} carpetas, {})",
                    a.display(),
                    r.files,
                    r.dirs,
                    human(r.bytes)
                );
            }
            Err(e) => {
                eprintln!("onwc: {}: {e}", a.display());
                ok = false;
            }
        }
    }
    Ok(ok)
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
        /// Comprime la salida con una capa: gz, bz2, xz o zst (añade la extensión).
        #[arg(long)]
        compress: Option<Compression>,
        /// Nivel de la capa de `--compress` (cada capa tiene su rango).
        #[arg(long, requires = "compress")]
        level: Option<u32>,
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
    /// Crea un archivo comprimido; el formato sale de la extensión de -o (.zip, .7z, .tar.gz, .tar.xz, .gz…).
    Pack(PackArgs),
    /// Extrae archivos comprimidos (zip, 7z, tar, tar.gz, gz…) a una carpeta junto a cada uno.
    Unpack {
        #[arg(required = true)]
        archives: Vec<PathBuf>,
        /// Carpeta de destino (un solo archivo); por defecto, junto al archivo y con su nombre.
        #[arg(short, long)]
        output: Option<PathBuf>,
        #[command(flatten)]
        pass: PasswordArgs,
        #[command(flatten)]
        limits: LimitArgs,
        /// Extrae solo esta entrada o carpeta (repetible); admite `*` y `?`. Vea `onwc list`.
        #[arg(long, value_name = "RUTA")]
        only: Vec<String>,
        /// Extrae una sola entrada como archivo suelto, sin sus carpetas (en -o o junto al archivo).
        #[arg(long, value_name = "RUTA", conflicts_with = "only")]
        file: Option<String>,
        /// Sustituye lo que ya exista en el destino.
        #[arg(long)]
        force: bool,
        #[arg(short, long)]
        quiet: bool,
    },
    /// Lista el contenido de un archivo comprimido sin extraerlo.
    List {
        archive: PathBuf,
        #[command(flatten)]
        pass: PasswordArgs,
        #[command(flatten)]
        limits: LimitArgs,
        /// Un objeto JSON por entrada.
        #[arg(long)]
        json: bool,
    },
    /// Comprueba la integridad de archivos comprimidos leyéndolos enteros, sin escribir nada.
    Test {
        #[arg(required = true)]
        archives: Vec<PathBuf>,
        #[command(flatten)]
        pass: PasswordArgs,
        #[command(flatten)]
        limits: LimitArgs,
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
    compress: Option<onwc_engine::Compress>,
    sheet_paths: std::sync::Mutex<onwc_engine::batch::BatchPaths>,
    /// Avisos de cada entrada, para la salida JSON.
    warnings: std::sync::Mutex<std::collections::HashMap<String, Vec<String>>>,
}

fn compressed_path(path: PathBuf, compress: Option<onwc_engine::Compress>) -> PathBuf {
    if let Some(c) = compress {
        let mut name = path.into_os_string();
        name.push(".");
        name.push(c.layer.extension());
        name.into()
    } else {
        path
    }
}

fn out_path(job: &Job, input: &Path, to: Format) -> PathBuf {
    let dest = match job.output {
        Some(o) if !job.many => o.to_owned(),
        dir => onwc_engine::batch::document_output(input, to, dir),
    };
    compressed_path(dest, job.compress)
}

fn convert_one(job: &Job, input: &str) -> Result<(), Error> {
    let stdin = input == "-";
    let in_path = Path::new(input);
    // Un contenedor (zip, tar.gz…) se convierte a otro contenedor, no a un formato de documento.
    if !stdin {
        let areg = onwc_engine::archive_ops::archive_registry();
        if let Some(spec) = onwc_engine::archive_ops::detect_archive(&areg, in_path) {
            if spec.container.is_some() {
                return convert_archive(job, &areg, in_path);
            }
        }
    }
    let layered = if stdin {
        None
    } else {
        onwc_engine::layered_input(in_path)?
    };
    // Con una capa (`notas.csv.gz`) los nombres de salida salen del nombre interior (`notas`).
    let name_path: PathBuf = match &layered {
        Some((_, stem)) => in_path.with_file_name(stem),
        None => in_path.to_path_buf(),
    };
    let from = job
        .from
        .or_else(|| {
            if layered.is_some() {
                Format::from_path(&name_path)
            } else if stdin {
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
    let mut warnings: Vec<String> = route
        .warnings()
        .into_iter()
        .map(|(a, b, m)| format!("{a} → {b}: {m}"))
        .collect();
    warnings.extend(route.inapplicable_options(&job.opts));
    if !job.quiet && !job.all_sheets {
        for w in &warnings {
            eprintln!("aviso ({input}): {w}");
        }
    }
    if job.json {
        if let Ok(mut w) = job.warnings.lock() {
            w.insert(input.to_string(), warnings);
        }
    }
    let mut reader: Box<dyn BufRead> = match layered {
        Some((r, _)) => r,
        None if stdin => Box::new(io::stdin().lock()),
        None => Box::new(BufReader::with_capacity(64 * 1024, File::open(in_path)?)),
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
        let mut book = onwc_codecs_office::sheets::Workbook::open(bytes)?;
        let mut plan = Vec::new();
        for name in book.names() {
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
            let stem = name_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("salida");
            let file = format!("{stem}-{safe}.{}", to.extensions()[0]);
            // Con --all-sheets, -o es siempre una carpeta.
            let dest = match job.output {
                Some(dir) => dir.join(file),
                None => in_path.with_file_name(file),
            };
            let dest = compressed_path(dest, job.compress);
            job.sheet_paths
                .lock()
                .expect("plan de hojas")
                .reserve(&dest)?;
            plan.push((name, dest));
        }
        if plan.is_empty() {
            return Err(Error::Invalid("el libro no tiene hojas".into()));
        }
        route.validate_options(&job.opts)?;
        if !matches!(
            job.opts.from_encoding.to_ascii_lowercase().as_str(),
            "utf-8" | "utf8"
        ) {
            return Err(Error::Invalid(
                "la codificación de entrada no se aplica a un libro".into(),
            ));
        }
        for (name, dest) in plan {
            onwc_engine::write_generated(&dest, Some(in_path), job.force, job.compress, |out| {
                onwc_core::pipeline::write_output(out, &job.opts, |w| {
                    book.export(&name, to, w, &job.opts)
                })
            })?;
            report_output(job, input, &dest);
        }
        return Ok(());
    }
    let dest = out_path(job, in_path, to);
    write_atomic(job, &route, &mut *reader, &dest, in_path, &job.opts, input)
}

/// `onwc convert a.tar.gz -o a.zip`: pasa las entradas de un contenedor a otro, con la misma
/// política de seguridad que al extraer.
fn convert_archive(
    job: &Job,
    areg: &onwc_core::archive::ArchiveRegistry,
    input: &Path,
) -> Result<(), Error> {
    use onwc_engine::archive_ops as ops;
    let Some(out) = job.output.filter(|o| *o != Path::new("-") && !job.many) else {
        return Err(Error::Invalid(
            "es un archivo comprimido; para extraerlo use `onwc unpack`, y para convertirlo a otro formato indique -o archivo.zip (o .tar.gz, .tar.xz…)".into(),
        ));
    };
    let st = ops::ArchiveSettings {
        opts: ArchiveOptions {
            threads: default_threads(None),
            ..Default::default()
        },
        ..Default::default()
    };
    let o = ops::repack(areg, input, out, job.force, &st).map_err(|e| match e {
        e @ Error::Exists(_) => Error::Invalid(format!("{e} (use --force)")),
        e => e,
    })?;
    for w in &o.warnings {
        eprintln!("aviso ({}): {w}", input.display());
    }
    if job.json {
        println!(
            "{}",
            serde_json::json!({"input": input.display().to_string(), "output": o.output.display().to_string(), "status": "ok", "warnings": o.warnings})
        );
    } else if !job.quiet {
        eprintln!("{} → {}", input.display(), o.output.display());
    }
    Ok(())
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
    onwc_engine::write_atomic_compressed(
        route,
        reader,
        dest,
        same_as,
        opts,
        job.force,
        job.compress,
    )
    .map_err(|e| match e {
        e @ Error::Exists(_) => Error::Invalid(format!("{e} (use --force)")),
        e => e,
    })?;
    report_output(job, input, dest);
    Ok(())
}

fn report_output(job: &Job, input: &str, dest: &Path) {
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
        Cmd::Pack(a) => run_pack(a),
        Cmd::Unpack {
            archives,
            output,
            pass,
            limits,
            only,
            file,
            force,
            quiet,
        } => run_unpack(
            archives,
            output,
            pass,
            limits,
            Selection { only, file },
            force,
            quiet,
        ),
        Cmd::List {
            archive,
            pass,
            limits,
            json,
        } => run_list(archive, pass, limits, json),
        Cmd::Test {
            archives,
            pass,
            limits,
        } => run_test(archives, pass, limits),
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
            compress,
            level,
            opt,
            all_sheets,
            force,
            jobs,
            quiet,
            json,
        } => {
            let reg = registry();
            let stdout = output.as_deref() == Some(Path::new("-"));
            let has_stdin = inputs.iter().any(|s| s == "-");
            if all_sheets && (stdout || has_stdin || !matches!(to, Some(Format::Csv | Format::Tsv)))
            {
                return Err(Error::Invalid("--all-sheets requiere archivos de entrada, --to csv o tsv y una carpeta de salida o el destino predeterminado".into()));
            }
            if has_stdin && (inputs.len() != 1 || from.is_none() || output.is_none()) {
                return Err(Error::Invalid(
                    "con entrada estándar use una sola entrada, --from y -o".into(),
                ));
            }
            if stdout && compress.is_some() {
                return Err(Error::Invalid("--compress no se combina con «-o -»".into()));
            }
            if to.is_none() && (stdout || inputs.len() > 1 || output.is_none()) {
                return Err(Error::Invalid(
                    "indique el formato de destino con --to".into(),
                ));
            }
            let mut values = std::collections::BTreeMap::new();
            for o in &opt {
                let (k, v) = o.split_once('=').ok_or_else(|| {
                    Error::Invalid(format!("--opt «{o}»: use la forma clave=valor"))
                })?;
                reg.check_option(k.trim(), v.trim())?;
                values.insert(k.trim().to_string(), v.trim().to_string());
            }
            let many = inputs.len() > 1;
            if json && stdout {
                return Err(Error::Invalid(
                    "--json no se puede combinar con «-o -»".into(),
                ));
            }
            if many && stdout {
                return Err(Error::Invalid(
                    "«-o -» solo admite un archivo de entrada".into(),
                ));
            }
            let paths = if many || all_sheets {
                onwc_engine::batch::BatchPaths::new(inputs.iter().map(Path::new))?
            } else {
                Default::default()
            };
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
                compress: compress.map(|layer| onwc_engine::Compress {
                    layer,
                    level,
                    threads: default_threads(jobs),
                }),
                warnings: Default::default(),
                sheet_paths: std::sync::Mutex::new(paths),
            };
            if many && !all_sheets {
                if let Some(to) = to {
                    let mut paths = job.sheet_paths.lock().expect("plan de salidas");
                    for input in &inputs {
                        paths.reserve(&out_path(&job, Path::new(input), to))?;
                    }
                }
            }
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
    let cli = Cli::parse();
    match &cli.cmd {
        Cmd::Unpack {
            archives,
            output: Some(_),
            ..
        } if archives.len() > 1 => {
            eprintln!(
                "onwc: -o solo admite un archivo; con varios se extrae cada uno junto a sí mismo"
            );
            return ExitCode::from(2);
        }
        Cmd::Pack(a)
            if (a.pass.password || a.pass.password_file.is_some())
                && !matches!(
                    ArchiveSpec::from_path(&a.output).and_then(|(s, _)| s.container),
                    Some(ArchiveKind::Zip | ArchiveKind::SevenZ)
                ) =>
        {
            eprintln!("onwc: las contraseñas solo se admiten al crear archivos .zip o .7z");
            return ExitCode::from(2);
        }
        _ => {}
    }
    // Los fallos de cada archivo se contabilizan dentro del lote (código 1).
    // La validación global de convert ocurre antes de iniciar los trabajadores.
    let convert = matches!(cli.cmd, Cmd::Convert { .. });
    match run(cli) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("onwc: {e}");
            if convert && matches!(e, Error::Invalid(_)) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}

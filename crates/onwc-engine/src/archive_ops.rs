//! Operaciones sobre archivos comprimidos: extraer, listar, probar, crear y convertir entre
//! contenedores. Comparten la tubería `lector → política → destino` de `onwc_core::archive`.
use crate::atomic::{different, parent, publish, stage};
use onwc_core::{
    archive::{
        sanitize, symlink_stays_inside, transfer, windows_safe, ArchiveKind, ArchiveOptions,
        ArchiveReader, ArchiveRegistry, ArchiveSpec, ArchiveWriter, Compression, DiskSink,
        EntryKind, EntryMeta, Input, LayerWriter, Limits, NullSink, Output, Platform, Policy,
        Progress, SafeEntry, Sink, WriterSink,
    },
    Error, Result,
};
use std::{
    cell::RefCell,
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
    time::UNIX_EPOCH,
};

/// Registro con todos los contenedores y capas disponibles.
pub fn archive_registry() -> ArchiveRegistry {
    let mut r = ArchiveRegistry::new();
    onwc_codecs_archive::register_all(&mut r);
    r
}

/// Reconoce un archivo comprimido por su contenido. Un ZIP que en realidad es un documento de
/// Office (DOCX, XLSX, ODT…) no cuenta: eso es un formato de documento, no un contenedor.
pub fn detect_archive(reg: &ArchiveRegistry, path: &Path) -> Option<ArchiveSpec> {
    let spec = reg.detect(path)?;
    if spec.container == Some(ArchiveKind::Zip)
        && spec.layer.is_none()
        && File::open(path)
            .ok()
            .and_then(|f| onwc_codecs_office::sniff::zip_format(&f))
            .is_some()
    {
        return None;
    }
    Some(spec)
}

/// Ajustes de una operación sobre archivos comprimidos.
#[derive(Clone, Default)]
pub struct ArchiveSettings {
    pub opts: ArchiveOptions,
    pub limits: Limits,
    pub progress: Progress,
}

fn unsupported(kind: ArchiveKind) -> Error {
    if kind == ArchiveKind::Rar {
        Error::Invalid(
            "los archivos RAR aún no están soportados (el formato es propietario); extráigalos con 7-Zip o WinRAR".into(),
        )
    } else {
        Error::Invalid(format!("{kind} no está disponible en esta versión"))
    }
}

fn need_kind(spec: &ArchiveSpec, what: &str) -> Result<ArchiveKind> {
    spec.container.ok_or_else(|| {
        Error::Invalid(format!(
            "{what}: es un archivo comprimido de un solo archivo, no un contenedor"
        ))
    })
}

/// Abre un contenedor para leerlo, atravesando su capa de compresión si la tiene.
fn open_reader(
    reg: &ArchiveRegistry,
    path: &Path,
    spec: &ArchiveSpec,
    opts: &ArchiveOptions,
) -> Result<(Box<dyn ArchiveReader>, u64)> {
    let kind = need_kind(spec, &path.display().to_string())?;
    let c = reg.container(kind).ok_or_else(|| unsupported(kind))?;
    let file = File::open(path)?;
    let size = file.metadata()?.len();
    let input = match spec.layer {
        Some(l) => {
            if c.caps().read_needs_seek {
                return Err(Error::Invalid(format!(
                    "{kind} comprimido con {l} no se puede leer directamente: descomprímalo primero"
                )));
            }
            let layer = reg
                .layer(l)
                .ok_or_else(|| Error::Invalid(format!("{l} no está disponible")))?;
            Input::Stream(layer.reader(Box::new(BufReader::with_capacity(64 * 1024, file)))?)
        }
        None if c.caps().read_needs_seek => Input::Seekable(Box::new(file)),
        None => Input::Stream(Box::new(BufReader::with_capacity(64 * 1024, file))),
    };
    Ok((c.open(input, opts)?, size))
}

fn spec_of(reg: &ArchiveRegistry, path: &Path) -> Result<ArchiveSpec> {
    detect_archive(reg, path).ok_or_else(|| {
        Error::Invalid(format!(
            "{}: no es un archivo comprimido reconocido",
            path.display()
        ))
    })
}

fn stem_of(path: &Path) -> String {
    ArchiveSpec::from_path(path)
        .map(|(_, s)| s)
        .filter(|s| !s.is_empty())
        .or_else(|| path.file_stem().and_then(|s| s.to_str()).map(String::from))
        .unwrap_or_else(|| "extraido".into())
}

/// Si la operación falló porque se pidió cancelar, el error es «cancelado».
fn or_cancelled<T>(r: Result<T>, st: &ArchiveSettings) -> Result<T> {
    match r {
        Err(_) if st.progress.cancelled() => Err(Error::Cancelled),
        r => r,
    }
}

// ------------------------------------------------------------------ extraer

#[derive(Debug)]
pub struct ExtractOutcome {
    pub dest: PathBuf,
    pub files: u64,
    pub bytes: u64,
    pub warnings: Vec<String>,
}

/// Carpeta (o archivo, si es una capa sola) de destino por defecto: junto al archivo, con su nombre
/// sin las extensiones de compresión.
pub fn default_extract_dest(archive: &Path) -> PathBuf {
    archive.with_file_name(stem_of(archive))
}

/// Salida por defecto al comprimir o convertir `input` a un contenedor con la extensión `ext`
/// (`zip`, `tar.gz`…): junto al original, con su nombre sin las extensiones de compresión.
pub fn default_pack_output(input: &Path, ext: &str) -> PathBuf {
    // Una capa sola comprime un archivo tal cual: conserva su nombre (`informe.pdf.gz`).
    let layer_only =
        ArchiveSpec::from_name(&format!("x.{ext}")).is_some_and(|(s, _)| s.container.is_none());
    if layer_only && !input.is_dir() {
        let name = input
            .file_name()
            .map_or_else(|| "archivo".into(), |n| n.to_string_lossy().into_owned());
        return input.with_file_name(format!("{name}.{ext}"));
    }
    // Una carpeta conserva su nombre entero (`datos.v2` → `datos.v2.zip`).
    let stem = if input.is_dir() {
        input
            .file_name()
            .map_or_else(|| "carpeta".into(), |n| n.to_string_lossy().into_owned())
    } else {
        stem_of(input)
    };
    input.with_file_name(format!("{stem}.{ext}"))
}

struct Move {
    from: PathBuf,
    to: PathBuf,
    replace: bool,
}

// Validar toda la fusión antes de mover nada. Solo se desciende por directorios reales.
fn plan_merge(src: &Path, dest: &Path, archive: &Path, plan: &mut Vec<Move>) -> Result<()> {
    if !fs::symlink_metadata(dest)?.is_dir() {
        return Err(Error::Invalid(format!(
            "{}: se esperaba una carpeta",
            dest.display()
        )));
    }
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        let from = entry.path();
        let replace = match fs::symlink_metadata(&to) {
            Ok(old) if old.is_dir() && entry.file_type()?.is_dir() => {
                plan_merge(&from, &to, archive, plan)?;
                continue;
            }
            Ok(old) if old.is_dir() || entry.file_type()?.is_dir() => {
                return Err(Error::Invalid(format!(
                    "{}: conflicto entre carpeta y archivo",
                    to.display()
                )));
            }
            Ok(_) => {
                different(archive, &to)?;
                true
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        plan.push(Move { from, to, replace });
    }
    Ok(())
}

fn apply_merge(plan: Vec<Move>, dest: &Path, progress: &Progress) -> Result<()> {
    let backup = tempfile::tempdir_in(parent(dest))?;
    let mut undo = Vec::new();
    let apply = (|| -> Result<()> {
        for (i, item) in plan.into_iter().enumerate() {
            if progress.cancelled() {
                return Err(Error::Cancelled);
            }
            if item.replace {
                let saved = backup.path().join(i.to_string());
                fs::rename(&item.to, &saved)?;
                undo.push((saved, item.to.clone()));
            }
            fs::rename(&item.from, &item.to)?;
            undo.push((item.to, item.from));
        }
        Ok(())
    })();
    if let Err(error) = apply {
        let mut failed = Vec::new();
        for (from, to) in undo.into_iter().rev() {
            if let Err(e) = fs::rename(&from, &to) {
                failed.push(format!("{} → {} ({e})", from.display(), to.display()));
            }
        }
        if !failed.is_empty() {
            return Err(Error::Invalid(format!(
                "{error}. Reversión incompleta, respaldo en {}. {}",
                backup.keep().display(),
                failed.join(", ")
            )));
        }
        return Err(error);
    }
    Ok(())
}

/// Extrae un archivo comprimido. Si es un contenedor, a una carpeta (por defecto junto al
/// archivo, con su nombre); si es una capa sola, al archivo descomprimido. Siempre se extrae a un
/// temporal y se renombra al final: un error o una cancelación no deja nada a medias.
pub fn extract(
    reg: &ArchiveRegistry,
    archive: &Path,
    dest: Option<&Path>,
    force: bool,
    st: &ArchiveSettings,
) -> Result<ExtractOutcome> {
    extract_selected(reg, archive, dest, &[], force, st)
}

/// Como [`extract`], pero solo con las entradas indicadas en `only`: nombres tal como aparecen en
/// el archivo (una carpeta incluye todo su contenido) o patrones con `*` y `?`. Vacío extrae todo.
/// Las rutas se conservan dentro del destino. Si el destino ya existe se añade a él, siempre que
/// no haya que reemplazar nada (o `force`). Un nombre que no esté en el archivo es un error.
pub fn extract_selected(
    reg: &ArchiveRegistry,
    archive: &Path,
    dest: Option<&Path>,
    only: &[String],
    force: bool,
    st: &ArchiveSettings,
) -> Result<ExtractOutcome> {
    extract_picked(reg, archive, dest, only, true, force, st)
}

/// Como [`extract_selected`], pero los nombres son literales: `*` y `?` no son comodines
/// (para la interfaz, que pasa nombres tal como los listó).
pub fn extract_entries(
    reg: &ArchiveRegistry,
    archive: &Path,
    dest: Option<&Path>,
    names: &[String],
    force: bool,
    st: &ArchiveSettings,
) -> Result<ExtractOutcome> {
    extract_picked(reg, archive, dest, names, false, force, st)
}

fn extract_picked(
    reg: &ArchiveRegistry,
    archive: &Path,
    dest: Option<&Path>,
    only: &[String],
    globs: bool,
    force: bool,
    st: &ArchiveSettings,
) -> Result<ExtractOutcome> {
    let spec = spec_of(reg, archive)?;
    if !only.is_empty() && spec.container.is_none() {
        return Err(Error::Invalid(format!(
            "{}: tiene un solo archivo; extráigalo entero",
            archive.display()
        )));
    }
    let dest = dest
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_extract_dest(archive));
    different(archive, &dest)?;
    // Una extracción parcial puede completar una carpeta que ya existe.
    if fs::symlink_metadata(&dest).is_ok() && !force && only.is_empty() {
        return Err(Error::Exists(dest));
    }
    if let Some(dir) = dest.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    // La fase de publicación puede tener que comunicar un fallo de reversión,
    // incluso cuando el motivo inicial de la reversión fue una cancelación.
    match spec.container {
        None => extract_single(reg, archive, &spec, &dest, force, st),
        Some(_) => extract_container(reg, archive, &spec, &dest, (only, globs), force, st),
    }
}

/// Ruta de una entrada sin `./` inicial ni barras sobrantes, con `/` como separador.
fn norm_entry(p: &str) -> String {
    let p = p.replace('\\', "/");
    let mut s = p.as_str();
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s.trim_matches('/').to_string()
}

/// Destino que solo deja pasar las entradas pedidas; el resto se lee y se descarta (los límites
/// de la política siguen contando, así un archivo bomba no se esconde en lo que no se extrae).
struct Only<'a> {
    patterns: Vec<String>,
    globs: bool,
    hits: Vec<bool>,
    inner: &'a mut dyn Sink,
}

impl<'a> Only<'a> {
    fn new(only: &[String], globs: bool, inner: &'a mut dyn Sink) -> Self {
        let patterns: Vec<String> = only.iter().map(|p| norm_entry(p)).collect();
        Self {
            globs,
            hits: vec![false; patterns.len()],
            patterns,
            inner,
        }
    }

    fn wants(&mut self, e: &SafeEntry<'_>) -> bool {
        let names = [norm_entry(&e.meta.path), e.path.joined()];
        let mut any = false;
        for (p, hit) in self.patterns.iter().zip(&mut self.hits) {
            let glob = self.globs && p.contains(['*', '?']);
            if names.iter().any(|n| {
                n == p
                    || p.is_empty()
                    || n.strip_prefix(p.as_str())
                        .is_some_and(|rest| rest.starts_with('/'))
                    || (glob && glob_match(p, n))
            }) {
                *hit = true;
                any = true;
            }
        }
        any
    }

    fn missing(&self) -> Result<()> {
        let miss: Vec<String> = self
            .patterns
            .iter()
            .zip(&self.hits)
            .filter(|(_, h)| !**h)
            .map(|(p, _)| format!("«{p}»"))
            .collect();
        if miss.is_empty() {
            Ok(())
        } else {
            Err(Error::Invalid(format!(
                "no está en el archivo: {}",
                miss.join(", ")
            )))
        }
    }
}

impl Sink for Only<'_> {
    fn entry(&mut self, e: &SafeEntry<'_>, data: &mut dyn Read) -> Result<()> {
        if self.wants(e) {
            self.inner.entry(e, data)
        } else {
            io::copy(data, &mut io::sink())?;
            Ok(())
        }
    }
    fn finish(&mut self) -> Result<()> {
        self.inner.finish()
    }
}

fn extract_container(
    reg: &ArchiveRegistry,
    archive: &Path,
    spec: &ArchiveSpec,
    dest: &Path,
    (only, globs): (&[String], bool),
    force: bool,
    st: &ArchiveSettings,
) -> Result<ExtractOutcome> {
    let (mut reader, size) = open_reader(reg, archive, spec, &st.opts)?;
    let staging = tempfile::tempdir_in(parent(dest))?;
    let tmp = staging.path().to_owned();
    let mut policy = Policy::new(st.limits, Platform::current());
    policy.input_size = Some(size);
    let mut sink = DiskSink::new(&tmp);
    if only.is_empty() {
        or_cancelled(
            transfer(&mut *reader, &mut sink, &mut policy, &st.progress),
            st,
        )?;
    } else {
        let mut filtered = Only::new(only, globs, &mut sink);
        or_cancelled(
            transfer(&mut *reader, &mut filtered, &mut policy, &st.progress),
            st,
        )?;
        filtered.missing()?;
    }
    let files = count_files(&tmp)?;
    if st.progress.cancelled() {
        return Err(Error::Cancelled);
    }
    match fs::symlink_metadata(dest) {
        Ok(_) if !force && only.is_empty() => return Err(Error::Exists(dest.to_path_buf())),
        Ok(_) => {
            let mut plan = Vec::new();
            plan_merge(&tmp, dest, archive, &mut plan)?;
            if !force {
                if let Some(m) = plan.iter().find(|m| m.replace) {
                    return Err(Error::Exists(m.to.clone()));
                }
            }
            apply_merge(plan, dest, &st.progress)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            fs::rename(&tmp, dest)?;
            let _ = staging.keep();
        }
        Err(e) => return Err(e.into()),
    }
    let bytes = policy.bytes();
    let mut warnings = policy.warnings;
    warnings.extend(sink.warnings);
    Ok(ExtractOutcome {
        dest: dest.to_path_buf(),
        files,
        bytes,
        warnings,
    })
}

fn count_files(dir: &Path) -> Result<u64> {
    let mut n = 0;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        n += if entry.file_type()?.is_dir() {
            count_files(&entry.path())?
        } else {
            1
        };
    }
    Ok(n)
}

/// Copia `src` a `dst` aplicando la política (límites, razón de compresión) y la cancelación.
fn copy_guarded(
    src: &mut dyn Read,
    dst: &mut dyn Write,
    policy: &mut Policy,
    st: &ArchiveSettings,
    name: &str,
) -> Result<u64> {
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if st.progress.cancelled() {
            return Err(Error::Cancelled);
        }
        let n = src.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        policy.account(n as u64, name)?;
        st.progress
            .bytes
            .fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
        dst.write_all(&buf[..n])?;
        total += n as u64;
    }
}

fn layer_reader(
    reg: &ArchiveRegistry,
    archive: &Path,
    spec: &ArchiveSpec,
) -> Result<(Box<dyn Read>, u64)> {
    let l = spec
        .layer
        .ok_or_else(|| Error::Invalid("sin capa de compresión".into()))?;
    let layer = reg
        .layer(l)
        .ok_or_else(|| Error::Invalid(format!("{l} no está disponible")))?;
    let file = File::open(archive)?;
    let size = file.metadata()?.len();
    Ok((
        layer.reader(Box::new(BufReader::with_capacity(64 * 1024, file)))?,
        size,
    ))
}

fn extract_single(
    reg: &ArchiveRegistry,
    archive: &Path,
    spec: &ArchiveSpec,
    dest: &Path,
    force: bool,
    st: &ArchiveSettings,
) -> Result<ExtractOutcome> {
    let (mut r, size) = layer_reader(reg, archive, spec)?;
    let mut policy = Policy::new(st.limits, Platform::current());
    policy.input_size = Some(size);
    let (file, tmp) = stage(dest, force)?;
    let mut w = BufWriter::with_capacity(64 * 1024, file);
    let bytes = copy_guarded(&mut r, &mut w, &mut policy, st, &dest.display().to_string())?;
    w.flush()?;
    drop(w);
    if st.progress.cancelled() {
        return Err(Error::Cancelled);
    }
    publish(tmp, dest, force)?;
    Ok(ExtractOutcome {
        dest: dest.to_owned(),
        files: 1,
        bytes,
        warnings: policy.warnings,
    })
}

/// Escribe en un archivo el contenido de una sola entrada y descarta las demás.
struct OneFile {
    want: String,
    out: Option<BufWriter<File>>,
    found: bool,
}

impl Sink for OneFile {
    fn entry(&mut self, e: &SafeEntry<'_>, data: &mut dyn Read) -> Result<()> {
        let hit =
            !self.found && (norm_entry(&e.meta.path) == self.want || e.path.joined() == self.want);
        if !hit {
            io::copy(data, &mut io::sink())?;
            return Ok(());
        }
        if e.meta.kind != EntryKind::File {
            return Err(Error::Invalid(format!(
                "«{}» no es un archivo normal (es una carpeta o un enlace): extráigalo con su carpeta",
                self.want
            )));
        }
        self.found = true;
        let out = self
            .out
            .as_mut()
            .ok_or_else(|| Error::Invalid("salida cerrada".into()))?;
        io::copy(data, out)?;
        Ok(())
    }
    fn finish(&mut self) -> Result<()> {
        if let Some(mut w) = self.out.take() {
            w.flush()?;
        }
        Ok(())
    }
}

/// Extrae una sola entrada de un contenedor como un archivo suelto en `dest`, sin las carpetas
/// que la contienen dentro del archivo comprimido.
pub fn extract_file(
    reg: &ArchiveRegistry,
    archive: &Path,
    entry: &str,
    dest: &Path,
    force: bool,
    st: &ArchiveSettings,
) -> Result<ExtractOutcome> {
    let spec = spec_of(reg, archive)?;
    if spec.container.is_none() {
        return extract(reg, archive, Some(dest), force, st);
    }
    let want = norm_entry(entry);
    if want.is_empty() {
        return Err(Error::Invalid("indique qué archivo extraer".into()));
    }
    different(archive, dest)?;
    if fs::symlink_metadata(dest).is_ok() && !force {
        return Err(Error::Exists(dest.to_path_buf()));
    }
    if let Some(dir) = dest.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let (mut reader, size) = open_reader(reg, archive, &spec, &st.opts)?;
    let (file, tmp) = stage(dest, force)?;
    let mut policy = Policy::new(st.limits, Platform::current());
    policy.input_size = Some(size);
    let mut sink = OneFile {
        want,
        out: Some(BufWriter::with_capacity(64 * 1024, file)),
        found: false,
    };
    or_cancelled(
        transfer(&mut *reader, &mut sink, &mut policy, &st.progress),
        st,
    )?;
    if !sink.found {
        return Err(Error::Invalid(format!(
            "no está en el archivo: «{}»",
            sink.want
        )));
    }
    if st.progress.cancelled() {
        return Err(Error::Cancelled);
    }
    let bytes = fs::metadata(&tmp)?.len();
    publish(tmp, dest, force)?;
    Ok(ExtractOutcome {
        dest: dest.to_path_buf(),
        files: 1,
        bytes,
        warnings: policy.warnings,
    })
}

// ------------------------------------------------------------------ listar y probar

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub path: String,
    pub kind: EntryKind,
    /// `None` si el formato no declara el tamaño (una capa sola).
    pub size: Option<u64>,
    pub mode: Option<u32>,
    pub mtime: Option<i64>,
    pub link_target: Option<String>,
    /// Por qué no se extraería esta entrada, si no es segura.
    pub unsafe_reason: Option<String>,
}

/// Lista las entradas sin extraer nada y marca las que la política rechazaría.
pub fn list(reg: &ArchiveRegistry, archive: &Path, st: &ArchiveSettings) -> Result<Vec<Listed>> {
    let spec = spec_of(reg, archive)?;
    if spec.container.is_none() {
        return Ok(vec![Listed {
            path: stem_of(archive),
            kind: EntryKind::File,
            size: None,
            mode: None,
            mtime: None,
            link_target: None,
            unsafe_reason: None,
        }]);
    }
    let (mut reader, _) = open_reader(reg, archive, &spec, &st.opts)?;
    let mut out: Vec<Listed> = Vec::new();
    let platform = Platform::current();
    or_cancelled(
        reader.visit(&mut |m, _| {
            if st.progress.cancelled() {
                return Err(Error::Cancelled);
            }
            if out.len() as u64 >= st.limits.max_entries {
                return Err(Error::Unsafe {
                    entry: m.path.clone(),
                    why: format!("el archivo tiene más de {} entradas", st.limits.max_entries),
                });
            }
            let reason = match sanitize(&m.path, platform, st.limits.max_depth) {
                Err(r) => Some(r.message().to_string()),
                Ok(p) => match (m.kind, m.link_target.as_deref()) {
                    (EntryKind::Symlink, Some(t))
                        if !symlink_stays_inside(&p.parts, t, platform) =>
                    {
                        Some(format!("enlace hacia «{t}», fuera del destino"))
                    }
                    _ => None,
                },
            };
            out.push(Listed {
                path: m.path.clone(),
                kind: m.kind,
                size: Some(m.size),
                mode: m.mode,
                mtime: m.mtime,
                link_target: m.link_target.clone(),
                unsafe_reason: reason,
            });
            Ok(())
        }),
        st,
    )?;
    Ok(out)
}

#[derive(Debug)]
pub struct TestReport {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    pub warnings: Vec<String>,
}

/// Lee todo el contenido y comprueba las sumas de verificación, sin escribir nada.
pub fn test_archive(
    reg: &ArchiveRegistry,
    archive: &Path,
    st: &ArchiveSettings,
) -> Result<TestReport> {
    let spec = spec_of(reg, archive)?;
    let mut policy = Policy::new(st.limits, Platform::current());
    if spec.container.is_none() {
        let (mut r, size) = layer_reader(reg, archive, &spec)?;
        policy.input_size = Some(size);
        let bytes = or_cancelled(
            copy_guarded(&mut r, &mut io::sink(), &mut policy, st, &stem_of(archive)),
            st,
        )?;
        return Ok(TestReport {
            files: 1,
            dirs: 0,
            bytes,
            warnings: policy.warnings,
        });
    }
    let (mut reader, size) = open_reader(reg, archive, &spec, &st.opts)?;
    policy.input_size = Some(size);
    let mut sink = NullSink::default();
    or_cancelled(
        transfer(&mut *reader, &mut sink, &mut policy, &st.progress),
        st,
    )?;
    Ok(TestReport {
        files: sink.files,
        dirs: sink.dirs,
        bytes: sink.bytes,
        warnings: policy.warnings,
    })
}

// ------------------------------------------------------------------ crear y convertir

/// Escritor compartido: el contenedor escribe en él y, al terminar, se cierra la capa de
/// compresión que hay debajo (que necesita un `finish` explícito).
#[derive(Clone)]
struct Slot(Rc<RefCell<Option<Box<dyn LayerWriter>>>>);

impl Write for Slot {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self.0.borrow_mut().as_mut() {
            Some(w) => w.write(b),
            None => Err(io::Error::other("el flujo ya está cerrado")),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self.0.borrow_mut().as_mut() {
            Some(w) => w.flush(),
            None => Ok(()),
        }
    }
}

impl Slot {
    fn finish(&self) -> io::Result<()> {
        match self.0.borrow_mut().take() {
            Some(w) => w.finish(),
            None => Ok(()),
        }
    }
}

/// Prepara el escritor de un contenedor sobre `file`, con su capa de compresión si la lleva.
fn open_writer(
    reg: &ArchiveRegistry,
    spec: &ArchiveSpec,
    file: File,
    opts: &ArchiveOptions,
) -> Result<(Box<dyn ArchiveWriter>, Option<Slot>)> {
    let kind = need_kind(spec, "destino")?;
    let c = reg.container(kind).ok_or_else(|| unsupported(kind))?;
    if !c.caps().write {
        return Err(Error::Invalid(format!(
            "{kind} solo se puede leer, no crear"
        )));
    }
    // El nivel de compresión de la capa es el del usuario; el contenedor con capa no tiene el suyo.
    let (output, slot) = match spec.layer {
        Some(l) => {
            if c.caps().write_needs_seek {
                return Err(Error::Invalid(format!(
                    "{kind} no se puede comprimir con {l}: el formato ya comprime por dentro"
                )));
            }
            let layer = reg
                .layer(l)
                .ok_or_else(|| Error::Invalid(format!("{l} no está disponible")))?;
            if !layer.can_write() {
                return Err(Error::Invalid(format!("{l} solo se puede leer")));
            }
            let lw = layer.writer(
                Box::new(BufWriter::with_capacity(64 * 1024, file)),
                opts.level,
                opts.threads,
            )?;
            let slot = Slot(Rc::new(RefCell::new(Some(lw))));
            (
                Output::Stream(Box::new(BufWriter::with_capacity(64 * 1024, slot.clone()))),
                Some(slot),
            )
        }
        None if c.caps().write_needs_seek => (Output::Seekable(Box::new(file)), None),
        None => (
            Output::Stream(Box::new(BufWriter::with_capacity(64 * 1024, file))),
            None,
        ),
    };
    let container_opts = if spec.layer.is_some() {
        ArchiveOptions {
            level: None,
            ..opts.clone()
        }
    } else {
        opts.clone()
    };
    Ok((c.create(output, &container_opts)?, slot))
}

/// Cierra el escritor del contenedor y, después, su capa.
fn close(w: Box<dyn ArchiveWriter>, slot: Option<Slot>) -> Result<()> {
    w.finish()?;
    if let Some(s) = slot {
        s.finish()?;
    }
    Ok(())
}

#[derive(Debug)]
pub struct PackOutcome {
    pub output: PathBuf,
    pub files: u64,
    pub bytes: u64,
    pub warnings: Vec<String>,
}

/// Lee un archivo cuidando la cancelación y contando el progreso.
struct Watched<'a> {
    inner: File,
    progress: &'a Progress,
}

impl Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.cancelled() {
            return Err(io::Error::other("cancelado"));
        }
        let n = self.inner.read(buf)?;
        self.progress
            .bytes
            .fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(n)
    }
}

/// Coincidencia sencilla con `*` (cualquier tramo) y `?` (un carácter).
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

fn excluded(rel: &str, patterns: &[String]) -> bool {
    let base = rel.rsplit('/').next().unwrap_or(rel);
    patterns
        .iter()
        .any(|p| glob_match(p, base) || glob_match(p, rel))
}

fn unix_secs(t: std::io::Result<std::time::SystemTime>) -> Option<i64> {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .and_then(|d| i64::try_from(d.as_secs()).ok())
}

#[cfg(unix)]
fn mode_of(m: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(m.permissions().mode() & 0o777)
}

#[cfg(not(unix))]
fn mode_of(m: &fs::Metadata) -> Option<u32> {
    Some(if m.is_dir() { 0o755 } else { 0o644 })
}

struct Collected {
    entries: Vec<(PathBuf, EntryMeta)>,
    warnings: Vec<String>,
}

fn collect(
    path: &Path,
    rel: String,
    excl: &[String],
    skip: &[PathBuf],
    limit: u64,
    out: &mut Collected,
) -> Result<()> {
    if excluded(&rel, excl) {
        return Ok(());
    }
    if out.entries.len() as u64 >= limit {
        return Err(Error::Invalid(format!(
            "demasiados archivos (más de {limit}); ajuste el límite de entradas"
        )));
    }
    let md = fs::symlink_metadata(path)?;
    let ft = md.file_type();
    let mut meta = EntryMeta::file(rel.clone(), 0);
    meta.mode = mode_of(&md);
    meta.mtime = unix_secs(md.modified());
    if ft.is_symlink() {
        meta.kind = EntryKind::Symlink;
        meta.link_target = Some(fs::read_link(path)?.to_string_lossy().replace('\\', "/"));
        out.entries.push((path.to_path_buf(), meta));
    } else if ft.is_dir() {
        meta.kind = EntryKind::Dir;
        meta.path = format!("{rel}/");
        out.entries.push((path.to_path_buf(), meta));
        let mut names: Vec<_> = fs::read_dir(path)?
            .map(|e| e.map(|e| e.file_name()))
            .collect::<io::Result<_>>()?;
        names.sort();
        for n in names {
            let child = path.join(&n);
            let name = n.to_string_lossy();
            collect(&child, format!("{rel}/{name}"), excl, skip, limit, out)?;
        }
    } else if ft.is_file() {
        if skip.contains(&fs::canonicalize(path)?) {
            return Ok(()); // el propio archivo de salida
        }
        meta.size = md.len();
        out.entries.push((path.to_path_buf(), meta));
    } else {
        out.warnings
            .push(format!("{}: archivo especial omitido", path.display()));
    }
    Ok(())
}

/// Nombre con el que se guarda una entrada de primer nivel.
fn root_name(p: &Path) -> Result<String> {
    let abs = if p.file_name().is_some() {
        p.to_path_buf()
    } else {
        fs::canonicalize(p)?
    };
    abs.file_name()
        .and_then(|n| n.to_str())
        .map(String::from)
        .ok_or_else(|| {
            Error::Invalid(format!(
                "{}: no se puede deducir un nombre para guardarlo",
                p.display()
            ))
        })
}

/// Crea un archivo comprimido con los archivos y carpetas indicados. El formato sale de la
/// extensión de `output` (`.zip`, `.tar.gz`, `.tgz`, `.gz`…).
pub fn pack(
    reg: &ArchiveRegistry,
    inputs: &[PathBuf],
    output: &Path,
    excludes: &[String],
    force: bool,
    st: &ArchiveSettings,
) -> Result<PackOutcome> {
    let (spec, _) = ArchiveSpec::from_path(output).ok_or_else(|| {
        Error::Invalid(format!(
            "{}: extensión no reconocida (use .zip, .tar, .tar.gz, .tar.xz, .gz, .xz…)",
            output.display()
        ))
    })?;
    if inputs.is_empty() {
        return Err(Error::Invalid("indique qué archivos comprimir".into()));
    }
    for input in inputs {
        different(input, output)?;
    }
    let (file, tmp) = stage(output, force)?;
    let outcome = or_cancelled(
        pack_inner(reg, inputs, output, (file, &tmp), &spec, excludes, st),
        st,
    )?;
    if st.progress.cancelled() {
        return Err(Error::Cancelled);
    }
    publish(tmp, output, force)?;
    Ok(outcome)
}

fn pack_inner(
    reg: &ArchiveRegistry,
    inputs: &[PathBuf],
    output: &Path,
    (file, tmp): (File, &Path),
    spec: &ArchiveSpec,
    excludes: &[String],
    st: &ArchiveSettings,
) -> Result<PackOutcome> {
    // Capa sola (`.gz`, `.xz`…): comprime un único archivo.
    if spec.container.is_none() {
        let [input] = inputs else {
            return Err(Error::Invalid(
                "una capa de compresión (.gz, .bz2, .xz, .zst) solo admite un archivo; para varios use .tar.gz, .zip…".into(),
            ));
        };
        if !fs::metadata(input)?.is_file() {
            return Err(Error::Invalid(format!(
                "{}: para comprimir una carpeta use .tar.gz, .zip…",
                input.display()
            )));
        }
        let layer = spec
            .layer
            .and_then(|l| reg.layer(l))
            .ok_or_else(|| Error::Invalid("capa de compresión no disponible".into()))?;
        let mut w = layer.writer(
            Box::new(BufWriter::with_capacity(64 * 1024, file)),
            st.opts.level,
            st.opts.threads,
        )?;
        let mut r = Watched {
            inner: File::open(input)?,
            progress: &st.progress,
        };
        let bytes = io::copy(&mut r, &mut w)?;
        w.finish()?;
        return Ok(PackOutcome {
            output: output.to_path_buf(),
            files: 1,
            bytes,
            warnings: Vec::new(),
        });
    }
    let mut skip = vec![fs::canonicalize(tmp)?];
    if output.try_exists()? {
        skip.push(fs::canonicalize(output)?);
    }
    let mut col = Collected {
        entries: Vec::new(),
        warnings: Vec::new(),
    };
    for p in inputs {
        collect(
            p,
            root_name(p)?,
            excludes,
            &skip,
            st.limits.max_entries,
            &mut col,
        )?;
    }
    let mut seen = std::collections::HashSet::new();
    for (_, m) in &col.entries {
        if !seen.insert(m.path.to_lowercase()) {
            return Err(Error::Invalid(format!(
                "dos entradas se llamarían «{}»: renombre una de ellas",
                m.path
            )));
        }
    }
    // Avisos de portabilidad: nombres que Windows no admite.
    let bad: Vec<&str> = col
        .entries
        .iter()
        .filter(|(_, m)| !windows_safe(&m.path))
        .map(|(_, m)| m.path.as_str())
        .collect();
    let mut warnings = col.warnings;
    for p in bad.iter().take(5) {
        warnings.push(format!(
            "«{p}» no se podrá extraer con ese nombre en Windows"
        ));
    }
    if bad.len() > 5 {
        warnings.push(format!(
            "…y {} nombres más que Windows no admite",
            bad.len() - 5
        ));
    }
    let (mut writer, slot) = open_writer(reg, spec, file, &st.opts)?;
    let (mut files, mut bytes) = (0u64, 0u64);
    for (path, meta) in &col.entries {
        if st.progress.cancelled() {
            return Err(Error::Cancelled);
        }
        if meta.kind == EntryKind::File {
            let mut r = Watched {
                inner: File::open(path)?,
                progress: &st.progress,
            };
            writer.add(meta, &mut r)?;
            files += 1;
            bytes += meta.size;
        } else {
            writer.add(meta, &mut io::empty())?;
        }
    }
    close(writer, slot)?;
    Ok(PackOutcome {
        output: output.to_path_buf(),
        files,
        bytes,
        warnings,
    })
}

/// Convierte un contenedor en otro (p. ej. `.tar.gz` a `.zip`) pasando entrada por entrada,
/// con la misma política de seguridad que al extraer y sin escribir los archivos a disco.
pub fn repack(
    reg: &ArchiveRegistry,
    input: &Path,
    output: &Path,
    force: bool,
    st: &ArchiveSettings,
) -> Result<PackOutcome> {
    let in_spec = spec_of(reg, input)?;
    let (out_spec, _) = ArchiveSpec::from_path(output).ok_or_else(|| {
        Error::Invalid(format!(
            "{}: extensión de salida no reconocida",
            output.display()
        ))
    })?;
    if in_spec.container.is_none() || out_spec.container.is_none() {
        return Err(Error::Invalid(
            "convertir entre capas sueltas (.gz → .xz) se hace extrayendo y volviendo a comprimir"
                .into(),
        ));
    }
    different(input, output)?;
    let (file, tmp) = stage(output, force)?;
    let run = (|| -> Result<PackOutcome> {
        let (mut reader, size) = open_reader(reg, input, &in_spec, &st.opts)?;
        let (writer, slot) = open_writer(reg, &out_spec, file, &st.opts)?;
        let mut policy = Policy::new(st.limits, Platform::Unix);
        policy.input_size = Some(size);
        let mut sink = WriterSink::new(writer);
        // `transfer` cierra el contenedor al terminar; después se cierra su capa.
        transfer(&mut *reader, &mut sink, &mut policy, &st.progress)?;
        if let Some(s) = slot {
            s.finish()?;
        }
        Ok(PackOutcome {
            output: output.to_path_buf(),
            files: 0,
            bytes: policy.bytes(),
            warnings: policy.warnings,
        })
    })();
    let outcome = or_cancelled(run, st)?;
    if st.progress.cancelled() {
        return Err(Error::Cancelled);
    }
    publish(tmp, output, force)?;
    Ok(outcome)
}

/// Capas disponibles para escribir, con su rango de niveles (para la CLI y la interfaz).
pub fn layer_levels(reg: &ArchiveRegistry) -> Vec<(Compression, (u32, u32, u32))> {
    reg.layers()
        .filter(|l| l.can_write())
        .map(|l| (l.compression(), l.levels()))
        .collect()
}

#[cfg(test)]
mod tests;

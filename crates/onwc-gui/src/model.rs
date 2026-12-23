//! Lógica de la interfaz sin dependencias gráficas: lista de archivos, formato de destino
//! común, y ejecución en un hilo con avance por canal. Así se puede probar sin pantalla.
use onwc_core::{
    archive::{ArchiveKind, ArchiveOptions, ArchiveSpec},
    text::LineEnding,
    Error, Format, Options, Registry,
};
use onwc_engine::{
    archive_ops::{self, ArchiveSettings},
    convert_file, targets, Request,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{channel, Receiver},
        Arc,
    },
    thread,
};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// Sin convertir todavía (o con un formato nuevo desde el último intento).
    Pending,
    /// Pedido, esperando su turno en la tanda.
    Queued,
    Running,
    Done {
        output: PathBuf,
        warnings: Vec<String>,
    },
    Failed(Failure),
    Cancelled,
}

/// Qué se hace con un elemento de la lista.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Convertir un documento a ese formato.
    Doc(Format),
    /// Extraer un archivo comprimido (a una carpeta, o descomprimir una capa suelta).
    Extract,
    /// Comprimir una carpeta, o convertir un archivo comprimido, a un contenedor con esta extensión.
    Archive(&'static str),
}

/// Contenedores que se pueden crear: extensión y nombre que se muestra.
pub const ARCHIVE_TARGETS: &[(&str, &str)] = &[
    ("zip", "ZIP"),
    ("7z", "7z"),
    ("tar.gz", "TAR.GZ"),
    ("tar.xz", "TAR.XZ"),
    ("tar.zst", "TAR.ZST"),
    ("tar.bz2", "TAR.BZ2"),
    ("tar", "TAR"),
];

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Self::Doc(f) => f.name(),
            Self::Extract => "Extraer",
            Self::Archive(ext) => ARCHIVE_TARGETS
                .iter()
                .find(|(e, _)| *e == ext)
                .map_or("?", |(_, n)| n),
        }
    }
}

impl From<Format> for Target {
    fn from(f: Format) -> Self {
        Self::Doc(f)
    }
}

/// Por qué falló una conversión y, cuando se sabe, qué puede hacer el usuario.
#[derive(Debug, Clone, PartialEq)]
pub struct Failure {
    pub message: String,
    pub hint: Option<String>,
}

impl Failure {
    pub fn from_error(e: &Error) -> Self {
        match e {
            Error::NeedsOcr => Self {
                message: "el PDF no tiene texto seleccionable (parece un escaneo)".into(),
                hint: Some(
                    "Elegir otro formato no ayuda: todos necesitan el texto. Hace falta OCR, que aún no está disponible."
                        .into(),
                ),
            },
            Error::Password(m) => Self {
                message: m.clone(),
                hint: Some(
                    "Escriba la contraseña en Opciones («Contraseña de archivos») y vuelva a intentarlo."
                        .into(),
                ),
            },
            Error::Unsafe { .. } => Self {
                message: e.to_string(),
                hint: Some(
                    "El archivo trae rutas o enlaces peligrosos: no se extrajo nada y no se escribió fuera de la carpeta de destino."
                        .into(),
                ),
            },
            Error::Exists(p) => Self {
                message: format!("{} ya existe", file_name(p)),
                hint: Some(
                    "Active «Reemplazar archivos existentes» en Opciones o elija otra carpeta de salida."
                        .into(),
                ),
            },
            e => Self {
                message: e.to_string(),
                hint: None,
            },
        }
    }
}

fn job_output(input: &Path, to: Target, dir: Option<&Path>) -> PathBuf {
    let path = match to {
        Target::Doc(f) => return onwc_engine::batch::document_output(input, f, dir),
        Target::Extract => archive_ops::default_extract_dest(input),
        Target::Archive(ext) => archive_ops::default_pack_output(input, ext),
    };
    match dir {
        Some(d) => d.join(path.file_name().unwrap_or_default()),
        None => path,
    }
}

/// Ejecuta una tarea de la lista y devuelve la ruta del resultado y los avisos.
#[allow(clippy::too_many_arguments)]
fn run_job(
    reg: &Registry,
    areg: &onwc_core::archive::ArchiveRegistry,
    input: &Path,
    from: Option<Format>,
    to: Target,
    opts: &Options,
    overwrite: bool,
    dest: &Path,
    cancel: &Arc<AtomicBool>,
    password: Option<&str>,
) -> Result<(PathBuf, Vec<String>), Error> {
    // La cancelación del lote también detiene a mitad un archivo comprimido grande.
    let progress = onwc_core::archive::Progress {
        cancel: Arc::clone(cancel),
        ..Default::default()
    };
    let settings = |encrypt: bool| ArchiveSettings {
        opts: ArchiveOptions {
            password: password.map(String::from).filter(|_| encrypt),
            threads: std::thread::available_parallelism()
                .map_or(1, |n| n.get().saturating_sub(1))
                .clamp(1, 4),
            ..Default::default()
        },
        progress,
        ..Default::default()
    };
    match to {
        Target::Doc(to) => {
            let req = Request {
                input: input.to_path_buf(),
                from,
                to,
                output: Some(dest.to_path_buf()),
                opts: opts.clone(),
                overwrite,
            };
            convert_file(reg, &req).map(|o| (o.output, o.warnings))
        }
        Target::Extract => {
            // Para abrir un archivo protegido la contraseña hace falta; si no lo está, se ignora.
            let o = archive_ops::extract(areg, input, Some(dest), overwrite, &settings(true))?;
            Ok((o.dest, o.warnings))
        }
        Target::Archive(ext) => {
            let out = dest;
            let encrypt = matches!(ext, "zip" | "7z");
            if password.is_some() && !encrypt && input.is_dir() {
                return Err(Error::Invalid(
                    "las contraseñas solo se admiten en ZIP y 7z: quite la contraseña en Opciones o elija uno de esos formatos".into(),
                ));
            }
            let o = if input.is_dir() {
                archive_ops::pack(
                    areg,
                    &[input.to_path_buf()],
                    out,
                    &[],
                    overwrite,
                    &settings(encrypt),
                )?
            } else {
                // Convertir entre contenedores no cifra: la contraseña es solo para abrir.
                archive_ops::repack(areg, input, out, overwrite, &settings(false))?
            };
            Ok((o.output, o.warnings))
        }
    }
}

/// Avance de la última tanda de conversión.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Progress {
    pub total: usize,
    pub finished: usize,
    pub ok: usize,
    pub warned: usize,
    pub failed: usize,
    pub cancelled: usize,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub path: PathBuf,
    pub format: Option<Format>,
    /// Si es una carpeta o un archivo comprimido: cómo se llama ("carpeta", "ZIP", "TAR.GZ", "GZ"…).
    pub archive: Option<String>,
    /// Destinos posibles (calculado una vez al añadirlo).
    pub avail: Vec<Target>,
    /// Destino de este elemento (cada uno tiene el suyo).
    pub target: Option<Target>,
    pub selected: bool,
    /// Cuántas veces se ha intentado convertir con el formato actual.
    pub tries: u32,
    pub status: Status,
}

impl Item {
    /// Nombre del tipo de elemento para mostrar.
    pub fn type_name(&self) -> String {
        match (&self.archive, self.format) {
            (Some(a), Some(f)) => format!("{} en {a}", f.name()),
            (Some(a), None) => a.clone(),
            (None, Some(f)) => f.name().to_string(),
            (None, None) => "desconocido".to_string(),
        }
    }
}

pub struct Model {
    pub reg: Arc<Registry>,
    pub areg: Arc<onwc_core::archive::ArchiveRegistry>,
    pub items: Vec<Item>,
    /// Último formato elegido: los archivos que se añadan lo heredan si les sirve.
    last_target: Option<Target>,
    /// Contraseña para abrir archivos protegidos y cifrar los ZIP/7z que se creen. Nunca se guarda.
    pub archive_password: String,
    /// Ancla de la selección por rango (Mayús + clic).
    anchor: Option<usize>,
    pub out_dir: Option<PathBuf>,
    pub overwrite: bool,
    pub from_encoding: String,
    pub to_encoding: String,
    pub eol: Option<LineEnding>,
    rx: Option<Receiver<(usize, Status)>>,
    cancel: Arc<AtomicBool>,
    /// Archivos de la última tanda (para el resumen y la barra de avance).
    last_run: Vec<usize>,
    /// Se llama desde el hilo de trabajo cada vez que algo cambia, para despertar la interfaz.
    waker: Option<Arc<dyn Fn() + Send + Sync>>,
}

pub const ENCODINGS: &[&str] = &[
    "utf-8",
    "utf-16le",
    "utf-16be",
    "windows-1252",
    "iso-8859-1",
    "ascii",
];

impl Model {
    pub fn new(reg: Registry) -> Self {
        Self {
            reg: Arc::new(reg),
            areg: Arc::new(archive_ops::archive_registry()),
            archive_password: String::new(),
            items: Vec::new(),
            last_target: None,
            anchor: None,
            out_dir: None,
            overwrite: false,
            from_encoding: "utf-8".into(),
            to_encoding: "utf-8".into(),
            eol: None,
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            last_run: Vec::new(),
            waker: None,
        }
    }

    /// La interfaz registra aquí cómo despertarse: el hilo de trabajo no puede esperar a que haya
    /// un evento de ratón para que se vea el resultado.
    pub fn set_waker(&mut self, f: impl Fn() + Send + Sync + 'static) {
        self.waker = Some(Arc::new(f));
    }

    pub fn is_running(&self) -> bool {
        self.rx.is_some()
    }

    /// Añade archivos (sin repetir). Cada uno hereda el último formato elegido si le sirve,
    /// y si no el primero que tenga disponible. Devuelve cuántos se añadieron.
    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) -> usize {
        let before = self.items.len();
        for p in paths {
            // Ruta absoluta sin resolver enlaces: así «-x» no se confunde con una opción
            // al abrirlo con otros programas y las repeticiones se detectan bien.
            let p = std::path::absolute(&p).unwrap_or(p);
            if (!p.is_file() && !p.is_dir()) || self.items.iter().any(|i| i.path == p) {
                continue;
            }
            let (format, archive, avail) = self.classify(&p);
            let target = self
                .last_target
                .filter(|t| avail.contains(t))
                .or_else(|| avail.first().copied());
            self.items.push(Item {
                path: p,
                format,
                archive,
                avail,
                target,
                selected: false,
                tries: 0,
                status: Status::Pending,
            });
        }
        self.items.len() - before
    }

    /// Qué es una ruta y qué se puede hacer con ella: documento, archivo comprimido o carpeta.
    fn classify(&self, p: &Path) -> (Option<Format>, Option<String>, Vec<Target>) {
        let packs = |own: Option<&ArchiveSpec>| -> Vec<Target> {
            ARCHIVE_TARGETS
                .iter()
                .filter(|(ext, _)| {
                    own.is_none_or(|o| {
                        ArchiveSpec::from_name(&format!("x.{ext}")).map(|(s, _)| s) != Some(*o)
                    })
                })
                .map(|(ext, _)| Target::Archive(ext))
                .collect()
        };
        if p.is_dir() {
            return (None, Some("carpeta".into()), packs(None));
        }
        if let Some(f) = onwc_engine::detect(p) {
            let avail = targets(&self.reg, f).into_iter().map(Target::Doc).collect();
            return (Some(f), None, avail);
        }
        let Some(spec) = archive_ops::detect_archive(&self.areg, p) else {
            return (None, None, Vec::new());
        };
        let label = |c: Option<ArchiveKind>, l: Option<onwc_core::archive::Compression>| {
            let mut parts: Vec<String> = Vec::new();
            if let Some(c) = c {
                parts.push(c.to_string().to_uppercase());
            }
            if let Some(l) = l {
                parts.push(l.extension().to_uppercase());
            }
            parts.join(".")
        };
        let name = label(spec.container, spec.layer);
        let mut avail = vec![Target::Extract];
        if spec.container.is_some() {
            avail.extend(packs(Some(&spec)));
            return (None, Some(name), avail);
        }
        // Una capa suelta (`notas.csv.gz`): se puede descomprimir o convertir lo de dentro.
        let inner =
            ArchiveSpec::from_path(p).and_then(|(_, stem)| Format::from_path(Path::new(&stem)));
        if let Some(f) = inner {
            avail.extend(targets(&self.reg, f).into_iter().map(Target::Doc));
        }
        (inner, Some(name), avail)
    }

    /// Quita de la lista (no del disco). No se puede mientras se convierte.
    pub fn remove_many(&mut self, idx: &[usize]) {
        if self.is_running() {
            return;
        }
        let mut k = 0;
        self.items.retain(|_| {
            let keep = !idx.contains(&k);
            k += 1;
            keep
        });
        self.anchor = None;
        // Los índices de la tanda ya no valen.
        self.last_run.clear();
    }

    pub fn clear(&mut self) {
        if !self.is_running() {
            self.items.clear();
            self.anchor = None;
            self.last_run.clear();
        }
    }

    // ---- selección

    pub fn selected_indices(&self) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&i| self.items[i].selected)
            .collect()
    }

    pub fn all_indices(&self) -> Vec<usize> {
        (0..self.items.len()).collect()
    }

    pub fn select_only(&mut self, i: usize) {
        for (k, it) in self.items.iter_mut().enumerate() {
            it.selected = k == i;
        }
        self.anchor = Some(i);
    }

    /// Ctrl + clic / casilla: alterna un archivo sin tocar los demás.
    pub fn toggle(&mut self, i: usize) {
        if let Some(it) = self.items.get_mut(i) {
            it.selected = !it.selected;
            self.anchor = Some(i);
        }
    }

    /// Mayús + clic: selecciona desde el ancla hasta `i`.
    pub fn select_range(&mut self, i: usize) {
        let a = self.anchor.filter(|&a| a < self.items.len()).unwrap_or(i);
        let (lo, hi) = (a.min(i), a.max(i));
        for (k, it) in self.items.iter_mut().enumerate() {
            it.selected = (lo..=hi).contains(&k);
        }
    }

    pub fn select_all(&mut self) {
        self.items.iter_mut().for_each(|i| i.selected = true);
    }

    pub fn select_none(&mut self) {
        self.items.iter_mut().for_each(|i| i.selected = false);
    }

    pub fn all_selected(&self) -> bool {
        !self.items.is_empty() && self.items.iter().all(|i| i.selected)
    }

    // ---- formatos

    /// Destinos posibles de un archivo.
    pub fn item_targets(&self, i: usize) -> Vec<Target> {
        self.items
            .get(i)
            .map_or_else(Vec::new, |it| it.avail.clone())
    }

    /// Destinos posibles para todos los archivos indicados a la vez.
    pub fn common_targets(&self, idx: &[usize]) -> Vec<Target> {
        let mut common: Option<Vec<Target>> = None;
        for &i in idx {
            let t = self.item_targets(i);
            common = Some(match common {
                None => t,
                Some(mut c) => {
                    c.retain(|x| t.contains(x));
                    c
                }
            });
        }
        common.unwrap_or_default()
    }

    /// Formato de destino de esos archivos si es el mismo para todos.
    pub fn shared_target(&self, idx: &[usize]) -> Option<Target> {
        let mut it = idx.iter().filter_map(|&i| self.items.get(i));
        let first = it.next()?.target?;
        it.all(|x| x.target == Some(first)).then_some(first)
    }

    /// Fija el formato de destino de los archivos indicados (solo de los que lo admiten).
    /// Devuelve a cuántos se aplicó.
    pub fn set_target(&mut self, idx: &[usize], to: impl Into<Target>) -> usize {
        let to = to.into();
        if self.is_running() {
            return 0;
        }
        let ok: Vec<usize> = idx
            .iter()
            .copied()
            .filter(|&i| self.items.get(i).is_some_and(|it| it.avail.contains(&to)))
            .collect();
        let mut stale_run = false;
        for &i in &ok {
            let it = &mut self.items[i];
            if it.target != Some(to) {
                // Con otro formato, el resultado o el error anterior ya no dice nada del nuevo intento.
                it.target = Some(to);
                it.status = Status::Pending;
                it.tries = 0;
                if self.last_run.contains(&i) {
                    // El resumen de la tanda ya no describe lo que hay en pantalla.
                    stale_run = true;
                }
            }
        }
        if stale_run {
            self.last_run.clear();
        }
        if !ok.is_empty() {
            self.last_target = Some(to);
        }
        ok.len()
    }

    pub fn unknown_files(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.format.is_none() && i.archive.is_none())
            .count()
    }

    /// Archivos de la lista indicada que se pueden convertir (formato conocido y destino elegido).
    pub fn convertible(&self, idx: &[usize]) -> usize {
        idx.iter()
            .filter(|&&i| self.items.get(i).is_some_and(|it| it.target.is_some()))
            .count()
    }

    pub fn can_start(&self, idx: &[usize]) -> bool {
        !self.is_running() && self.convertible(idx) > 0
    }

    // ---- archivos

    /// Carpeta donde está (o estará) el resultado de un archivo.
    pub fn output_dir(&self, i: usize) -> Option<PathBuf> {
        let it = self.items.get(i)?;
        match &it.status {
            Status::Done { output, .. } => output.parent().map(Path::to_path_buf),
            _ => self
                .out_dir
                .clone()
                .or_else(|| it.path.parent().map(Path::to_path_buf)),
        }
    }

    /// Cambia el nombre del archivo en el disco y en la lista.
    pub fn rename(&mut self, i: usize, new_name: &str) -> Result<PathBuf, String> {
        if self.is_running() {
            return Err("Espere a que termine la conversión.".into());
        }
        let it = self
            .items
            .get(i)
            .ok_or("El archivo ya no está en la lista.")?;
        let new = crate::files::rename(&it.path, new_name)?;
        let was = it.path.clone();
        if self.items.iter().any(|x| x.path == new && x.path != was) {
            return Err("Ese archivo ya está en la lista.".into());
        }
        self.items[i].path = new.clone();
        Ok(new)
    }

    /// Borra del disco los archivos indicados y los quita de la lista. Devuelve (borrados, errores).
    pub fn delete_files(&mut self, idx: &[usize]) -> (usize, Vec<String>) {
        if self.is_running() {
            return (0, vec!["Espere a que termine la conversión.".into()]);
        }
        let mut gone = Vec::new();
        let mut errors = Vec::new();
        for &i in idx {
            let Some(it) = self.items.get(i) else {
                continue;
            };
            match crate::files::delete(&it.path) {
                Ok(()) => gone.push(i),
                Err(e) => errors.push(format!("{}: {e}", file_name(&it.path))),
            }
        }
        self.remove_many(&gone);
        (gone.len(), errors)
    }

    pub fn options(&self) -> Options {
        Options {
            from_encoding: self.from_encoding.clone(),
            to_encoding: self.to_encoding.clone(),
            eol: self.eol,
            sheet: None,
            ..Options::default()
        }
    }

    /// Lanza en un hilo la conversión de los archivos indicados, cada uno a su formato; se
    /// consulta con `poll`. Los demás archivos no se tocan.
    pub fn start(&mut self, idx: &[usize]) {
        if !self.can_start(idx) {
            return;
        }
        let (tx, rx) = channel();
        let reg = Arc::clone(&self.reg);
        let opts = self.options();
        let overwrite = self.overwrite;
        let mut seen = vec![false; self.items.len()];
        let mut jobs: Vec<(usize, PathBuf, Option<Format>, Target)> = Vec::new();
        for &i in idx {
            if let Some(it) = self.items.get(i) {
                if let (Some(to), false) = (it.target, seen[i]) {
                    seen[i] = true;
                    jobs.push((i, it.path.clone(), it.format, to));
                }
            }
        }
        for (i, ..) in &jobs {
            let it = &mut self.items[*i];
            it.status = Status::Queued;
            it.tries += 1;
        }
        self.last_run = jobs.iter().map(|j| j.0).collect();
        let waker = self.waker.clone();
        let out_dir = self.out_dir.clone();
        self.cancel.store(false, Ordering::Relaxed);
        let cancel = Arc::clone(&self.cancel);
        let areg = Arc::clone(&self.areg);
        let password = Some(self.archive_password.clone()).filter(|p| !p.is_empty());
        self.rx = Some(rx);
        thread::spawn(move || {
            let wake = || {
                if let Some(w) = &waker {
                    w();
                }
            };
            // Cada trabajo se planifica por separado: solo fallan los que chocan con una
            // entrada del lote o entre sí; los demás se convierten con normalidad.
            let dests: Vec<PathBuf> = jobs
                .iter()
                .map(|(_, input, _, to)| job_output(input, *to, out_dir.as_deref()))
                .collect();
            let verdicts =
                match onwc_engine::batch::BatchPaths::new(jobs.iter().map(|j| j.1.as_path())) {
                    Ok(mut paths) => paths.plan(&dests),
                    Err(e) => dests
                        .iter()
                        .map(|_| Err(Error::Invalid(e.to_string())))
                        .collect(),
                };
            let mut outputs = Vec::new();
            let mut ready = Vec::new();
            for (job, (dest, verdict)) in jobs.into_iter().zip(dests.into_iter().zip(verdicts)) {
                match verdict {
                    Ok(()) => {
                        ready.push(job);
                        outputs.push(dest);
                    }
                    Err(e) => {
                        let _ = tx.send((job.0, Status::Failed(Failure::from_error(&e))));
                    }
                }
            }
            wake();
            let jobs = ready;
            for ((i, input, from, to), dest) in jobs.into_iter().zip(outputs) {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send((i, Status::Cancelled));
                    wake();
                    continue;
                }
                let _ = tx.send((i, Status::Running));
                wake();
                let st = match run_job(
                    &reg,
                    &areg,
                    &input,
                    from,
                    to,
                    &opts,
                    overwrite,
                    &dest,
                    &cancel,
                    password.as_deref(),
                ) {
                    Ok((output, warnings)) => Status::Done { output, warnings },
                    Err(Error::Cancelled) => Status::Cancelled,
                    Err(e) => Status::Failed(Failure::from_error(&e)),
                };
                if tx.send((i, st)).is_err() {
                    return;
                }
                wake();
            }
            // Se cierra el canal y se avisa una última vez: así la interfaz ve que terminó
            // aunque nadie mueva el ratón.
            drop(tx);
            wake();
        });
    }

    /// Pide detener el lote: el archivo en curso termina y los demás quedan cancelados.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Recoge el avance pendiente. Devuelve `true` si hubo cambios.
    pub fn poll(&mut self) -> bool {
        let Some(rx) = &self.rx else { return false };
        let mut changed = false;
        loop {
            match rx.try_recv() {
                Ok((i, st)) => {
                    if let Some(it) = self.items.get_mut(i) {
                        it.status = st;
                        changed = true;
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.rx = None;
                    changed = true;
                    break;
                }
            }
        }
        changed
    }

    /// Avance de la última tanda; `None` si no hubo ninguna (o se vació la lista).
    pub fn progress(&self) -> Option<Progress> {
        if self.last_run.is_empty() {
            return None;
        }
        let mut p = Progress {
            total: self.last_run.len(),
            ..Default::default()
        };
        for it in self.last_run.iter().filter_map(|&i| self.items.get(i)) {
            match &it.status {
                Status::Done { warnings, .. } if warnings.is_empty() => p.ok += 1,
                Status::Done { .. } => p.warned += 1,
                Status::Failed(_) => p.failed += 1,
                Status::Cancelled => p.cancelled += 1,
                Status::Pending | Status::Queued | Status::Running => continue,
            }
            p.finished += 1;
        }
        Some(p)
    }

    pub fn failed_indices(&self) -> Vec<usize> {
        self.last_run
            .iter()
            .copied()
            .filter(|&i| {
                matches!(
                    self.items.get(i).map(|item| &item.status),
                    Some(Status::Failed(_))
                )
            })
            .collect()
    }

    pub fn dismiss_summary(&mut self) {
        if !self.is_running() {
            self.last_run.clear();
        }
    }

    /// Texto del resultado de la última tanda; vacío si no hay resultados que contar.
    pub fn summary(&self) -> String {
        let Some(p) = self.progress() else {
            return String::new();
        };
        let mut parts = Vec::new();
        if p.ok + p.warned > 0 || (p.failed == 0 && p.cancelled == 0) {
            let count = p.ok + p.warned;
            let mut converted = format!(
                "{count} {}",
                if count == 1 {
                    "convertido"
                } else {
                    "convertidos"
                }
            );
            if p.warned > 0 {
                converted.push_str(&format!(" ({} con avisos)", p.warned));
            }
            parts.push(converted);
        }
        if p.failed > 0 {
            parts.push(format!("{} con error", p.failed));
        }
        if p.cancelled > 0 {
            parts.push(format!(
                "{} {}",
                p.cancelled,
                if p.cancelled == 1 {
                    "cancelado"
                } else {
                    "cancelados"
                }
            ));
        }
        if p.finished == 0 {
            return String::new();
        }
        parts.join(", ")
    }
}

pub fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("onwc-gui-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    fn wait(m: &mut Model) {
        for _ in 0..500 {
            m.poll();
            if !m.is_running() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("la conversión no terminó");
    }

    fn done(m: &Model, i: usize) -> bool {
        matches!(m.items[i].status, Status::Done { .. })
    }

    fn three(d: &Path) -> Model {
        fs::write(d.join("a.md"), "# Hola\n").unwrap();
        fs::write(d.join("b.md"), "# Dos\n").unwrap();
        fs::write(d.join("c.csv"), "x,y\n1,2\n").unwrap();
        let mut m = Model::new(onwc_engine::registry());
        assert_eq!(m.add(["a.md", "b.md", "c.csv"].map(|n| d.join(n))), 3);
        m
    }

    #[test]
    fn colision_de_lote_no_publica_ni_con_reemplazo() {
        let d = tmp("colision");
        fs::write(d.join("x.md"), "hola").unwrap();
        fs::write(d.join("x.txt"), "otro").unwrap();
        let mut m = Model::new(onwc_engine::registry());
        m.overwrite = true;
        m.add([d.join("x.md"), d.join("x.txt")]);
        m.set_target(&[0, 1], Format::Pdf);
        m.start(&[0, 1]);
        wait(&mut m);
        assert!(m
            .items
            .iter()
            .all(|it| matches!(it.status, Status::Failed(_))));
        assert!(!d.join("x.pdf").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn una_colision_solo_falla_los_trabajos_implicados() {
        let d = tmp("colision-parcial");
        fs::write(d.join("x.md"), "hola").unwrap();
        fs::write(d.join("x.txt"), "otro").unwrap();
        fs::write(d.join("libre.md"), "# libre\n").unwrap();
        let mut m = Model::new(onwc_engine::registry());
        m.add([d.join("x.md"), d.join("x.txt"), d.join("libre.md")]);
        m.set_target(&[0, 1, 2], Format::Html);
        m.start(&[0, 1, 2]);
        wait(&mut m);
        assert!(
            matches!(&m.items[0].status, Status::Failed(f) if f.message.contains("misma salida"))
        );
        assert!(
            matches!(&m.items[1].status, Status::Failed(f) if f.message.contains("misma salida"))
        );
        assert!(done(&m, 2), "{:?}", m.items[2].status);
        assert!(d.join("libre.html").exists() && !d.join("x.html").exists());
        assert_eq!(m.summary(), "1 convertido, 2 con error");
        assert_eq!(m.failed_indices(), vec![0, 1]);
        m.start(&m.failed_indices());
        wait(&mut m);
        assert_eq!(m.items[2].tries, 1);
        assert_eq!(m.summary(), "2 con error");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn una_salida_igual_a_una_entrada_no_arrastra_al_resto() {
        let d = tmp("salida-es-entrada");
        fs::create_dir_all(d.join("carpeta")).unwrap();
        fs::write(d.join("carpeta/a.txt"), "a").unwrap();
        fs::write(d.join("notas.md"), "# notas\n").unwrap();
        // Primero se crea un ZIP real junto a la carpeta.
        let mut m = Model::new(onwc_engine::registry());
        m.add([d.join("carpeta")]);
        m.start(&[0]);
        wait(&mut m);
        assert!(done(&m, 0));
        let zip = fs::read(d.join("carpeta.zip")).unwrap();
        // Ahora la carpeta y su ZIP van juntos: la carpeta produciría el ZIP de entrada.
        let mut m = Model::new(onwc_engine::registry());
        m.overwrite = true;
        m.add([d.join("carpeta"), d.join("carpeta.zip"), d.join("notas.md")]);
        m.set_target(&[2], Format::Html);
        m.start(&[0, 1, 2]);
        wait(&mut m);
        assert!(
            matches!(&m.items[0].status, Status::Failed(f) if f.message.contains("entrada del lote")),
            "{:?}",
            m.items[0].status
        );
        assert_eq!(
            fs::read(d.join("carpeta.zip")).unwrap(),
            zip,
            "la entrada no se pisa"
        );
        // Extraer el ZIP produciría la carpeta de entrada: también se rechaza.
        assert!(
            matches!(&m.items[1].status, Status::Failed(f) if f.message.contains("entrada del lote")),
            "{:?}",
            m.items[1].status
        );
        assert_eq!(fs::read(d.join("carpeta/a.txt")).unwrap(), b"a");
        assert!(done(&m, 2) && d.join("notas.html").exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn cada_archivo_tiene_su_formato_y_se_convierte_solo_la_seleccion() {
        let d = tmp("especifico");
        let mut m = three(&d);
        assert!(
            m.items.iter().all(|i| i.target.is_some()),
            "destino por defecto"
        );
        // Se elige un formato distinto para cada uno.
        assert_eq!(m.set_target(&[0], Format::Docx), 1);
        assert_eq!(m.set_target(&[1], Format::Pdf), 1);
        assert_eq!(m.set_target(&[2], Format::Xlsx), 1);
        // Solo se convierte el segundo.
        m.select_only(1);
        let sel = m.selected_indices();
        assert_eq!(sel, [1]);
        m.start(&sel);
        wait(&mut m);
        assert!(done(&m, 1) && d.join("b.pdf").exists());
        assert_eq!(m.items[0].status, Status::Pending);
        assert_eq!(m.items[2].status, Status::Pending);
        assert!(!d.join("a.docx").exists() && !d.join("c.xlsx").exists());
        // Ahora todos: cada cual a su formato; el ya convertido falla por existir y no se pisa.
        m.start(&m.all_indices());
        wait(&mut m);
        assert!(done(&m, 0) && done(&m, 2));
        assert!(matches!(&m.items[1].status, Status::Failed(f) if f.message.contains("ya existe")));
        assert!(d.join("a.docx").exists() && d.join("c.xlsx").exists());
        assert_eq!(m.summary(), "2 convertidos (1 con avisos), 1 con error");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn formatos_comunes_de_la_seleccion_y_destino_heredado() {
        let d = tmp("comunes");
        let mut m = three(&d);
        // Dos Markdown comparten destinos de documento; con el CSV solo los comunes a ambos.
        let md = m.common_targets(&[0, 1]);
        assert!(md.contains(&Target::Doc(Format::Docx)) && md.contains(&Target::Doc(Format::Pdf)));
        let mixto = m.common_targets(&[0, 2]);
        assert!(
            mixto.contains(&Target::Doc(Format::Pdf)) && mixto.contains(&Target::Doc(Format::Html))
        );
        assert!(m.common_targets(&[]).is_empty());
        // Un formato que no sirve a algún archivo se aplica solo a los que lo admiten.
        fs::write(d.join("s.srt"), "1\n00:00:01,000 --> 00:00:02,000\nhola\n").unwrap();
        m.add([d.join("s.srt")]);
        assert_eq!(m.items.len(), 4);
        assert_eq!(
            m.set_target(&[0, 1, 2, 3], Format::Vtt),
            1,
            "solo el SRT admite VTT"
        );
        assert_eq!(m.items[3].target, Some(Target::Doc(Format::Vtt)));
        assert_ne!(m.items[0].target, Some(Target::Doc(Format::Vtt)));
        // shared_target: mismo formato o ninguno.
        m.set_target(&[0, 1], Format::Html);
        assert_eq!(m.shared_target(&[0, 1]), Some(Target::Doc(Format::Html)));
        assert_eq!(m.shared_target(&[0, 2]), None);
        // Los archivos nuevos heredan el último formato elegido solo si les sirve.
        fs::write(d.join("d.md"), "x").unwrap();
        m.add([d.join("d.md")]);
        assert_eq!(
            m.items[4].target,
            Some(Target::Doc(Format::Html)),
            "último elegido: HTML"
        );
        m.set_target(&[3], Format::Vtt);
        fs::write(d.join("e.md"), "x").unwrap();
        m.add([d.join("e.md")]);
        assert_ne!(
            m.items[5].target,
            Some(Target::Doc(Format::Vtt)),
            "VTT no sirve a un Markdown"
        );
        assert!(m.items[5].target.is_some());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn seleccion_con_clic_control_y_mayus() {
        let d = tmp("seleccion");
        let mut m = three(&d);
        fs::write(d.join("d.md"), "x").unwrap();
        fs::write(d.join("e.md"), "x").unwrap();
        m.add([d.join("d.md"), d.join("e.md")]);
        m.select_only(1);
        assert_eq!(m.selected_indices(), [1]);
        m.toggle(3);
        assert_eq!(m.selected_indices(), [1, 3]);
        m.toggle(1);
        assert_eq!(m.selected_indices(), [3]);
        m.select_only(1);
        m.select_range(3);
        assert_eq!(m.selected_indices(), [1, 2, 3]);
        m.select_range(0);
        assert_eq!(
            m.selected_indices(),
            [0, 1],
            "el rango parte siempre del ancla"
        );
        assert!(!m.all_selected());
        m.select_all();
        assert!(m.all_selected());
        m.select_none();
        assert!(m.selected_indices().is_empty());
        // Quitar varios a la vez deja el resto en orden.
        m.remove_many(&[0, 2, 4]);
        let names: Vec<_> = m.items.iter().map(|i| file_name(&i.path)).collect();
        assert_eq!(names, ["b.md", "d.md"]);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn sin_repetidos_ni_inexistentes_y_desconocidos_se_omiten() {
        let d = tmp("lote");
        fs::write(d.join("a.md"), "# Hola\n").unwrap();
        fs::write(d.join("c.xyz"), "?").unwrap();
        let mut m = Model::new(onwc_engine::registry());
        assert_eq!(
            m.add([
                d.join("a.md"),
                d.join("a.md"),
                d.join("./a.md"),
                d.join("no-existe.md"),
                d.join("c.xyz"),
            ]),
            2,
            "sin repetidos (aunque la ruta se escriba distinto) ni inexistentes"
        );
        assert_eq!(m.unknown_files(), 1);
        assert_eq!(m.items[1].target, None);
        assert!(m.item_targets(1).is_empty());
        // El desconocido no impide convertir los demás.
        let all = m.all_indices();
        assert_eq!(m.convertible(&all), 1);
        m.set_target(&[0], Format::Docx);
        m.start(&all);
        wait(&mut m);
        assert!(done(&m, 0) && m.items[1].status == Status::Pending);
        // Solo el desconocido: no hay nada que convertir.
        assert!(!m.can_start(&[1]));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn cancelar_detiene_el_lote() {
        let d = tmp("cancelar");
        for i in 0..40 {
            fs::write(
                d.join(format!("f{i}.md")),
                "# Hola\n\ntexto de prueba\n".repeat(200),
            )
            .unwrap();
        }
        let mut m = Model::new(onwc_engine::registry());
        m.add((0..40).map(|i| d.join(format!("f{i}.md"))));
        let all = m.all_indices();
        m.set_target(&all, Format::Pdf);
        m.start(&all);
        assert!(m.is_running());
        // Mientras se convierte no se puede cambiar nada que mueva índices.
        m.remove_many(&[0]);
        assert_eq!(m.set_target(&[1], Format::Docx), 0);
        assert_eq!(m.items.len(), 40);
        m.cancel();
        wait(&mut m);
        let cancelled = m
            .items
            .iter()
            .filter(|i| i.status == Status::Cancelled)
            .count();
        let hechos = (0..40).filter(|&i| done(&m, i)).count();
        assert!(
            cancelled > 0 && cancelled + hechos == 40,
            "canceladas {cancelled}, hechas {hechos}"
        );
        assert!(m.summary().contains("cancelado"));
        // Se puede volver a lanzar: reinicia la bandera.
        m.overwrite = true;
        m.start(&all);
        wait(&mut m);
        assert!((0..40).all(|i| done(&m, i)));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn carpeta_de_salida_y_su_ubicacion_por_archivo() {
        let d = tmp("salida");
        fs::write(d.join("t.csv"), "a,b\n1,2\n").unwrap();
        let mut m = Model::new(onwc_engine::registry());
        m.add([d.join("t.csv")]);
        assert_eq!(
            m.output_dir(0),
            Some(d.clone()),
            "antes de convertir: junto al original"
        );
        m.out_dir = Some(d.join("fuera"));
        assert_eq!(m.output_dir(0), Some(d.join("fuera")));
        m.set_target(&[0], Format::Xlsx);
        m.start(&[0]);
        wait(&mut m);
        assert!(d.join("fuera/t.xlsx").exists(), "{:?}", m.items);
        // Con el resultado hecho, se informa de donde quedó realmente.
        m.out_dir = None;
        assert_eq!(m.output_dir(0), Some(d.join("fuera")));
        assert_eq!(m.output_dir(9), None);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn renombrar_y_borrar_actualizan_disco_y_lista() {
        let d = tmp("archivos");
        let mut m = three(&d);
        let nuevo = m.rename(0, "primero.md").unwrap();
        assert_eq!(nuevo, d.join("primero.md"));
        assert_eq!(m.items[0].path, nuevo);
        assert!(d.join("primero.md").exists() && !d.join("a.md").exists());
        assert!(m.rename(0, "b.md").unwrap_err().contains("Ya existe"));
        assert!(m.rename(7, "x.md").is_err());
        // Borrar: sale del disco y de la lista; lo que no se pueda borrar se informa.
        let (n, errs) = m.delete_files(&[1, 2]);
        assert_eq!((n, errs.len()), (2, 0));
        assert_eq!(m.items.len(), 1);
        assert!(
            !d.join("b.md").exists() && !d.join("c.csv").exists() && d.join("primero.md").exists()
        );
        fs::remove_file(d.join("primero.md")).unwrap();
        let (n, errs) = m.delete_files(&[0]);
        assert_eq!(
            (n, errs.len()),
            (0, 1),
            "ya no existe: error y sigue en la lista"
        );
        assert_eq!(m.items.len(), 1);
        fs::remove_dir_all(d).unwrap();
    }

    /// PNG blanco de 8×8: sirve de «escaneo» (al pasarlo a PDF queda una página sin texto).
    const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x08, 0x08, 0x02, 0x00, 0x00, 0x00, 0x4b,
        0x6d, 0x29, 0xdc, 0x00, 0x00, 0x00, 0x0f, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0x8f, 0x03, 0x30, 0x0c, 0x2d, 0x09, 0x00, 0xba, 0x1e, 0xbf, 0x41, 0x30, 0x93, 0x0a, 0xfc,
        0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    #[test]
    fn un_pdf_escaneado_falla_con_explicacion_y_el_estado_se_reinicia_al_cambiar_de_formato() {
        let d = tmp("escaneo");
        fs::write(d.join("hoja.png"), PNG).unwrap();
        let mut m = Model::new(onwc_engine::registry());
        m.add([d.join("hoja.png")]);
        m.set_target(&[0], Format::Pdf);
        m.start(&[0]);
        wait(&mut m);
        assert!(done(&m, 0), "{:?}", m.items[0].status);
        // El PDF resultante no tiene texto: parece un escaneo.
        m.add([d.join("hoja.pdf")]);
        assert_eq!(m.items.len(), 2);
        m.set_target(&[1], Format::Txt);
        m.start(&[1]);
        wait(&mut m);
        let Status::Failed(f) = m.items[1].status.clone() else {
            panic!("{:?}", m.items[1].status)
        };
        assert!(f.message.contains("escaneo"), "{f:?}");
        assert!(f
            .hint
            .as_deref()
            .is_some_and(|h| h.contains("OCR") && h.contains("otro formato")));
        assert_eq!(m.items[1].tries, 1);
        assert_eq!(m.summary(), "1 con error");
        // Mismo formato otra vez: sigue fallando y se cuenta el intento.
        m.start(&[1]);
        wait(&mut m);
        assert_eq!(m.items[1].tries, 2);
        assert!(matches!(m.items[1].status, Status::Failed(_)));
        // Con otro formato, el error anterior deja de mostrarse: nuevo intento desde cero.
        assert_eq!(m.set_target(&[1], Format::Docx), 1);
        assert_eq!(m.items[1].status, Status::Pending);
        assert_eq!(m.items[1].tries, 0);
        assert_eq!(m.summary(), "", "el resumen de la tanda vieja ya no vale");
        // Volver a elegir el mismo formato no borra nada.
        m.start(&[1]);
        wait(&mut m);
        assert!(matches!(m.items[1].status, Status::Failed(_)));
        m.set_target(&[1], Format::Docx);
        assert!(
            matches!(m.items[1].status, Status::Failed(_)),
            "mismo formato: se conserva"
        );
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn el_hilo_avisa_a_la_interfaz_en_cada_cambio_y_al_terminar() {
        use std::sync::atomic::AtomicUsize;
        let d = tmp("aviso");
        fs::write(d.join("a.md"), "# a\n").unwrap();
        fs::write(d.join("b.md"), "# b\n").unwrap();
        let mut m = Model::new(onwc_engine::registry());
        let calls = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&calls);
        m.set_waker(move || {
            c.fetch_add(1, Ordering::SeqCst);
        });
        m.add([d.join("a.md"), d.join("b.md")]);
        m.start(&m.all_indices());
        // Recién lanzado, todo está en cola o en marcha.
        assert!(m.items.iter().all(|i| matches!(
            i.status,
            Status::Queued | Status::Running | Status::Done { .. }
        )));
        assert_eq!(m.progress().unwrap().total, 2);
        wait(&mut m);
        // Dos mensajes por archivo (en marcha y resultado) y uno final al cerrar.
        assert!(
            calls.load(Ordering::SeqCst) >= 5,
            "{}",
            calls.load(Ordering::SeqCst)
        );
        let p = m.progress().unwrap();
        assert_eq!(
            (p.total, p.finished, p.ok + p.warned, p.failed),
            (2, 2, 2, 0)
        );
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn el_resumen_es_de_la_ultima_tanda_y_se_puede_ocultar() {
        let d = tmp("resumen");
        let mut m = three(&d);
        assert_eq!(m.summary(), "", "sin tandas no hay resumen");
        m.set_target(&[0], Format::Docx);
        m.start(&[0]);
        wait(&mut m);
        assert_eq!(m.summary(), "1 convertido (1 con avisos)");
        // Una tanda nueva con otro archivo no arrastra el resultado de la anterior.
        m.set_target(&[1], Format::Pdf);
        m.start(&[1]);
        wait(&mut m);
        assert_eq!(m.summary(), "1 convertido (1 con avisos)");
        assert_eq!(m.progress().unwrap().total, 1);
        m.dismiss_summary();
        assert_eq!(m.summary(), "");
        assert!(m.progress().is_none());
        // El estado de cada archivo se conserva aunque se oculte el resumen.
        assert!(done(&m, 0) && done(&m, 1));
        // Quitar archivos de la lista invalida la tanda (los índices cambian).
        m.start(&[0, 1]);
        wait(&mut m);
        m.remove_many(&[0]);
        assert!(m.progress().is_none());
        fs::remove_dir_all(d).unwrap();
    }

    fn project(d: &Path) -> PathBuf {
        let p = d.join("proyecto");
        fs::create_dir_all(p.join("sub")).unwrap();
        fs::write(p.join("a.txt"), "hola\n").unwrap();
        fs::write(p.join("sub/b.txt"), "adios\n".repeat(2000)).unwrap();
        p
    }

    #[test]
    fn carpetas_y_archivos_comprimidos_se_clasifican_y_ofrecen_sus_acciones() {
        let d = tmp("clasifica");
        let p = project(&d);
        let areg = archive_ops::archive_registry();
        let st = ArchiveSettings::default();
        archive_ops::pack(
            &areg,
            std::slice::from_ref(&p),
            &d.join("p.zip"),
            &[],
            false,
            &st,
        )
        .unwrap();
        archive_ops::pack(
            &areg,
            std::slice::from_ref(&p),
            &d.join("p.tar.gz"),
            &[],
            false,
            &st,
        )
        .unwrap();
        fs::write(d.join("datos.csv"), "a,b\n1,2\n").unwrap();
        archive_ops::pack(
            &areg,
            &[d.join("datos.csv")],
            &d.join("datos.csv.gz"),
            &[],
            false,
            &st,
        )
        .unwrap();
        fs::remove_file(d.join("datos.csv")).unwrap();
        // Un DOCX es un ZIP por dentro, pero sigue siendo un documento.
        let md = d.join("nota.md");
        fs::write(&md, "# Hola\n").unwrap();
        let docx = d.join("nota.docx");
        convert_file(
            &onwc_engine::registry(),
            &Request {
                input: md,
                from: None,
                to: Format::Docx,
                output: Some(docx.clone()),
                opts: Options::default(),
                overwrite: false,
            },
        )
        .unwrap();
        fs::write(d.join("raro.bin"), [1u8, 2, 3]).unwrap();

        let mut m = Model::new(onwc_engine::registry());
        let names = [
            "proyecto",
            "p.zip",
            "p.tar.gz",
            "datos.csv.gz",
            "nota.docx",
            "raro.bin",
        ];
        assert_eq!(m.add(names.map(|n| d.join(n))), 6);
        let by = |n: &str| m.items.iter().find(|i| file_name(&i.path) == n).unwrap();

        let dir = by("proyecto");
        assert_eq!(dir.type_name(), "carpeta");
        assert_eq!(dir.avail.len(), ARCHIVE_TARGETS.len());
        assert_eq!(dir.target, Some(Target::Archive("zip")));

        let z = by("p.zip");
        assert_eq!(z.type_name(), "ZIP");
        assert_eq!(z.target, Some(Target::Extract), "extraer es lo primero");
        assert!(
            !z.avail.contains(&Target::Archive("zip")),
            "no se ofrece convertir a lo mismo"
        );
        assert!(z.avail.contains(&Target::Archive("7z")));
        let tgz = by("p.tar.gz");
        assert_eq!(tgz.type_name(), "TAR.GZ");
        assert!(
            !tgz.avail.contains(&Target::Archive("tar.gz"))
                && tgz.avail.contains(&Target::Archive("zip"))
        );

        let capa = by("datos.csv.gz");
        assert_eq!(capa.format, Some(Format::Csv));
        assert_eq!(capa.type_name(), "CSV en GZ");
        assert!(
            capa.avail.contains(&Target::Extract)
                && capa.avail.contains(&Target::Doc(Format::Json))
        );

        let doc = by("nota.docx");
        assert!(doc.archive.is_none() && doc.format == Some(Format::Docx));
        assert!(doc.avail.iter().all(|t| matches!(t, Target::Doc(_))));

        assert!(by("raro.bin").avail.is_empty());
        assert_eq!(m.unknown_files(), 1, "solo el .bin es desconocido");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn comprimir_extraer_y_convertir_desde_la_lista() {
        let d = tmp("acciones");
        let p = project(&d);
        let mut m = Model::new(onwc_engine::registry());
        m.add([p.clone()]);
        // Comprimir la carpeta a 7z.
        m.set_target(&[0], Target::Archive("7z"));
        m.start(&[0]);
        wait(&mut m);
        let Status::Done { output, .. } = &m.items[0].status else {
            panic!("{:?}", m.items[0].status)
        };
        assert_eq!(output, &d.join("proyecto.7z"));
        // Con el archivo ya hecho, otra vez falla sin tocarlo y explica qué hacer.
        m.start(&[0]);
        wait(&mut m);
        let Status::Failed(f) = &m.items[0].status else {
            panic!("debía fallar")
        };
        assert!(
            f.hint.as_deref().unwrap_or("").contains("Reemplazar"),
            "{f:?}"
        );
        // Extraer ese 7z a una carpeta de salida elegida.
        let out = d.join("salida");
        let mut m = Model::new(onwc_engine::registry());
        m.out_dir = Some(out.clone());
        m.add([d.join("proyecto.7z")]);
        assert_eq!(m.items[0].target, Some(Target::Extract));
        m.start(&[0]);
        wait(&mut m);
        assert!(done(&m, 0), "{:?}", m.items[0].status);
        assert_eq!(
            fs::read_to_string(out.join("proyecto/proyecto/a.txt")).unwrap(),
            "hola\n"
        );
        // Convertir 7z → tar.zst y de ahí → zip.
        m.out_dir = None;
        m.set_target(&[0], Target::Archive("tar.zst"));
        m.start(&[0]);
        wait(&mut m);
        assert!(
            done(&m, 0) && d.join("proyecto.tar.zst").exists(),
            "{:?}",
            m.items[0].status
        );
        // Una capa suelta: convertir lo de dentro.
        let areg = archive_ops::archive_registry();
        fs::write(d.join("t.csv"), "x,y\n1,2\n").unwrap();
        archive_ops::pack(
            &areg,
            &[d.join("t.csv")],
            &d.join("t.csv.xz"),
            &[],
            false,
            &ArchiveSettings::default(),
        )
        .unwrap();
        let mut m = Model::new(onwc_engine::registry());
        m.add([d.join("t.csv.xz")]);
        m.set_target(&[0], Format::Tsv);
        m.start(&[0]);
        wait(&mut m);
        assert!(done(&m, 0), "{:?}", m.items[0].status);
        assert_eq!(fs::read_to_string(d.join("t.tsv")).unwrap(), "x\ty\n1\t2\n");
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn contrasena_de_archivos_y_cancelacion() {
        let d = tmp("clave");
        let p = project(&d);
        let areg = archive_ops::archive_registry();
        let enc = ArchiveSettings {
            opts: ArchiveOptions {
                password: Some("s3creta".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        archive_ops::pack(&areg, &[p], &d.join("c.zip"), &[], false, &enc).unwrap();
        let mut m = Model::new(onwc_engine::registry());
        m.add([d.join("c.zip")]);
        m.start(&[0]);
        wait(&mut m);
        let Status::Failed(f) = &m.items[0].status else {
            panic!("debía pedir contraseña")
        };
        assert!(
            f.hint
                .as_deref()
                .unwrap_or("")
                .contains("Contraseña de archivos"),
            "{f:?}"
        );
        assert!(!d.join("c").exists(), "no queda nada a medias");
        m.archive_password = "mala".into();
        m.start(&[0]);
        wait(&mut m);
        assert!(matches!(m.items[0].status, Status::Failed(_)));
        m.archive_password = "s3creta".into();
        m.start(&[0]);
        wait(&mut m);
        assert!(done(&m, 0), "{:?}", m.items[0].status);
        assert_eq!(
            fs::read_to_string(d.join("c/proyecto/a.txt")).unwrap(),
            "hola\n"
        );
        // Cancelar nada más lanzar (la carrera es real): acaba cancelado o ya hecho, pero sin restos.
        // La cancelación a mitad de un archivo grande se prueba en el motor (`limites_y_cancelacion…`).
        let mut m = Model::new(onwc_engine::registry());
        m.archive_password = "s3creta".into();
        m.overwrite = true;
        m.add([d.join("c.zip")]);
        m.start(&[0]);
        m.cancel();
        wait(&mut m);
        assert!(matches!(
            m.items[0].status,
            Status::Cancelled | Status::Done { .. }
        ));
        let sobras: Vec<_> = fs::read_dir(&d)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("onwc-"))
            .collect();
        assert!(sobras.is_empty(), "{sobras:?}");
        fs::remove_dir_all(d).unwrap();
    }
}

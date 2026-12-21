//! Lógica de la interfaz sin dependencias gráficas: lista de archivos, formato de destino
//! común, y ejecución en un hilo con avance por canal. Así se puede probar sin pantalla.
use onwc_core::{text::LineEnding, Format, Options, Registry};
use onwc_engine::{convert_file, targets, Request};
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
    Pending,
    Running,
    Done {
        output: PathBuf,
        warnings: Vec<String>,
    },
    Failed(String),
    Cancelled,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub path: PathBuf,
    pub format: Option<Format>,
    pub status: Status,
}

pub struct Model {
    pub reg: Arc<Registry>,
    pub items: Vec<Item>,
    pub target: Option<Format>,
    pub out_dir: Option<PathBuf>,
    pub overwrite: bool,
    pub from_encoding: String,
    pub to_encoding: String,
    pub eol: Option<LineEnding>,
    rx: Option<Receiver<(usize, Status)>>,
    cancel: Arc<AtomicBool>,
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
            items: Vec::new(),
            target: None,
            out_dir: None,
            overwrite: false,
            from_encoding: "utf-8".into(),
            to_encoding: "utf-8".into(),
            eol: None,
            rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_running(&self) -> bool {
        self.rx.is_some()
    }

    /// Añade archivos (sin repetir). Si no hay destino elegido o ya no es válido, elige uno razonable.
    pub fn add(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        for p in paths {
            if p.is_file() && !self.items.iter().any(|i| i.path == p) {
                let format = onwc_engine::detect(&p);
                self.items.push(Item {
                    path: p,
                    format,
                    status: Status::Pending,
                });
            }
        }
        self.fix_target();
    }

    pub fn remove(&mut self, i: usize) {
        if i < self.items.len() && !self.is_running() {
            self.items.remove(i);
            self.fix_target();
        }
    }

    pub fn clear(&mut self) {
        if !self.is_running() {
            self.items.clear();
            self.target = None;
        }
    }

    /// Destinos posibles para todos los archivos a la vez.
    pub fn common_targets(&self) -> Vec<Format> {
        let mut it = self.items.iter().map(|i| i.format);
        let Some(Some(first)) = it.next() else {
            return Vec::new();
        };
        let mut common = targets(&self.reg, first);
        for f in it {
            let Some(f) = f else { return Vec::new() };
            let t = targets(&self.reg, f);
            common.retain(|x| t.contains(x));
        }
        common
    }

    fn fix_target(&mut self) {
        let c = self.common_targets();
        if !self.target.is_some_and(|t| c.contains(&t)) {
            self.target = c.first().copied();
        }
    }

    pub fn unknown_files(&self) -> usize {
        self.items.iter().filter(|i| i.format.is_none()).count()
    }

    pub fn can_start(&self) -> bool {
        !self.is_running() && self.target.is_some() && !self.items.is_empty()
    }

    pub fn options(&self) -> Options {
        Options {
            from_encoding: self.from_encoding.clone(),
            to_encoding: self.to_encoding.clone(),
            eol: self.eol,
            sheet: None,
        }
    }

    /// Lanza la conversión de todos los archivos en un hilo; se consulta con `poll`.
    pub fn start(&mut self) {
        let Some(to) = self.target.filter(|_| self.can_start()) else {
            return;
        };
        let (tx, rx) = channel();
        let reg = Arc::clone(&self.reg);
        let opts = self.options();
        let overwrite = self.overwrite;
        let jobs: Vec<(usize, PathBuf, Option<Format>)> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, it)| (i, it.path.clone(), it.format))
            .collect();
        for it in &mut self.items {
            it.status = Status::Pending;
        }
        let out_dir = self.out_dir.clone();
        self.cancel.store(false, Ordering::Relaxed);
        let cancel = Arc::clone(&self.cancel);
        self.rx = Some(rx);
        thread::spawn(move || {
            for (i, input, from) in jobs {
                if cancel.load(Ordering::Relaxed) {
                    let _ = tx.send((i, Status::Cancelled));
                    continue;
                }
                let _ = tx.send((i, Status::Running));
                let output = out_dir.as_ref().map(|d| {
                    d.join(
                        onwc_engine::default_output(&input, to)
                            .file_name()
                            .unwrap_or_default(),
                    )
                });
                let req = Request {
                    input,
                    from,
                    to,
                    output,
                    opts: opts.clone(),
                    overwrite,
                };
                let st = match convert_file(&reg, &req) {
                    Ok(o) => Status::Done {
                        output: o.output,
                        warnings: o.warnings,
                    },
                    Err(e) => Status::Failed(e.to_string()),
                };
                if tx.send((i, st)).is_err() {
                    return;
                }
            }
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

    pub fn summary(&self) -> String {
        let done = self
            .items
            .iter()
            .filter(|i| matches!(i.status, Status::Done { .. }))
            .count();
        let failed = self
            .items
            .iter()
            .filter(|i| matches!(i.status, Status::Failed(_)))
            .count();
        let cancelled = self
            .items
            .iter()
            .filter(|i| i.status == Status::Cancelled)
            .count();
        let extra = if cancelled > 0 {
            format!(", {cancelled} cancelado(s)")
        } else {
            String::new()
        };
        match (done, failed) {
            (0, 0) if cancelled > 0 => format!("{cancelled} cancelado(s)"),
            (0, 0) => String::new(),
            (d, 0) if cancelled > 0 => format!("{d} convertido(s){extra}"),
            (d, f) if cancelled > 0 => format!("{d} convertido(s), {f} con error{extra}"),
            (d, 0) => format!("{d} convertido(s)"),
            (d, f) => format!("{d} convertido(s), {f} con error"),
        }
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

    #[test]
    fn destinos_comunes_y_conversion_en_lote() {
        let d = tmp("lote");
        fs::write(d.join("a.md"), "# Hola\n").unwrap();
        fs::write(d.join("b.html"), "<p>x</p>").unwrap();
        fs::write(d.join("c.xyz"), "?").unwrap();
        let mut m = Model::new(onwc_engine::registry());
        m.add([
            d.join("a.md"),
            d.join("b.html"),
            d.join("a.md"),
            d.join("no-existe.md"),
        ]);
        assert_eq!(m.items.len(), 2, "sin repetidos ni inexistentes");
        let c = m.common_targets();
        assert!(c.contains(&Format::Docx) && c.contains(&Format::Pdf));
        assert!(m.target.is_some());
        m.target = Some(Format::Docx);
        m.start();
        assert!(m.is_running());
        wait(&mut m);
        assert!(
            m.items
                .iter()
                .all(|i| matches!(i.status, Status::Done { .. })),
            "{:?}",
            m.items
        );
        assert!(d.join("a.docx").exists() && d.join("b.docx").exists());
        assert_eq!(m.summary(), "2 convertido(s)");
        // Segunda vez: ya existen y no se sobrescribe.
        m.start();
        wait(&mut m);
        assert!(m
            .items
            .iter()
            .all(|i| matches!(&i.status, Status::Failed(e) if e.contains("ya existe"))));
        assert_eq!(m.summary(), "0 convertido(s), 2 con error");
        // Un formato desconocido anula los destinos comunes.
        m.add([d.join("c.xyz")]);
        assert!(m.common_targets().is_empty() && m.unknown_files() == 1 && m.target.is_none());
        m.remove(2);
        assert!(m.target.is_some());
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
        m.target = Some(Format::Pdf);
        m.start();
        m.cancel();
        wait(&mut m);
        let cancelled = m
            .items
            .iter()
            .filter(|i| i.status == Status::Cancelled)
            .count();
        let done = m
            .items
            .iter()
            .filter(|i| matches!(i.status, Status::Done { .. }))
            .count();
        assert!(
            cancelled > 0 && cancelled + done == 40,
            "canceladas {cancelled}, hechas {done}"
        );
        assert!(m.summary().contains("cancelado"));
        // Se puede volver a lanzar: reinicia la bandera.
        m.overwrite = true;
        m.start();
        wait(&mut m);
        assert!(m
            .items
            .iter()
            .all(|i| matches!(i.status, Status::Done { .. })));
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn carpeta_de_salida_y_destino_que_deja_de_valer() {
        let d = tmp("salida");
        fs::write(d.join("t.csv"), "a,b\n1,2\n").unwrap();
        fs::write(d.join("n.txt"), "hola\n").unwrap();
        let mut m = Model::new(onwc_engine::registry());
        m.add([d.join("t.csv")]);
        m.target = Some(Format::Xlsx);
        m.out_dir = Some(d.join("fuera"));
        m.start();
        wait(&mut m);
        assert!(d.join("fuera/t.xlsx").exists(), "{:?}", m.items);
        // Al añadir un TXT, CSV→JSON ya no es común para ambos: el destino se corrige.
        m.target = Some(Format::Csv);
        m.add([d.join("n.txt")]);
        assert!(m.target.is_none_or(|t| m.common_targets().contains(&t)));
        fs::remove_dir_all(d).unwrap();
    }
}

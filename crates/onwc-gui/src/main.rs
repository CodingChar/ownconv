//! OwnConv: interfaz gráfica clásica y mínima. Toda la lógica vive en `model` y `files`.
mod files;
mod model;

use eframe::egui::{self, Key, Modifiers};
use files::Clip;
use model::{file_name, valid_name, Item, Model, Status, Target, Task, ARCHIVE_TARGETS, ENCODINGS};
use onwc_core::{archive::EntryKind, text::LineEnding};
use onwc_engine::archive_ops::{self, Listed};
use std::{
    path::{Path, PathBuf},
    sync::mpsc::{Receiver, TryRecvError},
    time::Duration,
};

/// Ventanas emergentes (una a la vez).
enum Dialog {
    Rename {
        path: PathBuf,
        text: String,
    },
    ConfirmDelete(Vec<PathBuf>),
    Props(PathBuf),
    /// Comprimir varios elementos en un solo archivo: nombre y formato.
    PackMany {
        paths: Vec<PathBuf>,
        name: String,
        ext: &'static str,
        error: Option<String>,
    },
    Contents(Box<Contents>),
}

/// Ventana con el contenido de un archivo comprimido, para extraer solo una parte.
struct Contents {
    archive: PathBuf,
    /// Listado que se está leyendo en otro hilo.
    rx: Option<Receiver<Result<Vec<Listed>, String>>>,
    entries: Vec<Listed>,
    checked: Vec<bool>,
    error: Option<String>,
    filter: String,
    /// Resultado de la última extracción hecha desde aquí: (correcto, texto).
    message: Option<(bool, String)>,
}

impl Contents {
    /// Ruta sin barra final, para comparar carpetas con su contenido.
    fn key(l: &Listed) -> &str {
        l.path.trim_end_matches('/')
    }

    fn is_dir(l: &Listed) -> bool {
        l.kind == EntryKind::Dir
    }

    /// Índices que cuelgan de la carpeta `i`.
    fn children(&self, i: usize) -> Vec<usize> {
        let prefix = format!("{}/", Self::key(&self.entries[i]));
        (0..self.entries.len())
            .filter(|&k| k != i && self.entries[k].path.starts_with(&prefix))
            .collect()
    }

    /// Lo que se pide al extraer: archivos marcados y carpetas marcadas que no tienen nada
    /// listado dentro (una carpeta con contenido ya va con lo que se marque de ella).
    fn picked(&self) -> Vec<String> {
        (0..self.entries.len())
            .filter(|&i| self.checked[i])
            .filter(|&i| !Self::is_dir(&self.entries[i]) || self.children(i).is_empty())
            .map(|i| Self::key(&self.entries[i]).to_string())
            .collect()
    }

    fn unsafe_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|l| l.unsafe_reason.is_some())
            .count()
    }
}

/// Lo que el usuario pidió en esta pasada; se aplica después de dibujar para no
/// modificar la lista mientras se recorre.
#[derive(Clone)]
enum Action {
    Convert(Vec<usize>),
    ConvertTo(Vec<usize>, Target),
    Open(Vec<usize>),
    RevealOriginal(Vec<usize>),
    OpenResult(Vec<usize>),
    RevealResult(Vec<usize>),
    Copy(Vec<usize>),
    Cut(Vec<usize>),
    Paste,
    CopyPath(Vec<usize>),
    Rename(usize),
    Properties(usize),
    Remove(Vec<usize>),
    Delete(Vec<usize>),
    PickFiles,
    PickFolder,
    Clear,
    /// Comprimir los elementos indicados en un solo archivo (pide nombre y formato).
    PackMany(Vec<usize>),
    /// Ver el contenido de un archivo comprimido para extraer una parte.
    Browse(usize),
}

#[derive(Default)]
struct Events {
    /// Clic en un nombre, con los modificadores del momento.
    click: Option<(usize, Modifiers)>,
    /// Casilla de una fila.
    check: Option<usize>,
    /// Formato elegido en el desplegable de una fila.
    row_target: Option<(usize, Target)>,
    /// Formato elegido para toda la selección.
    sel_target: Option<Target>,
    select_all: Option<bool>,
    action: Option<Action>,
}

struct App {
    m: Model,
    clip: Clip,
    dialog: Option<Dialog>,
    notice: String,
    show_options: bool,
    /// Último título puesto a la ventana (solo se cambia cuando varía).
    title: String,
    /// Resultado de la última tarea suelta, para «Mostrar en la carpeta».
    last_output: Option<PathBuf>,
}

impl App {
    /// `pack`: se abrió desde «Comprimir con OwnConv…»; se pregunta enseguida nombre y formato.
    fn new(cc: &eframe::CreationContext<'_>, files: Vec<PathBuf>, pack: bool) -> Self {
        let mut m = Model::new(onwc_engine::registry());
        m.add(files);
        let dialog = (pack && !m.items.is_empty()).then(|| {
            let paths: Vec<PathBuf> = m.items.iter().map(|i| i.path.clone()).collect();
            Dialog::PackMany {
                name: pack_name(&paths),
                paths,
                ext: "zip",
                error: None,
            }
        });
        // El hilo de conversión despierta la ventana cada vez que algo cambia: así el resultado
        // se ve al instante, sin esperar a que el usuario mueva el ratón.
        let ctx = cc.egui_ctx.clone();
        m.set_waker(move || ctx.request_repaint());
        Self {
            m,
            clip: Clip::new(),
            dialog,
            notice: String::new(),
            show_options: false,
            title: String::new(),
            last_output: None,
        }
    }

    fn pick_files(&mut self) {
        if let Some(f) = rfd::FileDialog::new()
            .set_title("Elegir archivos")
            .pick_files()
        {
            let n = self.m.add(f);
            self.notice = added_notice(n);
        }
    }

    fn pick_folder_to_pack(&mut self) {
        if let Some(d) = rfd::FileDialog::new()
            .set_title("Carpeta que se va a comprimir")
            .pick_folder()
        {
            let n = self.m.add([d]);
            self.notice = if n == 0 {
                "Esa carpeta ya está en la lista.".into()
            } else {
                "Carpeta añadida: elija el formato (ZIP, 7z, TAR…) y pulse Convertir.".into()
            };
        }
    }

    fn pick_dir(&mut self) {
        if let Some(d) = rfd::FileDialog::new()
            .set_title("Carpeta de salida")
            .pick_folder()
        {
            self.m.out_dir = Some(d);
        }
    }

    fn paths(&self, idx: &[usize]) -> Vec<PathBuf> {
        idx.iter()
            .filter_map(|&i| self.m.items.get(i))
            .map(|it| it.path.clone())
            .collect()
    }

    /// Resultado ya convertido de cada archivo indicado.
    fn results(&self, idx: &[usize]) -> Vec<PathBuf> {
        idx.iter()
            .filter_map(|&i| match &self.m.items.get(i)?.status {
                Status::Done { output, .. } => Some(output.clone()),
                _ => None,
            })
            .collect()
    }

    fn open_all(&mut self, paths: &[PathBuf]) {
        // Tope para no lanzar decenas de ventanas por un descuido.
        for p in paths.iter().take(8) {
            if let Err(e) = files::open(p) {
                self.notice = format!("No se pudo abrir {}: {e}", file_name(p));
                return;
            }
        }
        if paths.len() > 8 {
            self.notice = "Se abrieron solo los 8 primeros.".into();
        }
    }

    /// Muestra en el explorador cada archivo (uno solo, seleccionado) o cada carpeta distinta.
    fn reveal_all(&mut self, paths: &[PathBuf]) {
        let r = match paths {
            [one] if one.is_dir() => files::open(one),
            [one] => files::reveal(one),
            many => {
                let mut dirs: Vec<PathBuf> = Vec::new();
                for p in many {
                    let d = if p.is_dir() {
                        p.clone()
                    } else {
                        p.parent().map(Path::to_path_buf).unwrap_or_default()
                    };
                    if !dirs.contains(&d) {
                        dirs.push(d);
                    }
                }
                if dirs.len() > 6 {
                    self.notice = "Se abrieron solo las 6 primeras carpetas.".into();
                }
                dirs.iter().take(6).try_for_each(|d| files::open(d))
            }
        };
        if let Err(e) = r {
            self.notice = format!("No se pudo abrir el explorador: {e}");
        }
    }

    fn copy(&mut self, idx: &[usize]) -> bool {
        let paths = self.paths(idx);
        if paths.is_empty() {
            return false;
        }
        match self.clip.copy_files(&paths) {
            Ok(()) => {
                self.notice = format!("En el portapapeles: {}", file_count(paths.len()));
                true
            }
            Err(e) => {
                self.notice = e;
                false
            }
        }
    }

    fn apply(&mut self, a: Action) {
        match a {
            Action::Convert(idx) => {
                self.notice.clear();
                self.m.start(&idx);
            }
            Action::ConvertTo(idx, f) => {
                self.notice.clear();
                self.m.set_target(&idx, f);
                self.m.start(&idx);
            }
            Action::Open(idx) => {
                let p = self.paths(&idx);
                self.open_all(&p);
            }
            Action::RevealOriginal(idx) => {
                let p = self.paths(&idx);
                self.reveal_all(&p);
            }
            Action::OpenResult(idx) => {
                let p = self.results(&idx);
                if p.is_empty() {
                    self.notice = "Todavía no hay resultado: convierta el archivo primero.".into();
                } else {
                    self.open_all(&p);
                }
            }
            Action::RevealResult(idx) => {
                // Con resultado: el archivo; sin él: la carpeta donde se guardará.
                let p: Vec<PathBuf> = idx
                    .iter()
                    .filter_map(|&i| match &self.m.items.get(i)?.status {
                        Status::Done { output, .. } => Some(output.clone()),
                        _ => self.m.output_dir(i),
                    })
                    .collect();
                self.reveal_all(&p);
            }
            Action::Copy(idx) => {
                self.copy(&idx);
            }
            Action::Cut(idx) => {
                if self.m.is_running() {
                    self.notice = "Espere a que termine la conversión.".into();
                } else if self.copy(&idx) {
                    // Cortar saca el archivo de la bandeja y lo deja en el portapapeles;
                    // el archivo del disco no se mueve ni se borra.
                    self.m.remove_many(&idx);
                    self.notice = format!(
                        "En el portapapeles: {}. Se conservan los originales en disco.",
                        file_count(idx.len())
                    );
                }
            }
            Action::Paste => match self.clip.paste_files() {
                Ok(p) if p.is_empty() => {
                    self.notice = "No hay archivos en el portapapeles.".into();
                }
                Ok(p) => {
                    let n = self.m.add(p);
                    self.notice = if n == 0 {
                        "Esos archivos ya estaban en la lista (o no son archivos).".into()
                    } else {
                        added_notice(n)
                    };
                }
                Err(e) => self.notice = e,
            },
            Action::CopyPath(idx) => {
                let text = self
                    .paths(&idx)
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n");
                self.notice = match self.clip.copy_text(&text) {
                    Ok(()) => "Ruta copiada al portapapeles.".into(),
                    Err(e) => e,
                };
            }
            Action::Rename(i) => {
                if let Some(it) = self.m.items.get(i) {
                    self.dialog = Some(Dialog::Rename {
                        path: it.path.clone(),
                        text: file_name(&it.path),
                    });
                }
            }
            Action::Properties(i) => {
                if let Some(it) = self.m.items.get(i) {
                    self.dialog = Some(Dialog::Props(it.path.clone()));
                }
            }
            Action::Remove(idx) => self.m.remove_many(&idx),
            Action::Delete(idx) => {
                let p = self.paths(&idx);
                if !p.is_empty() {
                    self.dialog = Some(Dialog::ConfirmDelete(p));
                }
            }
            Action::PickFiles => self.pick_files(),
            Action::PickFolder => self.pick_folder_to_pack(),
            Action::Clear => {
                self.m.clear();
                self.notice.clear();
            }
            Action::PackMany(idx) => {
                let paths = self.paths(&idx);
                if !paths.is_empty() {
                    self.dialog = Some(Dialog::PackMany {
                        name: pack_name(&paths),
                        paths,
                        ext: "zip",
                        error: None,
                    });
                }
            }
            Action::Browse(i) => {
                if let Some(it) = self.m.items.get(i) {
                    let archive = it.path.clone();
                    self.dialog = Some(Dialog::Contents(Box::new(Contents {
                        rx: Some(self.m.list_contents(&archive)),
                        archive,
                        entries: Vec::new(),
                        checked: Vec::new(),
                        error: None,
                        filter: String::new(),
                        message: None,
                    })));
                }
            }
        }
    }

    fn pack_dialog(
        &mut self,
        ctx: &egui::Context,
        paths: Vec<PathBuf>,
        mut name: String,
        mut ext: &'static str,
        mut error: Option<String>,
    ) -> Option<Dialog> {
        let (mut ok, mut cancel) = (false, false);
        let dir = self.m.dest_dir_for(&paths[0]);
        egui::Window::new("Comprimir en un archivo")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.;
                ui.label(match paths.len() {
                    1 => "Se guardará en un archivo comprimido:".to_string(),
                    n => format!("Los {n} elementos irán juntos en un solo archivo comprimido:"),
                });
                for p in paths.iter().take(4) {
                    ui.weak(file_name(p));
                }
                if paths.len() > 4 {
                    ui.weak(format!("… y {} más", paths.len() - 4));
                }
                ui.add_space(4.);
                let field = ui.make_persistent_id("onwc-comprimir-nombre");
                if ui.memory(|m| m.has_focus(field))
                    && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
                {
                    ok = true;
                }
                egui::Grid::new("comprimir")
                    .spacing([10., 8.])
                    .show(ui, |ui| {
                        ui.label("Nombre");
                        ui.horizontal(|ui| {
                            let r = ui.add(
                                egui::TextEdit::singleline(&mut name)
                                    .id(field)
                                    .desired_width(230.0),
                            );
                            if !r.has_focus() && !ui.input(|i| i.pointer.any_down()) && !ok {
                                r.request_focus();
                            }
                            egui::ComboBox::from_id_salt("comprimir-formato")
                                .width(90.)
                                .selected_text(format!(".{ext}"))
                                .show_ui(ui, |ui| {
                                    for (e, label) in ARCHIVE_TARGETS {
                                        ui.selectable_value(&mut ext, *e, *label);
                                    }
                                });
                        });
                        ui.end_row();
                        ui.label("Carpeta");
                        let d = dir.display().to_string();
                        ui.add(egui::Label::new(egui::RichText::new(&d).weak()).truncate())
                            .on_hover_text(&d);
                        ui.end_row();
                    });
                if !self.m.archive_password.is_empty() {
                    if matches!(ext, "zip" | "7z") {
                        ui.weak("Se cifrará con la contraseña de Opciones.");
                    } else {
                        ui.colored_label(
                            ink(ui, AMBER),
                            "La contraseña de Opciones solo sirve para ZIP y 7z.",
                        );
                    }
                }
                if let Some(e) = &error {
                    ui.colored_label(ink(ui, RED), e);
                }
                ui.add_space(4.);
                ui.horizontal(|ui| {
                    if ui.add(primary("Comprimir")).clicked() {
                        ok = true;
                    }
                    if ui.button("Cancelar").clicked() {
                        cancel = true;
                    }
                });
                if ui.input(|i| i.key_pressed(Key::Escape)) {
                    cancel = true;
                }
            });
        if cancel {
            return None;
        }
        if ok {
            match valid_name(&name) {
                Ok(n) => {
                    // Si se escribió la extensión, no se repite.
                    let base = n.strip_suffix(&format!(".{ext}")).unwrap_or(n);
                    let output = dir.join(format!("{base}.{ext}"));
                    if paths.iter().any(|p| output.starts_with(p) || *p == output) {
                        error = Some(
                            "El archivo comprimido no puede quedar dentro de lo que se comprime."
                                .into(),
                        );
                    } else {
                        self.notice.clear();
                        self.m.start_task(Task::PackMany {
                            inputs: paths,
                            output,
                        });
                        return None;
                    }
                }
                Err(e) => error = Some(e),
            }
        }
        Some(Dialog::PackMany {
            paths,
            name,
            ext,
            error,
        })
    }

    fn contents_dialog(&mut self, ctx: &egui::Context, mut c: Box<Contents>) -> Option<Dialog> {
        if let Some(rx) = &c.rx {
            match rx.try_recv() {
                Ok(Ok(v)) => {
                    c.checked = vec![false; v.len()];
                    c.entries = v;
                    c.rx = None;
                }
                Ok(Err(e)) => {
                    c.error = Some(e);
                    c.rx = None;
                }
                Err(TryRecvError::Empty) => ctx.request_repaint_after(Duration::from_millis(100)),
                Err(TryRecvError::Disconnected) => {
                    c.error = Some("No se pudo leer el archivo.".into());
                    c.rx = None;
                }
            }
        }
        let mut open = true;
        let mut task = None;
        let busy = self.m.is_running();
        let dir = self.m.dest_dir_for(&c.archive);
        let folder = dir.join(
            archive_ops::default_extract_dest(&c.archive)
                .file_name()
                .unwrap_or_default(),
        );
        let bad = c.unsafe_count();
        // Tamaño fijo según la ventana principal: no crece al aparecer un mensaje y cabe
        // también con la ventana al mínimo.
        let area = ctx.content_rect();
        let size = egui::vec2(
            (area.width() - 48.).clamp(380., 600.),
            (area.height() - 70.).clamp(220., 430.),
        );
        egui::Window::new(format!("Contenido de {}", file_name(&c.archive)))
            .id(egui::Id::unique("onwc-contenido"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .fixed_size(size)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.spacing_mut().interact_size.y = 22.;
                if c.rx.is_some() {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui.label("Leyendo el contenido…");
                    });
                    return;
                }
                if let Some(e) = &c.error {
                    ui.colored_label(ink(ui, RED), format!("No se pudo leer el contenido: {e}"));
                    return;
                }
                if bad > 0 {
                    ui.colored_label(
                        ink(ui, RED),
                        "Este archivo trae rutas peligrosas (en rojo). Por seguridad no se extrae nada de él.",
                    );
                }
                let files = c.entries.iter().filter(|l| !Contents::is_dir(l)).count();
                let total: u64 = c.entries.iter().filter_map(|l| l.size).sum();
                let picked = c.picked();
                ui.horizontal(|ui| {
                    let n_checked = c.checked.iter().filter(|x| **x).count();
                    let mut all = !c.entries.is_empty() && n_checked == c.entries.len();
                    let partial = n_checked > 0 && !all;
                    let label = if picked.is_empty() {
                        format!("{} · {}", file_count(files), format_size(total))
                    } else {
                        format!("{} de {} elegidos", picked.len(), file_count(files))
                    };
                    if ui
                        .add_enabled(
                            bad == 0,
                            egui::Checkbox::new(&mut all, label)
                                .indeterminate(partial),
                        )
                        .changed()
                    {
                        c.checked.iter_mut().for_each(|x| *x = all);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut c.filter)
                                .hint_text("Buscar")
                                .desired_width(170.),
                        );
                    });
                });
                ui.separator();
                let needle = c.filter.to_lowercase();
                let rows: Vec<usize> = (0..c.entries.len())
                    .filter(|&i| needle.is_empty() || c.entries[i].path.to_lowercase().contains(&needle))
                    .collect();
                let mut toggled = None;
                let row_h = ui.spacing().interact_size.y;
                if rows.is_empty() {
                    ui.weak(if needle.is_empty() {
                        "El archivo está vacío.".to_string()
                    } else {
                        format!("Nada coincide con «{}».", c.filter.trim())
                    });
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .max_height((ui.available_height() - 96.).max(60.))
                    .show_rows(ui, row_h, rows.len(), |ui, range| {
                        for &i in &rows[range] {
                            let l = &c.entries[i];
                            let key = Contents::key(l);
                            let depth = key.matches('/').count();
                            let base = key.rsplit('/').next().unwrap_or(key);
                            ui.horizontal(|ui| {
                                let mut on = c.checked[i];
                                if ui
                                    .add_enabled(l.unsafe_reason.is_none() && bad == 0, egui::Checkbox::without_text(&mut on))
                                    .changed()
                                {
                                    toggled = Some((i, on));
                                }
                                // Con búsqueda se ve la ruta entera; sin ella, el árbol sangrado.
                                let shown = if needle.is_empty() {
                                    ui.add_space(depth as f32 * 14.);
                                    base.to_string()
                                } else {
                                    key.to_string()
                                };
                                let text = if Contents::is_dir(l) {
                                    egui::RichText::new(format!("{shown}/")).strong()
                                } else {
                                    egui::RichText::new(shown)
                                };
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let loose = l.kind == EntryKind::File && l.unsafe_reason.is_none() && bad == 0;
                                    if loose
                                        && ui
                                            .add_enabled(!busy, egui::Button::new("Extraer").small())
                                            .on_hover_text(format!("Guardar solo este archivo en {}", dir.display()))
                                            .clicked()
                                    {
                                        task = Some(Task::ExtractFile {
                                            archive: c.archive.clone(),
                                            entry: key.to_string(),
                                            dest: dir.join(base),
                                        });
                                    }
                                    if let Some(sz) = l.size.filter(|_| !Contents::is_dir(l)) {
                                        ui.weak(format_size(sz));
                                    }
                                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                        let r = match &l.unsafe_reason {
                                            Some(why) => ui
                                                .add(egui::Label::new(text.color(ink(ui, RED))).truncate())
                                                .on_hover_text(why),
                                            None => ui.add(egui::Label::new(text).truncate()).on_hover_text(&l.path),
                                        };
                                        let _ = r;
                                    });
                                });
                            });
                        }
                    });
                if let Some((i, on)) = toggled {
                    c.checked[i] = on;
                    if Contents::is_dir(&c.entries[i]) {
                        for k in c.children(i) {
                            c.checked[k] = on;
                        }
                    }
                }
                ui.separator();
                let shown = folder.display().to_string();
                ui.add(egui::Label::new(egui::RichText::new(format!("Se extrae en {shown}")).weak()).truncate())
                    .on_hover_text(&shown);
                // La línea del resultado siempre ocupa su sitio, aunque esté vacía.
                let (good, m) = c.message.clone().unwrap_or((true, String::new()));
                let color = if good { GREEN } else { RED };
                ui.add(egui::Label::new(egui::RichText::new(&m).color(ink(ui, color))).truncate())
                    .on_hover_text(&m);
                ui.horizontal(|ui| {
                    if let Some(doing) = self.m.task_running() {
                        ui.add(egui::Spinner::new());
                        ui.label(doing);
                        if ui.button("Cancelar").clicked() {
                            self.m.cancel();
                        }
                        return;
                    }
                    let n = c.picked().len();
                    if ui
                        .add_enabled(!busy && bad == 0 && n > 0, primary(format!("Extraer elegidos ({n})")))
                        .clicked()
                    {
                        task = Some(Task::ExtractSome {
                            archive: c.archive.clone(),
                            only: c.picked(),
                            dest: folder.clone(),
                        });
                    }
                    if ui
                        .add_enabled(!busy && bad == 0, egui::Button::new("Extraer todo"))
                        .clicked()
                    {
                        task = Some(Task::ExtractSome {
                            archive: c.archive.clone(),
                            only: Vec::new(),
                            dest: folder.clone(),
                        });
                    }
                });
            });
        if let Some(t) = task {
            c.message = None;
            self.m.start_task(t);
        }
        if ctx.input(|i| i.key_pressed(Key::Escape)) && !ctx.egui_wants_keyboard_input() {
            open = false;
        }
        open.then_some(Dialog::Contents(c))
    }

    fn index_of(&self, p: &Path) -> Option<usize> {
        self.m.items.iter().position(|i| i.path == p)
    }

    fn show_dialog(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialog.take() else { return };
        self.dialog = match d {
            Dialog::Rename { path, mut text } => {
                let (mut ok, mut cancel) = (false, false);
                egui::Window::new("Renombrar archivo")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "Carpeta: {}",
                            path.parent().unwrap_or(&path).display()
                        ));
                        let field = ui.make_persistent_id("onwc-renombrar");
                        // Enter se lee antes del campo, mientras aún tiene el foco: el campo lo cede al pulsarlo.
                        if ui.memory(|m| m.has_focus(field))
                            && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter))
                        {
                            ok = true;
                        }
                        let r = ui.add(
                            egui::TextEdit::singleline(&mut text)
                                .id(field)
                                .desired_width(320.0),
                        );
                        // El foco no siempre llega en el primer fotograma: se insiste hasta que lo tenga,
                        // salvo que el usuario esté pulsando otra cosa con el ratón.
                        if !r.has_focus() && !ui.input(|i| i.pointer.any_down()) {
                            r.request_focus();
                        }
                        // El portapapeles del sistema lo gestiona la aplicación, no el campo de texto.
                        if r.has_focus() {
                            let (paste, copy) = ui.input(|i| {
                                (
                                    i.modifiers.command && i.key_pressed(Key::V),
                                    i.modifiers.command && i.key_pressed(Key::C),
                                )
                            });
                            if paste {
                                if let Some(t) = self.clip.text() {
                                    text.push_str(t.lines().next().unwrap_or(""));
                                }
                            }
                            if copy {
                                let _ = self.clip.copy_text(&text);
                            }
                        }
                        if ui.input(|i| i.key_pressed(Key::Escape)) {
                            cancel = true;
                        }
                        ui.horizontal(|ui| {
                            if ui.button("Aceptar").clicked() {
                                ok = true;
                            }
                            if ui.button("Cancelar").clicked() {
                                cancel = true;
                            }
                        });
                    });
                if ok {
                    match self.index_of(&path) {
                        Some(i) => match self.m.rename(i, &text) {
                            Ok(new) => {
                                self.notice = format!("Renombrado a {}.", file_name(&new));
                                None
                            }
                            Err(e) => {
                                self.notice = e;
                                Some(Dialog::Rename { path, text })
                            }
                        },
                        None => None,
                    }
                } else if cancel {
                    None
                } else {
                    Some(Dialog::Rename { path, text })
                }
            }
            Dialog::ConfirmDelete(paths) => {
                let (mut yes, mut no) = (false, false);
                egui::Window::new("Eliminar del disco")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "¿Eliminar {} archivo(s) del disco? Esta acción no se puede deshacer.",
                            paths.len()
                        ));
                        for p in paths.iter().take(5) {
                            ui.weak(p.display().to_string());
                        }
                        if paths.len() > 5 {
                            ui.weak(format!("… y {} más", paths.len() - 5));
                        }
                        ui.horizontal(|ui| {
                            if ui
                                .button(
                                    egui::RichText::new("Eliminar")
                                        .color(egui::Color32::from_rgb(190, 50, 50)),
                                )
                                .clicked()
                            {
                                yes = true;
                            }
                            if ui.button("Cancelar").clicked() {
                                no = true;
                            }
                        });
                        if ui.input(|i| i.key_pressed(Key::Escape)) {
                            no = true;
                        }
                    });
                if yes {
                    let idx: Vec<usize> = paths.iter().filter_map(|p| self.index_of(p)).collect();
                    let (n, errs) = self.m.delete_files(&idx);
                    self.notice = if errs.is_empty() {
                        format!("{n} archivo(s) eliminado(s) del disco.")
                    } else {
                        format!("{n} eliminado(s). Errores: {}", errs.join("; "))
                    };
                    None
                } else if no {
                    None
                } else {
                    Some(Dialog::ConfirmDelete(paths))
                }
            }
            Dialog::Props(path) => {
                let mut open = true;
                let i = self.index_of(&path);
                egui::Window::new("Propiedades")
                    .collapsible(false)
                    .resizable(false)
                    .open(&mut open)
                    .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                    .show(ctx, |ui| {
                        let size = std::fs::metadata(&path)
                            .map_or("no disponible".to_string(), |m| format_size(m.len()));
                        egui::Grid::new("props").num_columns(2).show(ui, |ui| {
                            ui.label("Nombre:");
                            ui.label(file_name(&path));
                            ui.end_row();
                            ui.label("Carpeta:");
                            ui.label(path.parent().unwrap_or(&path).display().to_string());
                            ui.end_row();
                            ui.label("Tamaño:");
                            ui.label(size);
                            ui.end_row();
                            if let Some(it) = i.and_then(|i| self.m.items.get(i)) {
                                ui.label("Formato:");
                                ui.label(it.type_name());
                                ui.end_row();
                                ui.label("Destino:");
                                ui.label(it.target.map_or("—", |f| f.name()));
                                ui.end_row();
                                if let Status::Done { output, .. } = &it.status {
                                    ui.label("Resultado:");
                                    ui.label(output.display().to_string());
                                    ui.end_row();
                                }
                            }
                        });
                    });
                if ctx.input(|i| i.key_pressed(Key::Escape)) {
                    open = false;
                }
                open.then_some(Dialog::Props(path))
            }
            Dialog::PackMany {
                paths,
                name,
                ext,
                error,
            } => self.pack_dialog(ctx, paths, name, ext, error),
            Dialog::Contents(c) => self.contents_dialog(ctx, c),
        };
    }

    /// Atajos de teclado de la lista. Solo cuando ningún campo de texto tiene el foco.
    fn shortcuts(&mut self, ctx: &egui::Context) -> Option<Action> {
        if self.show_options || self.dialog.is_some() || ctx.egui_wants_keyboard_input() {
            return None;
        }
        let sel = self.m.selected_indices();
        let (copy, cut, paste, del) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::COMMAND, Key::C),
                i.consume_key(Modifiers::COMMAND, Key::X),
                i.consume_key(Modifiers::COMMAND, Key::V),
                i.consume_key(Modifiers::NONE, Key::Delete),
            )
        });
        if copy && !sel.is_empty() {
            Some(Action::Copy(sel))
        } else if cut && !sel.is_empty() {
            Some(Action::Cut(sel))
        } else if paste {
            Some(Action::Paste)
        } else if del && !sel.is_empty() {
            Some(Action::Remove(sel))
        } else {
            None
        }
    }

    /// Menú del clic derecho; `idx` son los archivos a los que se aplica.
    fn context_menu(&self, ui: &mut egui::Ui, idx: &[usize]) -> Option<Action> {
        let busy = self.m.is_running();
        // Mantener las acciones accesibles incluso con la ventana al tamaño mínimo.
        ui.spacing_mut().interact_size.y = 18.;
        ui.spacing_mut().item_spacing.y = 2.;
        let n = idx.len();
        let many = n > 1;
        let mut act = None;
        let common = self.m.common_targets(idx);
        let any_result = idx
            .iter()
            .any(|&i| matches!(self.m.items[i].status, Status::Done { .. }));
        let plural = |one: &str, more: &str| {
            if many {
                more.to_string()
            } else {
                one.to_string()
            }
        };

        ui.add_enabled_ui(!busy && self.m.can_start(idx), |ui| {
            if ui
                .button(plural(
                    "Convertir este archivo",
                    &format!("Convertir {n} archivos"),
                ))
                .clicked()
            {
                act = Some(Action::Convert(idx.to_vec()));
            }
        });
        ui.add_enabled_ui(!busy && !common.is_empty(), |ui| {
            ui.menu_button("Convertir a…", |ui| {
                if let Some(t) = target_list(ui, &common, None) {
                    act = Some(Action::ConvertTo(idx.to_vec(), t));
                }
            });
        });
        ui.add_enabled_ui(!busy, |ui| {
            if ui
                .button(plural("Comprimir…", "Comprimir juntos…"))
                .on_hover_text("Crear un archivo comprimido con el nombre y el formato que elija")
                .clicked()
            {
                act = Some(Action::PackMany(idx.to_vec()));
            }
            if !many && self.m.browsable(idx[0]) && ui.button("Ver contenido…").clicked() {
                act = Some(Action::Browse(idx[0]));
            }
        });
        ui.separator();
        if ui.button("Abrir").clicked() {
            act = Some(Action::Open(idx.to_vec()));
        }
        if ui.button("Abrir carpeta del original").clicked() {
            act = Some(Action::RevealOriginal(idx.to_vec()));
        }
        ui.add_enabled_ui(any_result, |ui| {
            if ui.button("Abrir resultado").clicked() {
                act = Some(Action::OpenResult(idx.to_vec()));
            }
        });
        if ui
            .button("Abrir carpeta del resultado")
            .on_hover_text("Donde se guardó la copia convertida (o donde se guardará)")
            .clicked()
        {
            act = Some(Action::RevealResult(idx.to_vec()));
        }
        ui.separator();
        if ui
            .add(egui::Button::new("Copiar").shortcut_text("Ctrl+C"))
            .clicked()
        {
            act = Some(Action::Copy(idx.to_vec()));
        }
        ui.add_enabled_ui(!busy, |ui| {
            if ui
                .add(egui::Button::new("Cortar").shortcut_text("Ctrl+X"))
                .clicked()
            {
                act = Some(Action::Cut(idx.to_vec()));
            }
        });
        if ui
            .add(egui::Button::new("Pegar").shortcut_text("Ctrl+V"))
            .clicked()
        {
            act = Some(Action::Paste);
        }
        if ui.button(plural("Copiar ruta", "Copiar rutas")).clicked() {
            act = Some(Action::CopyPath(idx.to_vec()));
        }
        ui.separator();
        ui.add_enabled_ui(!busy && !many, |ui| {
            if ui.button("Renombrar…").clicked() {
                act = Some(Action::Rename(idx[0]));
            }
        });
        ui.add_enabled_ui(!many, |ui| {
            if ui.button("Propiedades").clicked() {
                act = Some(Action::Properties(idx[0]));
            }
        });
        ui.separator();
        ui.add_enabled_ui(!busy, |ui| {
            if ui
                .add(egui::Button::new("Quitar de la lista").shortcut_text("Supr"))
                .clicked()
            {
                act = Some(Action::Remove(idx.to_vec()));
            }
            if ui
                .button(
                    egui::RichText::new("Eliminar del disco…")
                        .color(egui::Color32::from_rgb(190, 50, 50)),
                )
                .clicked()
            {
                act = Some(Action::Delete(idx.to_vec()));
            }
        });
        if act.is_some() {
            ui.close();
        }
        act
    }

    fn empty(&self, ui: &mut egui::Ui, ev: &mut Events) {
        let hover = ui.input(|i| !i.raw.hovered_files.is_empty());
        let rect = ui.max_rect().shrink(12.0);
        let edge = if hover {
            BLUE
        } else {
            ui.visuals().widgets.noninteractive.bg_stroke.color
        };
        ui.painter().rect_stroke(
            rect,
            10.0,
            egui::Stroke::new(1.5, edge),
            egui::StrokeKind::Inside,
        );
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() * 0.5 - 105.0).max(16.0));
            let (r, _) = ui.allocate_exact_size(egui::vec2(72.0, 64.0), egui::Sense::hover());
            let pt = |x, y| r.left_top() + egui::vec2(x, y);
            let stroke = egui::Stroke::new(3.0, BLUE);
            ui.painter().line(
                vec![pt(7., 39.), pt(7., 54.), pt(65., 54.), pt(65., 39.)],
                stroke,
            );
            ui.painter()
                .line_segment([pt(36., 5.), pt(36., 40.)], stroke);
            ui.painter()
                .line(vec![pt(22., 26.), pt(36., 40.), pt(50., 26.)], stroke);
            ui.add_space(8.0);
            ui.label(
                egui::RichText::new(if hover {
                    "Suelte para añadir"
                } else {
                    "Arrastre archivos o carpetas aquí"
                })
                .size(21.)
                .strong(),
            );
            ui.label("Elija el formato de salida para cada archivo o para toda la selección.");
            ui.add_space(18.);
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() / 2. - 168.).max(0.));
                if ui.add(primary("Añadir archivos…")).clicked() {
                    ev.action = Some(Action::PickFiles);
                }
                if ui
                    .button("Añadir carpeta…")
                    .on_hover_text("Comprimir una carpeta")
                    .clicked()
                {
                    ev.action = Some(Action::PickFolder);
                }
                if ui.button("Pegar").on_hover_text("Ctrl+V").clicked() {
                    ev.action = Some(Action::Paste);
                }
            });
            if !self.notice.is_empty() {
                ui.label(&self.notice);
            }
        });
    }

    fn feedback(&mut self, ui: &mut egui::Ui, ev: &mut Events) {
        let idle = self.m.without_target();
        if idle > 0 {
            ui.label(if idle == 1 {
                "Se omite 1 archivo sin formato elegido: puede comprimirlo desde su fila.".to_string()
            } else {
                format!("Se omiten {idle} archivos sin formato elegido: puede comprimirlos desde su fila.")
            });
        }
        if !self.notice.is_empty() {
            ui.horizontal(|ui| {
                if ui.small_button("Cerrar").clicked() {
                    self.notice.clear();
                    self.last_output = None;
                }
                if let Some(p) = self.last_output.clone() {
                    if ui
                        .small_button("Mostrar")
                        .on_hover_text(p.display().to_string())
                        .clicked()
                    {
                        self.reveal_all(&[p]);
                    }
                }
                ui.add(egui::Label::new(&self.notice).truncate())
                    .on_hover_text(&self.notice);
            });
        }
        if self.m.is_running() {
            return;
        }
        if let Some(p) = self.m.progress() {
            let color = if p.failed > 0 {
                RED
            } else if p.warned + p.cancelled > 0 {
                AMBER
            } else {
                GREEN
            };
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ink(ui, color), self.m.summary());
                if p.failed > 0 && ui.button("Reintentar fallidos").clicked() {
                    ev.action = Some(Action::Convert(self.m.failed_indices()));
                }
                if ui.small_button("Ocultar").clicked() {
                    self.m.dismiss_summary();
                }
            });
        }
    }

    fn options_dialog(&mut self, ctx: &egui::Context) {
        let modal = egui::Modal::new(egui::Id::unique("opciones")).show(ctx, |ui| {
            ui.set_width(410.);
            ui.spacing_mut().item_spacing.y = 8.;
            ui.heading("Opciones de conversión");
            ui.separator();
            ui.checkbox(&mut self.m.overwrite, "Reemplazar archivos existentes");
            ui.strong("Archivos comprimidos");
            ui.add(egui::TextEdit::singleline(&mut self.m.archive_password)
                .hint_text("Contraseña opcional")
                .password(true)
                .desired_width(f32::INFINITY));
            ui.label("Se usa para abrir archivos protegidos y cifrar nuevos ZIP y 7z. No se guarda en disco.");
            ui.separator();
            ui.strong("Codificación de texto");
            egui::Grid::new("texto").spacing([16., 8.]).show(ui, |ui| {
                for (label, encoding) in [
                    ("Entrada", &mut self.m.from_encoding),
                    ("Salida", &mut self.m.to_encoding),
                ] {
                    ui.label(label);
                    egui::ComboBox::from_id_salt(label)
                        .width(180.)
                        .selected_text(encoding.as_str())
                        .show_ui(ui, |ui| {
                            for e in ENCODINGS {
                                ui.selectable_value(encoding, e.to_string(), *e);
                            }
                        });
                    ui.end_row();
                }
                ui.label("Saltos de línea");
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.m.eol, None, "Conservar");
                    ui.selectable_value(&mut self.m.eol, Some(LineEnding::Lf), "LF (Linux)");
                    ui.selectable_value(&mut self.m.eol, Some(LineEnding::Crlf), "CRLF (Windows)");
                });
                ui.end_row();
            });
            ui.separator();
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(primary("Listo")).clicked() {
                    ui.close();
                }
            });
        });
        if modal.should_close() {
            self.show_options = false;
        }
    }

    fn row(&self, ui: &mut egui::Ui, i: usize, ev: &mut Events) {
        let it = &self.m.items[i];
        let busy = self.m.is_running();
        let tint = row_tint(&it.status);
        let fill = if it.selected {
            ui.visuals().selection.bg_fill.gamma_multiply(0.35)
        } else {
            tint.map_or(egui::Color32::TRANSPARENT, |c| c.gamma_multiply(0.14))
        };
        let mut menu_targets: Vec<egui::Response> = Vec::new();
        let framed = egui::Frame::new()
            .fill(fill)
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(8, 7))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.horizontal(|ui| {
                    let mut checked = it.selected;
                    if ui.checkbox(&mut checked, "").changed() {
                        ev.check = Some(i);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.menu_button("…", |ui| {
                            let idx = if it.selected {
                                self.m.selected_indices()
                            } else {
                                vec![i]
                            };
                            if let Some(a) = self.context_menu(ui, &idx) {
                                ev.action = Some(a);
                            }
                        })
                        .response
                        .on_hover_text("Más acciones");
                        let mut t = it.target;
                        ui.add_enabled_ui(!busy && !it.avail.is_empty(), |ui| {
                            egui::ComboBox::from_id_salt(("destino", i))
                                .width(108.0)
                                .selected_text(t.map_or("Elegir…", |t| t.name()))
                                .height(360.)
                                .show_ui(ui, |ui| {
                                    if let Some(f) = target_list(ui, &it.avail, t) {
                                        t = Some(f);
                                    }
                                });
                        });
                        if t != it.target {
                            if let Some(f) = t {
                                ev.row_target = Some((i, f));
                            }
                        }
                        let (arrow, _) =
                            ui.allocate_exact_size(egui::vec2(15., 12.), egui::Sense::hover());
                        let start = arrow.left_center();
                        let tip = arrow.right_center();
                        let pen = egui::Stroke::new(1.5, ink(ui, BLUE));
                        ui.painter().line_segment([start, tip], pen);
                        for y in [-4., 4.] {
                            ui.painter()
                                .line_segment([tip, tip + egui::vec2(-4., y)], pen);
                        }
                        ui.label(it.type_name());
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let r = ui
                                .add(
                                    egui::Label::new(
                                        egui::RichText::new(file_name(&it.path)).strong().size(15.),
                                    )
                                    .truncate()
                                    .sense(egui::Sense::click()),
                                )
                                .on_hover_text(it.path.display().to_string());
                            if r.clicked() {
                                ev.click = Some((i, ui.input(|i| i.modifiers)));
                            }
                            // Doble clic en un archivo comprimido: ver qué hay dentro.
                            if r.double_clicked() && !busy && self.m.browsable(i) {
                                ev.action = Some(Action::Browse(i));
                            }
                            menu_targets.push(r);
                        });
                    });
                });
                if let Some(v) = status_view(it) {
                    ui.spacing_mut().interact_size.y = 19.;
                    let click_row = |r: &egui::Response, ui: &egui::Ui, ev: &mut Events| {
                        if r.clicked() {
                            ev.click = Some((i, ui.input(|i| i.modifiers)));
                        }
                    };
                    ui.horizontal(|ui| {
                        ui.add_space(28.0);
                        if v.spinner {
                            ui.add(egui::Spinner::new().size(12.0));
                        }
                        let r = ui.add(
                            egui::Label::new(egui::RichText::new(&v.text).color(ink(ui, v.color)))
                                .wrap()
                                .sense(egui::Sense::click()),
                        );
                        click_row(&r, ui, ev);
                        menu_targets.push(r);
                    });
                    for d in &v.details {
                        ui.horizontal(|ui| {
                            ui.add_space(28.0);
                            let r = ui.add(
                                egui::Label::new(d.as_str())
                                    .wrap()
                                    .sense(egui::Sense::click()),
                            );
                            click_row(&r, ui, ev);
                            menu_targets.push(r);
                        });
                    }
                }
            });
        // Franja de color a la izquierda: se ve el resultado de un vistazo, también con la fila marcada.
        if let Some(c) = tint {
            let r = framed.response.rect;
            ui.painter().rect_filled(
                egui::Rect::from_min_max(r.min, egui::pos2(r.min.x + 3.0, r.max.y)),
                1.5,
                c,
            );
        }
        for r in menu_targets {
            // El clic derecho sobre un archivo que no está seleccionado lo selecciona primero.
            if r.secondary_clicked() && !it.selected {
                ev.click = Some((i, Modifiers::NONE));
            }
            r.context_menu(|ui| {
                let idx = if it.selected {
                    self.m.selected_indices()
                } else {
                    vec![i]
                };
                if let Some(a) = self.context_menu(ui, &idx) {
                    ev.action = Some(a);
                }
            });
        }
    }
}

/// Lista de destinos para un menú, con los de compresión agrupados aparte. Devuelve el elegido.
fn target_list(ui: &mut egui::Ui, targets: &[Target], current: Option<Target>) -> Option<Target> {
    let mixed = targets.iter().any(|t| !t.compresses());
    let mut picked = None;
    let mut grouped = false;
    for &t in targets {
        if t.compresses() && mixed && !grouped {
            ui.separator();
            ui.weak("Comprimir como");
            grouped = true;
        }
        if ui.selectable_label(current == Some(t), t.name()).clicked() {
            picked = Some(t);
        }
    }
    picked
}

/// Nombre propuesto al comprimir varios elementos juntos.
fn pack_name(paths: &[PathBuf]) -> String {
    match paths {
        [one] if one.is_dir() => file_name(one),
        [one] => one
            .file_stem()
            .map_or_else(|| file_name(one), |s| s.to_string_lossy().into_owned()),
        many => {
            let parent = many[0].parent();
            if many.iter().all(|p| p.parent() == parent) {
                parent
                    .map(file_name)
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| "archivos".into())
            } else {
                "archivos".into()
            }
        }
    }
}

fn file_count(n: usize) -> String {
    if n == 1 {
        "1 archivo".into()
    } else {
        format!("{n} archivos")
    }
}

fn added_notice(n: usize) -> String {
    match n {
        0 => "No se añadieron archivos nuevos.".into(),
        1 => "Se añadió un archivo.".into(),
        _ => format!("Se añadieron {n} archivos."),
    }
}

fn primary(text: impl Into<String>) -> egui::Button<'static> {
    egui::Button::new(
        egui::RichText::new(text.into())
            .color(egui::Color32::WHITE)
            .strong(),
    )
    .min_size(egui::vec2(142., 34.))
    .fill(BLUE.gamma_multiply(0.82))
}

fn ink(ui: &egui::Ui, color: egui::Color32) -> egui::Color32 {
    if ui.visuals().dark_mode {
        color.lerp_to_gamma(egui::Color32::WHITE, 0.38)
    } else {
        color.gamma_multiply(0.78)
    }
}

fn format_size(n: u64) -> String {
    const U: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < U.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[u])
    }
}

const GREEN: egui::Color32 = egui::Color32::from_rgb(40, 140, 60);
const AMBER: egui::Color32 = egui::Color32::from_rgb(190, 125, 0);
const RED: egui::Color32 = egui::Color32::from_rgb(200, 55, 55);
const BLUE: egui::Color32 = egui::Color32::from_rgb(70, 130, 210);

/// Lo que se dice de un archivo según lo último que pasó con él.
struct StatusView {
    color: egui::Color32,
    /// Línea principal.
    text: String,
    /// Líneas de detalle (avisos o sugerencias), más tenues.
    details: Vec<String>,
    spinner: bool,
}

fn status_view(it: &Item) -> Option<StatusView> {
    let target = it.target;
    let to = target.map_or("?", |t| t.name());
    let plain = |color, text: String| StatusView {
        color,
        text,
        details: Vec::new(),
        spinner: false,
    };
    let working = match target {
        Some(Target::Extract) => "Extrayendo…".to_string(),
        Some(Target::Archive(_)) => format!("Comprimiendo a {to}…"),
        _ => format!("Convirtiendo a {to}…"),
    };
    let done = |output: &Path, extra: &str| match target {
        Some(Target::Extract) => format!("Extraído{extra}: {}", file_name(output)),
        Some(Target::Archive(_)) => format!("Creado {to}{extra}: {}", file_name(output)),
        _ => format!("Convertido a {to}{extra}: {}", file_name(output)),
    };
    Some(match &it.status {
        Status::Pending => return None,
        Status::Queued => plain(egui::Color32::GRAY, "En cola…".into()),
        Status::Running => StatusView {
            spinner: true,
            ..plain(BLUE, working)
        },
        Status::Done { output, warnings } if warnings.is_empty() => plain(GREEN, done(output, "")),
        Status::Done { output, warnings } => StatusView {
            details: warnings
                .iter()
                .take(3)
                // La fuente por defecto no tiene la flecha: se dice con una palabra.
                .map(|w| w.replace(" → ", " a "))
                .collect(),
            ..plain(AMBER, done(output, " con avisos"))
        },
        Status::Cancelled => plain(egui::Color32::GRAY, "Cancelado".into()),
        Status::Failed(f) => {
            let intento = if it.tries > 1 {
                format!(" (intento {})", it.tries)
            } else {
                String::new()
            };
            let what = match target {
                Some(Target::Extract) => "extraer".to_string(),
                Some(Target::Archive(_)) => format!("comprimir a {to}"),
                _ => format!("convertir a {to}"),
            };
            StatusView {
                details: f.hint.iter().cloned().collect(),
                ..plain(RED, format!("No se pudo {what}{intento}: {}", f.message))
            }
        }
    })
}

fn row_tint(s: &Status) -> Option<egui::Color32> {
    match s {
        Status::Done { warnings, .. } if warnings.is_empty() => Some(GREEN),
        Status::Done { .. } => Some(AMBER),
        Status::Failed(_) => Some(RED),
        Status::Running => Some(BLUE),
        _ => None,
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // El avance de la conversión se recoge aquí, antes de dibujar, y se vuelve a pedir un
        // fotograma mientras haya trabajo: sin eso la ventana no se actualiza hasta el siguiente evento.
        if self.m.poll() || self.m.is_running() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if let Some(done) = self.m.task_done.take() {
            let msg = done.message();
            self.last_output = done.result.as_ref().ok().map(|(p, ..)| p.clone());
            if let Some(Dialog::Contents(c)) = &mut self.dialog {
                c.message = Some((done.result.is_ok(), msg.clone()));
            }
            self.notice = msg;
        }
        // En una lista de archivos el texto no se selecciona: Mayús + clic es para elegir filas.
        ui.style_mut().interaction.selectable_labels = false;
        let dropped: Vec<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() && !self.show_options && self.dialog.is_none() {
            let n = self.m.add(dropped);
            self.notice = added_notice(n);
        }
        let busy = self.m.is_running();
        let mut ev = Events::default();
        if let Some(a) = self.shortcuts(&ctx) {
            ev.action = Some(a);
        }
        if !ctx.egui_wants_keyboard_input()
            && self.dialog.is_none()
            && !self.show_options
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A))
        {
            ev.select_all = Some(true);
        }

        let sel = self.m.selected_indices();
        let all = self.m.all_indices();

        ui.spacing_mut().interact_size.y = 28.0;
        if !all.is_empty() {
            egui::Panel::bottom("controles").show(ui, |ui| {
                ui.add_space(6.0);
                self.feedback(ui, &mut ev);
                ui.horizontal(|ui| {
                    ui.strong("Guardar en");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            if ui.button("Cambiar…").clicked() {
                                self.pick_dir();
                            }
                            if self.m.out_dir.is_some()
                                && ui
                                    .button("Restablecer")
                                    .on_hover_text("Guardar junto a cada original")
                                    .clicked()
                            {
                                self.m.out_dir = None;
                            }
                        });
                        let path = self.m.out_dir.as_ref().map_or_else(
                            || "Junto a cada original".to_string(),
                            |p| p.display().to_string(),
                        );
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            ui.add(egui::Label::new(&path).truncate())
                                .on_hover_text(&path);
                        });
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let options = if self.m.overwrite {
                        "Opciones · Reemplazar activo"
                    } else {
                        "Opciones…"
                    };
                    if ui.add_enabled(!busy, egui::Button::new(options)).clicked() {
                        self.show_options = true;
                    }
                    if sel.len() > 1
                        && ui
                            .add_enabled(!busy, egui::Button::new("Comprimir juntos…"))
                            .on_hover_text(format!(
                                "Crear un solo archivo comprimido con los {} seleccionados",
                                sel.len()
                            ))
                            .clicked()
                    {
                        ev.action = Some(Action::PackMany(sel.clone()));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(doing) = self.m.task_running() {
                            if ui.button("Cancelar").clicked() {
                                self.m.cancel();
                            }
                            ui.label(doing);
                            ui.add(egui::Spinner::new());
                            return;
                        }
                        if busy {
                            if ui.button("Cancelar").clicked() {
                                self.m.cancel();
                            }
                            if let Some(p) = self.m.progress() {
                                ui.add(
                                    egui::ProgressBar::new(
                                        p.finished as f32 / p.total.max(1) as f32,
                                    )
                                    .text(format!("{} de {} completados", p.finished, p.total)),
                                );
                            }
                            return;
                        }
                        let selected = !sel.is_empty() && sel.len() < all.len();
                        let scope = if selected { &sel } else { &all };
                        let count = self.m.convertible(scope);
                        let verb = if scope
                            .iter()
                            .all(|&i| self.m.items[i].target == Some(Target::Extract))
                        {
                            "Extraer"
                        } else if scope
                            .iter()
                            .all(|&i| matches!(self.m.items[i].target, Some(Target::Archive(_))))
                        {
                            "Comprimir"
                        } else {
                            "Convertir"
                        };
                        let label = if selected {
                            format!("{verb} selección ({count})")
                        } else if all.len() == 1 {
                            verb.to_string()
                        } else {
                            format!("{verb} todo ({count})")
                        };
                        if ui
                            .add_enabled(self.m.can_start(scope), primary(label))
                            .clicked()
                        {
                            ev.action = Some(Action::Convert(scope.clone()));
                        }
                        if selected
                            && ui
                                .add_enabled(
                                    self.m.can_start(&all),
                                    egui::Button::new("Convertir todo"),
                                )
                                .clicked()
                        {
                            ev.action = Some(Action::Convert(all.clone()));
                        }
                    });
                });
                ui.add_space(7.0);
            });
        }
        egui::CentralPanel::default().show(ui, |ui| {
            if all.is_empty() {
                self.empty(ui, &mut ev);
                return;
            }
            ui.horizontal(|ui| {
                if ui.available_width() > 570. {
                    ui.heading("Archivos");
                    ui.add_space(10.);
                }
                ui.add_enabled_ui(!busy, |ui| {
                    if ui.button("+  Añadir archivos…").clicked() {
                        ev.action = Some(Action::PickFiles);
                    }
                    if ui
                        .button("Añadir carpeta…")
                        .on_hover_text("Comprimir una carpeta")
                        .clicked()
                    {
                        ev.action = Some(Action::PickFolder);
                    }
                    if ui.button("Pegar").on_hover_text("Ctrl+V").clicked() {
                        ev.action = Some(Action::Paste);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button("Vaciar lista")
                            .on_hover_text("Conserva los archivos en disco")
                            .clicked()
                        {
                            ev.action = Some(Action::Clear);
                        }
                    });
                });
            });
            ui.add_space(7.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui.add_space(13.0);
                let mut checked = self.m.all_selected();
                let label = if sel.is_empty() {
                    format!("Seleccionar todo ({})", all.len())
                } else {
                    format!("{} de {} en selección", sel.len(), all.len())
                };
                let partial = !checked && !sel.is_empty();
                if ui
                    .add(egui::Checkbox::new(&mut checked, label).indeterminate(partial))
                    .changed()
                {
                    ev.select_all = Some(checked);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.add_space(45.0);
                    if sel.is_empty() || busy {
                        ui.strong("Formato de salida");
                        return;
                    }
                    let common = self.m.common_targets(&sel);
                    if common.is_empty() {
                        ui.weak("Sin formato común");
                        return;
                    }
                    let shared = self.m.shared_target(&sel);
                    egui::ComboBox::from_id_salt("destino-seleccion")
                        .width(108.0)
                        .selected_text(shared.map_or("Varios", Target::name))
                        .height(360.)
                        .show_ui(ui, |ui| {
                            if let Some(t) = target_list(ui, &common, shared) {
                                ev.sel_target = Some(t);
                            }
                        });
                    ui.label("Aplicar a selección");
                });
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for i in 0..self.m.items.len() {
                        self.row(ui, i, &mut ev);
                    }
                });
        });
        if self.show_options {
            self.options_dialog(&ctx);
        }

        // ---- se aplican los cambios pedidos
        if let Some((i, mods)) = ev.click {
            if mods.shift {
                self.m.select_range(i);
            } else if mods.command {
                self.m.toggle(i);
            } else {
                self.m.select_only(i);
            }
        }
        if let Some(i) = ev.check {
            self.m.toggle(i);
        }
        if let Some((i, f)) = ev.row_target {
            self.m.set_target(&[i], f);
        }
        if let Some(f) = ev.sel_target {
            let sel = self.m.selected_indices();
            self.m.set_target(&sel, f);
        }
        match ev.select_all {
            Some(true) => self.m.select_all(),
            Some(false) => self.m.select_none(),
            None => {}
        }
        let changed = ev.action.is_some()
            || ev.click.is_some()
            || ev.check.is_some()
            || ev.row_target.is_some()
            || ev.sel_target.is_some()
            || ev.select_all.is_some();
        // Título de la ventana (también se ve en la barra de tareas): resume el estado.
        let title = match self.m.progress() {
            _ if self.m.task_running().is_some() => {
                format!("OwnConv — {}", self.m.task_running().unwrap_or_default())
            }
            Some(p) if busy => format!(
                "OwnConv — convirtiendo {} de {}",
                (p.finished + 1).min(p.total),
                p.total
            ),
            Some(p) if p.failed > 0 => format!("OwnConv — {} con error", p.failed),
            Some(p) if p.finished > 0 && p.cancelled == 0 => {
                format!("OwnConv — {}", self.m.summary())
            }
            _ => "OwnConv".to_string(),
        };
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
        let notice_before = self.notice.clone();
        if let Some(a) = ev.action {
            self.apply(a);
        }
        let had_dialog = self.dialog.is_some();
        self.show_dialog(&ctx);
        // Los cambios de estado se aplican al final del fotograma, cuando ya se dibujó:
        // hace falta otro para que se vean sin esperar al siguiente evento.
        if changed || had_dialog != self.dialog.is_some() || self.notice != notice_before {
            ctx.request_repaint();
        }
    }
}

fn main() -> eframe::Result {
    let mut args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let pack = args
        .first()
        .is_some_and(|a| a.as_os_str() == onwc_engine::shell::PACK_FLAG);
    if pack {
        args.remove(0);
    }
    let files = args;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([800.0, 540.0])
            .with_min_inner_size([560.0, 360.0])
            .with_title("OwnConv")
            .with_app_id("onwc"),
        // Ctrl+C/X/V los gestiona la aplicación: con archivos en el portapapeles egui no
        // enviaría ningún evento de pegado (solo lo hace si hay texto).
        clipboard_shortcuts: false,
        ..Default::default()
    };
    eframe::run_native(
        "OwnConv",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, files, pack)))),
    )
}

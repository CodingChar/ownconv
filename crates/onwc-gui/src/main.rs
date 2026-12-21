//! OwnConv: interfaz gráfica clásica y mínima. Toda la lógica vive en `model` y `files`.
mod files;
mod model;

use eframe::egui::{self, Key, Modifiers};
use files::Clip;
use model::{file_name, Item, Model, Status, Target, ENCODINGS};
use onwc_core::text::LineEnding;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

/// Ventanas emergentes (una a la vez).
enum Dialog {
    Rename { path: PathBuf, text: String },
    ConfirmDelete(Vec<PathBuf>),
    Props(PathBuf),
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
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, files: Vec<PathBuf>) -> Self {
        let mut m = Model::new(onwc_engine::registry());
        m.add(files);
        // El hilo de conversión despierta la ventana cada vez que algo cambia: así el resultado
        // se ve al instante, sin esperar a que el usuario mueva el ratón.
        let ctx = cc.egui_ctx.clone();
        m.set_waker(move || ctx.request_repaint());
        Self {
            m,
            clip: Clip::new(),
            dialog: None,
            notice: String::new(),
            show_options: false,
            title: String::new(),
        }
    }

    fn pick_files(&mut self) {
        if let Some(f) = rfd::FileDialog::new()
            .set_title("Elegir archivos")
            .pick_files()
        {
            let n = self.m.add(f);
            self.notice = format!("Añadidos {n} archivo(s).");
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
                self.notice = format!("{} archivo(s) copiado(s) al portapapeles.", paths.len());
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
                        "{} archivo(s) cortado(s) de la lista y copiado(s) al portapapeles (siguen en su carpeta).",
                        idx.len()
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
                        format!("Pegados {n} archivo(s).")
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
            Action::Clear => self.m.clear(),
        }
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
        };
    }

    /// Atajos de teclado de la lista. Solo cuando ningún campo de texto tiene el foco.
    fn shortcuts(&mut self, ctx: &egui::Context) -> Option<Action> {
        if self.dialog.is_some() || ctx.egui_wants_keyboard_input() {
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
                for t in &common {
                    if ui.button(t.name()).clicked() {
                        act = Some(Action::ConvertTo(idx.to_vec(), *t));
                    }
                }
            });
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
            .inner_margin(egui::Margin::symmetric(4, 3))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.horizontal(|ui| {
                    let mut checked = it.selected;
                    if ui.checkbox(&mut checked, "").changed() {
                        ev.check = Some(i);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let mut t = it.target;
                        ui.add_enabled_ui(!busy && !it.avail.is_empty(), |ui| {
                            egui::ComboBox::from_id_salt(("destino", i))
                                .width(80.0)
                                .selected_text(t.map_or("—", |t| t.name()))
                                .show_ui(ui, |ui| {
                                    for f in &it.avail {
                                        ui.selectable_value(&mut t, Some(*f), f.name());
                                    }
                                });
                        });
                        if t != it.target {
                            if let Some(f) = t {
                                ev.row_target = Some((i, f));
                            }
                        }
                        ui.weak("a");
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let r = ui
                                .add(
                                    egui::Label::new(file_name(&it.path))
                                        .truncate()
                                        .sense(egui::Sense::click()),
                                )
                                .on_hover_text(it.path.display().to_string());
                            if r.clicked() {
                                ev.click = Some((i, ui.input(|i| i.modifiers)));
                            }
                            menu_targets.push(r);
                            ui.weak(format!("({})", it.type_name()));
                        });
                    });
                });
                if let Some(v) = status_view(it) {
                    let click_row = |r: &egui::Response, ui: &egui::Ui, ev: &mut Events| {
                        if r.clicked() {
                            ev.click = Some((i, ui.input(|i| i.modifiers)));
                        }
                    };
                    ui.horizontal(|ui| {
                        ui.add_space(26.0);
                        if v.spinner {
                            ui.add(egui::Spinner::new().size(12.0));
                        }
                        let r = ui.add(
                            egui::Label::new(egui::RichText::new(&v.text).color(v.color).small())
                                .wrap()
                                .sense(egui::Sense::click()),
                        );
                        click_row(&r, ui, ev);
                        menu_targets.push(r);
                    });
                    for d in &v.details {
                        ui.horizontal(|ui| {
                            ui.add_space(26.0);
                            let r = ui.add(
                                egui::Label::new(
                                    egui::RichText::new(d)
                                        .color(v.color.gamma_multiply(0.85))
                                        .small(),
                                )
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
        // En una lista de archivos el texto no se selecciona: Mayús + clic es para elegir filas.
        ui.style_mut().interaction.selectable_labels = false;
        let dropped: Vec<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            let n = self.m.add(dropped);
            self.notice = format!("Añadidos {n} archivo(s).");
        }
        let busy = self.m.is_running();
        let mut ev = Events::default();
        if let Some(a) = self.shortcuts(&ctx) {
            ev.action = Some(a);
        }
        if !ctx.egui_wants_keyboard_input()
            && self.dialog.is_none()
            && ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::A))
        {
            ev.select_all = Some(true);
        }

        let sel = self.m.selected_indices();
        let all = self.m.all_indices();

        egui::Panel::bottom("controles").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Formato de la selección:");
                let common = self.m.common_targets(&sel);
                let shared = self.m.shared_target(&sel);
                let current = match (sel.is_empty(), shared) {
                    (true, _) => "—".to_string(),
                    (_, Some(t)) => t.name().to_string(),
                    _ => "(varios)".to_string(),
                };
                ui.add_enabled_ui(!busy && !common.is_empty(), |ui| {
                    egui::ComboBox::from_id_salt("destino-seleccion")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for t in &common {
                                if ui.selectable_label(shared == Some(*t), t.name()).clicked() {
                                    ev.sel_target = Some(*t);
                                }
                            }
                        });
                })
                .response
                .on_hover_text("Cambia el formato de todos los archivos marcados");
                ui.toggle_value(&mut self.show_options, "Opciones");
            });
            ui.horizontal(|ui| {
                let size = egui::vec2(150.0, 26.0);
                if busy {
                    if ui
                        .add(egui::Button::new("Cancelar").min_size(size))
                        .clicked()
                    {
                        self.m.cancel();
                    }
                } else {
                    if ui
                        .add_enabled(
                            self.m.can_start(&sel),
                            egui::Button::new(format!("Convertir selección ({})", sel.len()))
                                .min_size(size),
                        )
                        .clicked()
                    {
                        ev.action = Some(Action::Convert(sel.clone()));
                    }
                    if ui
                        .add_enabled(
                            self.m.can_start(&all),
                            egui::Button::new(format!("Convertir todo ({})", all.len()))
                                .min_size(size),
                        )
                        .clicked()
                    {
                        ev.action = Some(Action::Convert(all.clone()));
                    }
                }
            });
            if self.show_options {
                ui.separator();
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Carpeta de salida:");
                        let t = self
                            .m
                            .out_dir
                            .as_ref()
                            .map_or("junto al original".to_string(), |d| d.display().to_string());
                        ui.label(t);
                        if ui.button("Elegir…").clicked() {
                            self.pick_dir();
                        }
                        if self.m.out_dir.is_some() && ui.button("Quitar").clicked() {
                            self.m.out_dir = None;
                        }
                    });
                    ui.checkbox(&mut self.m.overwrite, "Reemplazar archivos existentes");
                    ui.horizontal(|ui| {
                        ui.label("Contraseña de archivos:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.m.archive_password)
                                .password(true)
                                .desired_width(160.0),
                        )
                        .on_hover_text(
                            "Sirve para abrir archivos comprimidos protegidos y para cifrar los ZIP y 7z que se creen. No se guarda.",
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label("Codificación de texto, entrada:");
                        egui::ComboBox::from_id_salt("cod-in")
                            .selected_text(self.m.from_encoding.clone())
                            .show_ui(ui, |ui| {
                                for e in ENCODINGS {
                                    ui.selectable_value(
                                        &mut self.m.from_encoding,
                                        e.to_string(),
                                        *e,
                                    );
                                }
                            });
                        ui.label("salida:");
                        egui::ComboBox::from_id_salt("cod-out")
                            .selected_text(self.m.to_encoding.clone())
                            .show_ui(ui, |ui| {
                                for e in ENCODINGS {
                                    ui.selectable_value(&mut self.m.to_encoding, e.to_string(), *e);
                                }
                            });
                    });
                    ui.horizontal(|ui| {
                        ui.label("Saltos de línea:");
                        ui.selectable_value(&mut self.m.eol, None, "conservar");
                        ui.selectable_value(&mut self.m.eol, Some(LineEnding::Lf), "LF (Linux)");
                        ui.selectable_value(
                            &mut self.m.eol,
                            Some(LineEnding::Crlf),
                            "CRLF (Windows)",
                        );
                    });
                });
            }
            let unknown = self.m.unknown_files();
            if unknown > 0 {
                ui.colored_label(
                    egui::Color32::from_rgb(190, 50, 50),
                    format!("{unknown} archivo(s) de formato desconocido: se omiten al convertir."),
                );
            }
            if let Some(p) = self.m.progress() {
                if busy {
                    let frac = p.finished as f32 / p.total.max(1) as f32;
                    let actual = (p.finished + 1).min(p.total);
                    ui.add(
                        egui::ProgressBar::new(frac)
                            .animate(true)
                            .text(format!("Convirtiendo {actual} de {}…", p.total)),
                    );
                } else if p.finished > 0 {
                    // Resultado de la última tanda, con el color de lo que pasó.
                    let (color, titulo) = if p.failed == 0 && p.cancelled == 0 && p.warned == 0 {
                        (GREEN, "Listo")
                    } else if p.ok + p.warned == 0 && p.failed > 0 {
                        (RED, "No se pudo convertir")
                    } else if p.failed > 0 {
                        (RED, "Terminó con errores")
                    } else if p.cancelled > 0 {
                        (egui::Color32::GRAY, "Cancelado")
                    } else {
                        (AMBER, "Listo, con avisos")
                    };
                    let mut dismiss = false;
                    egui::Frame::new()
                        .fill(color.gamma_multiply(0.16))
                        .stroke(egui::Stroke::new(1.0, color))
                        .corner_radius(4)
                        .inner_margin(egui::Margin::symmetric(8, 5))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("{titulo}: {}", self.m.summary()))
                                        .color(color)
                                        .strong(),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        dismiss = ui
                                            .small_button("Ocultar")
                                            .on_hover_text("Oculta este resumen; el estado de cada archivo se conserva")
                                            .clicked();
                                    },
                                );
                            });
                            if p.failed > 0 {
                                ui.label(
                                    egui::RichText::new("El detalle de cada error está en rojo bajo el archivo.")
                                        .small()
                                        .weak(),
                                );
                            }
                        });
                    if dismiss {
                        self.m.dismiss_summary();
                    }
                }
            }
            if !self.notice.is_empty() {
                ui.label(egui::RichText::new(&self.notice).weak());
            }
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Añadir archivos…"))
                    .clicked()
                {
                    ev.action = Some(Action::PickFiles);
                }
                if ui
                    .add_enabled(!busy, egui::Button::new("Comprimir carpeta…"))
                    .on_hover_text("Añade una carpeta para comprimirla a ZIP, 7z o TAR")
                    .clicked()
                {
                    ev.action = Some(Action::PickFolder);
                }
                if ui
                    .add(egui::Button::new("Pegar"))
                    .on_hover_text("Añade los archivos copiados en el explorador (Ctrl+V)")
                    .clicked()
                {
                    ev.action = Some(Action::Paste);
                }
                if ui
                    .add_enabled(
                        !busy && !self.m.items.is_empty(),
                        egui::Button::new("Vaciar"),
                    )
                    .clicked()
                {
                    ev.action = Some(Action::Clear);
                }
                if !self.m.items.is_empty() {
                    let mut all_sel = self.m.all_selected();
                    if ui.checkbox(&mut all_sel, "Seleccionar todo").changed() {
                        ev.select_all = Some(all_sel);
                    }
                }
            });
            ui.separator();
            if self.m.items.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        egui::RichText::new(
                            "Arrastre aquí los archivos,\nuse «Añadir archivos…» o «Pegar»",
                        )
                        .size(18.0)
                        .weak(),
                    );
                });
                return;
            }
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for i in 0..self.m.items.len() {
                        self.row(ui, i, &mut ev);
                    }
                });
        });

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
            Some(p) if busy => format!(
                "OwnConv — convirtiendo {} de {}",
                (p.finished + 1).min(p.total),
                p.total
            ),
            Some(p) if p.failed > 0 => format!("OwnConv — {} con error", p.failed),
            Some(p) if p.finished > 0 && p.cancelled == 0 => {
                format!("OwnConv — {} convertido(s)", p.ok + p.warned)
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
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([640.0, 440.0])
            .with_min_inner_size([480.0, 300.0])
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
        Box::new(|cc| Ok(Box::new(App::new(cc, files)))),
    )
}

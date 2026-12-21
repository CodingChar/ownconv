//! OwnConv: interfaz gráfica clásica y mínima. Toda la lógica vive en `model`.
mod model;

use eframe::egui;
use model::{file_name, Model, Status, ENCODINGS};
use onwc_core::text::LineEnding;
use std::{path::PathBuf, time::Duration};

struct App {
    m: Model,
    show_options: bool,
}

impl App {
    fn new(files: Vec<PathBuf>) -> Self {
        let mut m = Model::new(onwc_engine::registry());
        m.add(files);
        Self {
            m,
            show_options: false,
        }
    }

    fn pick_files(&mut self) {
        if let Some(f) = rfd::FileDialog::new()
            .set_title("Elegir archivos")
            .pick_files()
        {
            self.m.add(f);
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
}

fn status_text(s: &Status) -> (String, egui::Color32) {
    match s {
        Status::Pending => ("".into(), egui::Color32::GRAY),
        Status::Running => ("convirtiendo…".into(), egui::Color32::GRAY),
        Status::Done { output, warnings } if warnings.is_empty() => (
            format!("✔ {}", file_name(output)),
            egui::Color32::from_rgb(40, 140, 60),
        ),
        Status::Done { output, .. } => (
            format!("✔ {} (con avisos)", file_name(output)),
            egui::Color32::from_rgb(180, 120, 0),
        ),
        Status::Cancelled => ("cancelado".into(), egui::Color32::GRAY),
        Status::Failed(e) => (format!("✘ {e}"), egui::Color32::from_rgb(190, 50, 50)),
    }
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.m.poll() || self.m.is_running() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let dropped: Vec<PathBuf> = ui.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.m.add(dropped);
        }
        let busy = self.m.is_running();

        egui::Panel::bottom("controles").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Convertir a:");
                let targets = self.m.common_targets();
                let current = self
                    .m
                    .target
                    .map_or("—".to_string(), |t| t.name().to_string());
                ui.add_enabled_ui(!busy && !targets.is_empty(), |ui| {
                    egui::ComboBox::from_id_salt("destino")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for t in &targets {
                                ui.selectable_value(&mut self.m.target, Some(*t), t.name());
                            }
                        });
                });
                ui.toggle_value(&mut self.show_options, "Opciones");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let size = egui::vec2(110.0, 26.0);
                    if busy {
                        if ui
                            .add(egui::Button::new("Cancelar").min_size(size))
                            .clicked()
                        {
                            self.m.cancel();
                        }
                    } else if ui
                        .add_enabled(
                            self.m.can_start(),
                            egui::Button::new("Convertir").min_size(size),
                        )
                        .clicked()
                    {
                        self.m.start();
                    }
                });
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
            let summary = self.m.summary();
            if !summary.is_empty() {
                ui.label(summary);
            }
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(!busy, egui::Button::new("Añadir archivos…"))
                    .clicked()
                {
                    self.pick_files();
                }
                if ui
                    .add_enabled(
                        !busy && !self.m.items.is_empty(),
                        egui::Button::new("Vaciar"),
                    )
                    .clicked()
                {
                    self.m.clear();
                }
            });
            ui.separator();
            if self.m.items.is_empty() {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        egui::RichText::new("Arrastre aquí los archivos\no use «Añadir archivos…»")
                            .size(18.0)
                            .weak(),
                    );
                });
                return;
            }
            let mut remove = None;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (i, it) in self.m.items.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(!busy, egui::Button::new("✕").small().frame(false))
                                .on_hover_text("Quitar de la lista")
                                .clicked()
                            {
                                remove = Some(i);
                            }
                            let fmt = it.format.map_or("formato desconocido", |f| f.name());
                            ui.label(file_name(&it.path))
                                .on_hover_text(it.path.display().to_string());
                            ui.weak(format!("({fmt})"));
                            let (text, color) = status_text(&it.status);
                            if !text.is_empty() {
                                let r = ui.colored_label(color, text);
                                if let Status::Done { warnings, .. } = &it.status {
                                    if !warnings.is_empty() {
                                        r.on_hover_text(warnings.join("\n"));
                                    }
                                }
                            }
                        });
                    }
                });
            if let Some(i) = remove {
                self.m.remove(i);
            }
            if self.m.unknown_files() > 0 {
                ui.colored_label(
                    egui::Color32::from_rgb(190, 50, 50),
                    "Hay archivos de formato desconocido: quítelos para poder convertir.",
                );
            } else if self.m.target.is_none() {
                ui.colored_label(
                    egui::Color32::from_rgb(190, 50, 50),
                    "No hay un formato de destino común para estos archivos.",
                );
            }
        });
    }
}

fn main() -> eframe::Result {
    let files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([560.0, 380.0])
            .with_min_inner_size([420.0, 260.0])
            .with_title("OwnConv")
            .with_app_id("onwc"),
        ..Default::default()
    };
    eframe::run_native(
        "OwnConv",
        options,
        Box::new(|_cc| Ok(Box::new(App::new(files)))),
    )
}

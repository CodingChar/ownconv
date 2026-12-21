use crate::text;

/// Opciones de una conversión. Cada códec usa las que le conciernen.
#[derive(Debug, Clone)]
pub struct Options {
    pub from_encoding: String,
    pub to_encoding: String,
    /// `None` conserva los saltos de línea tal como salen del códec.
    pub eol: Option<text::LineEnding>,
    /// Hoja de cálculo a exportar (nombre o número desde 1). Por defecto, la primera.
    pub sheet: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            from_encoding: "utf-8".into(),
            to_encoding: "utf-8".into(),
            eol: None,
            sheet: None,
        }
    }
}

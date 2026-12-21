use crate::{error::*, format::Format, text};
use std::collections::BTreeMap;

/// Tipo y rango de una opción declarada por un códec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKind {
    /// Uno de varios valores de texto.
    Choice(&'static [&'static str]),
    /// Entero dentro de un rango (ambos extremos incluidos).
    Int { min: i64, max: i64 },
    /// «sí» / «no» (también `true`/`false`, `1`/`0`).
    Bool,
    /// Texto libre.
    Text,
}

/// Una opción que un conversor, capa o contenedor declara. La CLI y la interfaz gráfica
/// leen esta única definición, de modo que nunca se desincronizan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionSpec {
    /// Clave con prefijo de familia, p. ej. `image.jpeg_quality`.
    pub key: &'static str,
    /// Etiqueta para mostrar al usuario, en español.
    pub label: &'static str,
    pub kind: OptionKind,
    /// Valor por defecto, escrito como lo escribiría el usuario.
    pub default: &'static str,
}

impl OptionSpec {
    /// Comprueba que `value` es válido para esta opción.
    pub fn validate(&self, value: &str) -> Result<()> {
        let bad = |why: String| Error::Invalid(format!("opción «{}»: {why}", self.key));
        match self.kind {
            OptionKind::Choice(list) => {
                if list.iter().any(|c| c.eq_ignore_ascii_case(value)) {
                    Ok(())
                } else {
                    Err(bad(format!(
                        "«{value}» no es válido; use uno de: {}",
                        list.join(", ")
                    )))
                }
            }
            OptionKind::Int { min, max } => match value.trim().parse::<i64>() {
                Ok(n) if (min..=max).contains(&n) => Ok(()),
                Ok(n) => Err(bad(format!("{n} está fuera del rango {min} a {max}"))),
                Err(_) => Err(bad(format!("«{value}» no es un número entero"))),
            },
            OptionKind::Bool => parse_bool(value)
                .map(|_| ())
                .ok_or_else(|| bad(format!("«{value}» no es sí/no"))),
            OptionKind::Text => Ok(()),
        }
    }
}

fn parse_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "si" | "sí" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

// ---- CSV y TSV: opciones comunes a todos los códecs que leen o escriben tablas.

/// Separador de columnas al leer un CSV (un TSV siempre usa tabulador).
pub const OPT_CSV_INPUT_DELIMITER: OptionSpec = OptionSpec {
    key: "csv.input_delimiter",
    label: "Separador de columnas del CSV de entrada",
    kind: OptionKind::Choice(&[",", ";", "tab", "|"]),
    default: ",",
};
/// Separador de columnas al escribir un CSV (un TSV siempre usa tabulador).
pub const OPT_CSV_DELIMITER: OptionSpec = OptionSpec {
    key: "csv.delimiter",
    label: "Separador de columnas del CSV de salida",
    kind: OptionKind::Choice(&[",", ";", "tab", "|"]),
    default: ",",
};
/// Marca de orden de bytes UTF-8 al principio: Excel la necesita para abrir bien acentos y eñes.
pub const OPT_CSV_BOM: OptionSpec = OptionSpec {
    key: "csv.bom",
    label: "Añadir marca UTF-8 (BOM) para Excel",
    kind: OptionKind::Bool,
    default: "no",
};

/// Opciones de tabla que concierne a una conversión según sus formatos de entrada y salida.
pub fn csv_options(from: Format, to: Format) -> &'static [OptionSpec] {
    const IN: OptionSpec = OPT_CSV_INPUT_DELIMITER;
    const OUT: OptionSpec = OPT_CSV_DELIMITER;
    const BOM: OptionSpec = OPT_CSV_BOM;
    match (from == Format::Csv, to == Format::Csv, to == Format::Tsv) {
        (true, true, _) => &[IN, OUT, BOM],
        (true, false, true) => &[IN, BOM],
        (true, false, false) => &[IN],
        (false, true, _) => &[OUT, BOM],
        (false, false, true) => &[BOM],
        (false, false, false) => &[],
    }
}

fn delimiter_byte(value: &str) -> u8 {
    match value.trim().to_ascii_lowercase().as_str() {
        ";" => b';',
        "tab" | "\\t" => b'\t',
        "|" => b'|',
        _ => b',',
    }
}

/// Opciones de una conversión. Cada códec usa las que le conciernen.
#[derive(Debug, Clone)]
pub struct Options {
    pub from_encoding: String,
    pub to_encoding: String,
    /// `None` conserva los saltos de línea tal como salen del códec.
    pub eol: Option<text::LineEnding>,
    /// Hoja de cálculo a exportar (nombre o número desde 1). Por defecto, la primera.
    pub sheet: Option<String>,
    /// Opciones declaradas (`OptionSpec`), por clave. Se validan con `Route::check_options`.
    pub values: BTreeMap<String, String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            from_encoding: "utf-8".into(),
            to_encoding: "utf-8".into(),
            eol: None,
            sheet: None,
            values: BTreeMap::new(),
        }
    }
}

impl Options {
    /// Fija una opción declarada (sin validarla: eso lo hace `Route::check_options`).
    pub fn set(&mut self, key: &str, value: &str) -> &mut Self {
        self.values.insert(key.to_string(), value.to_string());
        self
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Entero de la opción `key`, o `default` si no está fijada o no es un número.
    pub fn int(&self, key: &str, default: i64) -> i64 {
        self.get(key)
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(default)
    }

    pub fn bool(&self, key: &str, default: bool) -> bool {
        self.get(key).and_then(parse_bool).unwrap_or(default)
    }

    pub fn text<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.get(key).unwrap_or(default)
    }

    /// Separador al leer una tabla en el formato `f`.
    pub fn read_delimiter(&self, f: Format) -> u8 {
        match f {
            Format::Tsv => b'\t',
            _ => delimiter_byte(self.text(OPT_CSV_INPUT_DELIMITER.key, ",")),
        }
    }

    /// Separador al escribir una tabla en el formato `f`.
    pub fn write_delimiter(&self, f: Format) -> u8 {
        match f {
            Format::Tsv => b'\t',
            _ => delimiter_byte(self.text(OPT_CSV_DELIMITER.key, ",")),
        }
    }

    /// Si hay que empezar la salida CSV/TSV con la marca UTF-8.
    pub fn write_bom(&self, f: Format) -> bool {
        matches!(f, Format::Csv | Format::Tsv) && self.bool(OPT_CSV_BOM.key, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const Q: OptionSpec = OptionSpec {
        key: "image.jpeg_quality",
        label: "Calidad JPEG",
        kind: OptionKind::Int { min: 1, max: 100 },
        default: "92",
    };
    const P: OptionSpec = OptionSpec {
        key: "pdf.page",
        label: "Página",
        kind: OptionKind::Choice(&["A4", "Letter"]),
        default: "A4",
    };

    #[test]
    fn valida_enteros_listas_y_booleanos() {
        assert!(Q.validate("50").is_ok());
        assert!(Q.validate("0").unwrap_err().to_string().contains("rango"));
        assert!(Q.validate("101").is_err());
        assert!(Q
            .validate("alto")
            .unwrap_err()
            .to_string()
            .contains("entero"));
        assert!(P.validate("letter").is_ok());
        let e = P.validate("A0").unwrap_err().to_string();
        assert!(e.contains("A4, Letter"), "{e}");
        let b = OptionSpec {
            kind: OptionKind::Bool,
            ..Q
        };
        assert!(b.validate("sí").is_ok() && b.validate("no").is_ok() && b.validate("x").is_err());
    }

    #[test]
    fn lectura_tipada_con_valor_por_defecto() {
        let mut o = Options::default();
        assert_eq!(o.int("image.jpeg_quality", 92), 92);
        o.set("image.jpeg_quality", "40").set("x.flag", "sí");
        assert_eq!(o.int("image.jpeg_quality", 92), 40);
        assert!(o.bool("x.flag", false));
        assert_eq!(o.text("pdf.page", "A4"), "A4");
    }
}

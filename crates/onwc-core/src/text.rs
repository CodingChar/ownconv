//! Conversión de texto plano: codificación y saltos de línea.
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
}

#[derive(Debug)]
pub enum TextError {
    UnknownEncoding(String),
    /// Caracteres que el destino no admite, en orden de aparición.
    Unrepresentable(Vec<char>),
}

impl fmt::Display for TextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownEncoding(n) => write!(f, "codificación desconocida: {n}"),
            Self::Unrepresentable(c) => {
                write!(f, "el destino no admite estos caracteres: {c:?}; use UTF-8")
            }
        }
    }
}

impl std::error::Error for TextError {}

/// Normaliza todos los saltos de línea (LF, CRLF, CR) al estilo pedido.
pub fn convert_line_endings(input: &str, to: LineEnding) -> String {
    let mut out = String::with_capacity(input.len() + input.len() / 16);
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        let newline = match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                true
            }
            '\n' => true,
            _ => false,
        };
        if newline {
            out.push_str(if to == LineEnding::Crlf { "\r\n" } else { "\n" });
        } else {
            out.push(c);
        }
    }
    out
}

/// Límite de código que admite una codificación estricta de un byte.
/// El estándar WHATWG (encoding_rs) trata ASCII e ISO-8859-1 como
/// Windows-1252, lo que guardaría «€» en silencio; aquí se evita.
pub(crate) fn strict_limit(label: &str) -> Option<u32> {
    match label.trim().to_ascii_lowercase().as_str() {
        "ascii" | "us-ascii" => Some(0x80),
        "iso-8859-1" | "latin1" | "iso8859-1" => Some(0x100),
        _ => None,
    }
}

/// Decodifica bytes de la codificación indicada a texto. Detecta BOM si existe.
pub fn decode(bytes: &[u8], label: &str) -> Result<String, TextError> {
    if let Some(limit) = strict_limit(label) {
        return Ok(bytes
            .iter()
            .map(|&b| {
                if (b as u32) < limit {
                    b as char
                } else {
                    '\u{FFFD}'
                }
            })
            .collect());
    }
    let enc = encoding_rs::Encoding::for_label(label.as_bytes())
        .ok_or_else(|| TextError::UnknownEncoding(label.into()))?;
    let (text, _, _) = enc.decode(bytes);
    Ok(text.into_owned())
}

/// Codifica texto; falla indicando qué caracteres se perderían.
pub fn encode(text: &str, label: &str) -> Result<Vec<u8>, TextError> {
    if let Some(limit) = strict_limit(label) {
        let lost: Vec<char> = text.chars().filter(|&c| c as u32 >= limit).collect();
        if !lost.is_empty() {
            return Err(TextError::Unrepresentable(lost));
        }
        return Ok(text.chars().map(|c| c as u8).collect());
    }
    let enc = encoding_rs::Encoding::for_label(label.as_bytes())
        .ok_or_else(|| TextError::UnknownEncoding(label.into()))?;
    if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE {
        // encoding_rs no codifica a UTF-16: se hace a mano.
        let le = enc == encoding_rs::UTF_16LE;
        return Ok(text
            .encode_utf16()
            .flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() })
            .collect());
    }
    let (bytes, _, had_errors) = enc.encode(text);
    if had_errors {
        let lost: Vec<char> = text
            .chars()
            .filter(|c| {
                let mut b = [0u8; 4];
                enc.encode(c.encode_utf8(&mut b)).2
            })
            .collect();
        return Err(TextError::Unrepresentable(lost));
    }
    Ok(bytes.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const MUESTRA: &str = "año pingüino ¿qué? €";

    #[test]
    fn saltos_de_linea() {
        assert_eq!(
            convert_line_endings("a\r\nb\rc\n", LineEnding::Lf),
            "a\nb\nc\n"
        );
        assert_eq!(convert_line_endings("a\nb", LineEnding::Crlf), "a\r\nb");
    }

    #[test]
    fn ida_y_vuelta_windows_1252() {
        let b = encode(MUESTRA, "windows-1252").unwrap();
        assert_eq!(decode(&b, "windows-1252").unwrap(), MUESTRA);
    }

    #[test]
    fn iso_8859_1_rechaza_euro() {
        for label in ["us-ascii", "iso-8859-1"] {
            match encode(MUESTRA, label) {
                Err(TextError::Unrepresentable(c)) => assert!(c.contains(&'€')),
                other => panic!("{other:?}"),
            }
        }
        assert!(encode("año ¿qué?", "iso-8859-1").is_ok());
    }

    #[test]
    fn utf16() {
        let b = encode(MUESTRA, "utf-16le").unwrap();
        assert_eq!(decode(&b, "utf-16le").unwrap(), MUESTRA);
    }
}

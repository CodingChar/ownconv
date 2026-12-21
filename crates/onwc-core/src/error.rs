use crate::{format::Format, text::TextError};
use std::{fmt, io, path::PathBuf};

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Text(TextError),
    UnknownFormat(String),
    NoRoute {
        from: Format,
        to: Format,
    },
    /// Entrada que no cumple el formato esperado, con explicación para el usuario.
    Invalid(String),
    /// PDF sin texto seleccionable (un escaneo): ningún formato de salida puede funcionar sin OCR.
    NeedsOcr,
    /// El archivo de salida ya existe y no se pidió reemplazarlo.
    Exists(PathBuf),
    /// Una entrada de un archivo comprimido se rechazó por seguridad (ruta que sale del destino,
    /// enlace peligroso, bomba de compresión…). No se escribió nada fuera del destino.
    Unsafe {
        entry: String,
        why: String,
    },
    /// Falta la contraseña de un archivo cifrado, o es incorrecta.
    Password(String),
    /// La operación se canceló a petición del usuario.
    Cancelled,
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::Text(e) => write!(f, "{e}"),
            Self::UnknownFormat(s) => write!(f, "formato desconocido: «{s}»"),
            Self::NoRoute { from, to } => {
                write!(f, "no hay una conversión disponible de {from} a {to}")
            }
            Self::Invalid(m) => write!(f, "{m}"),
            Self::NeedsOcr => write!(
                f,
                "el PDF no contiene texto seleccionable (parece un escaneo); hace falta OCR, que aún no está disponible"
            ),
            Self::Exists(p) => write!(f, "{}: ya existe", p.display()),
            Self::Unsafe { entry, why } => {
                write!(f, "entrada «{entry}» rechazada por seguridad: {why}")
            }
            Self::Password(m) => write!(f, "{m}"),
            Self::Cancelled => write!(f, "operación cancelada"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            Self::Text(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<TextError> for Error {
    fn from(e: TextError) -> Self {
        Self::Text(e)
    }
}

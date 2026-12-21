use crate::{format::Format, text::TextError};
use std::{fmt, io};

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

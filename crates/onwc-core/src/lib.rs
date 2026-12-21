//! Núcleo de OwnConv: formatos, errores, registro de conversiones y
//! tubería de ejecución. Independiente de la interfaz (CLI, GUI, shell).
pub mod archive;
pub mod convert;
pub mod error;
pub mod format;
pub mod options;
pub mod pipeline;
pub mod text;

pub use convert::{Converter, Loss, Registry, Route};
pub use error::{Error, Result};
pub use format::Format;
pub use options::{
    csv_options, OptionKind, OptionSpec, Options, OPT_CSV_BOM, OPT_CSV_DELIMITER,
    OPT_CSV_INPUT_DELIMITER,
};

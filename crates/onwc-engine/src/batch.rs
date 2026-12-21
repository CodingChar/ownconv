//! Planificación compartida por CLI y GUI antes de publicar un lote.
use crate::{archive_ops, default_output};
use onwc_core::{archive::ArchiveSpec, Error, Format, Result};
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

pub fn document_output(input: &Path, to: Format, directory: Option<&Path>) -> PathBuf {
    let inner = ArchiveSpec::from_path(input)
        .filter(|_| {
            archive_ops::detect_archive(&archive_ops::archive_registry(), input)
                .is_some_and(|s| s.container.is_none())
        })
        .map(|(_, stem)| input.with_file_name(stem));
    let path = default_output(inner.as_deref().unwrap_or(input), to);
    match directory {
        Some(d) => d.join(path.file_name().unwrap_or_default()),
        None => path,
    }
}

fn key(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut p = absolute.as_path();
    let mut tail = Vec::new();
    while !p.try_exists()? {
        let Some(name) = p.file_name() else {
            break;
        };
        tail.push(name);
        p = p.parent().expect("archivo con nombre y ruta absoluta");
    }
    let mut resolved = fs::canonicalize(p)?;
    resolved.extend(tail.into_iter().rev());
    #[cfg(windows)]
    let resolved = PathBuf::from(resolved.to_string_lossy().to_lowercase());
    Ok(resolved)
}

#[derive(Default)]
pub struct BatchPaths {
    inputs: HashSet<PathBuf>,
    outputs: HashSet<PathBuf>,
}

impl BatchPaths {
    pub fn new<'a>(paths: impl Iterator<Item = &'a Path>) -> Result<Self> {
        Ok(Self {
            inputs: paths.map(key).collect::<Result<_>>()?,
            outputs: HashSet::new(),
        })
    }

    pub fn reserve(&mut self, path: &Path) -> Result<()> {
        let id = key(path)?;
        if self.inputs.contains(&id) {
            return Err(Error::Invalid(format!(
                "{}: la salida coincide con una entrada del lote",
                path.display()
            )));
        }
        if !self.outputs.insert(id) {
            return Err(Error::Invalid(format!(
                "{}: dos trabajos tienen la misma salida",
                path.display()
            )));
        }
        Ok(())
    }
}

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

    /// Planifica varias salidas a la vez y devuelve un veredicto por cada una, en el mismo
    /// orden. Solo falla la salida que coincide con una entrada del lote; si varias comparten
    /// destino fallan todas, para que el resultado no dependa del orden de la lista.
    /// Las salidas correctas quedan reservadas.
    pub fn plan(&mut self, paths: &[PathBuf]) -> Vec<Result<()>> {
        let keys: Vec<Result<PathBuf>> = paths.iter().map(|p| key(p)).collect();
        let mut count = std::collections::HashMap::<&PathBuf, usize>::new();
        for k in keys.iter().flatten() {
            *count.entry(k).or_default() += 1;
        }
        paths
            .iter()
            .zip(&keys)
            .map(|(path, k)| {
                let k = k.as_ref().map_err(|e| Error::Invalid(e.to_string()))?;
                if self.inputs.contains(k) {
                    return Err(Error::Invalid(format!(
                        "{}: la salida coincide con una entrada del lote",
                        path.display()
                    )));
                }
                if count[k] > 1 || self.outputs.contains(k) {
                    return Err(Error::Invalid(format!(
                        "{}: dos trabajos tienen la misma salida",
                        path.display()
                    )));
                }
                self.outputs.insert(k.clone());
                Ok(())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_falla_solo_donde_hay_conflicto_y_no_depende_del_orden() {
        let d = tempfile::tempdir().unwrap();
        let p = |n: &str| d.path().join(n);
        fs::write(p("entrada.zip"), "x").unwrap();
        let mut paths = BatchPaths::new([p("entrada.zip").as_path()].into_iter()).unwrap();
        let verdicts = paths.plan(&[
            p("libre.txt"),
            p("doble.pdf"),
            p("entrada.zip"),
            p("doble.pdf"),
            p("otra.txt"),
        ]);
        let ok: Vec<bool> = verdicts.iter().map(Result::is_ok).collect();
        assert_eq!(ok, [true, false, false, false, true]);
        let msg = |i: usize| verdicts[i].as_ref().unwrap_err().to_string();
        assert!(msg(1).contains("misma salida") && msg(3).contains("misma salida"));
        assert!(msg(2).contains("entrada del lote"));
        // Una salida ya reservada no se concede otra vez.
        assert!(paths.plan(&[p("libre.txt")])[0].is_err());
    }
}

//! Destinos sencillos: probar (leer todo y descartarlo) y volcar a otro contenedor.
use super::{
    policy::{SafeEntry, Sink},
    ArchiveWriter, EntryKind, EntryMeta,
};
use crate::error::Result;
use std::io::{self, Read};

/// Lee todo el contenido y lo descarta: sirve para `onwc test` (los contenedores comprueban sus
/// sumas de verificación al llegar al final de cada entrada) y para listar con validación.
#[derive(Default)]
pub struct NullSink {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
}

impl Sink for NullSink {
    fn entry(&mut self, e: &SafeEntry<'_>, data: &mut dyn Read) -> Result<()> {
        match e.meta.kind {
            EntryKind::File => {
                self.files += 1;
                self.bytes += io::copy(data, &mut io::sink())?;
            }
            EntryKind::Dir => self.dirs += 1,
            _ => {}
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        Ok(())
    }
}

/// Escribe cada entrada validada en otro contenedor (conversión entre contenedores, o crear
/// uno nuevo). Las rutas que se guardan son las ya limpias, nunca las originales.
pub struct WriterSink {
    writer: Option<Box<dyn ArchiveWriter>>,
}

impl WriterSink {
    pub fn new(writer: Box<dyn ArchiveWriter>) -> Self {
        Self {
            writer: Some(writer),
        }
    }
}

impl Sink for WriterSink {
    fn entry(&mut self, e: &SafeEntry<'_>, data: &mut dyn Read) -> Result<()> {
        let w = self.writer.as_mut().ok_or_else(|| {
            crate::Error::Invalid("el contenedor de salida ya está cerrado".into())
        })?;
        let mut meta: EntryMeta = e.meta.clone();
        meta.path = e.path.joined();
        if let Some(h) = &e.hardlink {
            meta.link_target = Some(h.joined());
        }
        w.add(&meta, data)
    }

    fn finish(&mut self) -> Result<()> {
        match self.writer.take() {
            Some(w) => w.finish(),
            None => Ok(()),
        }
    }
}

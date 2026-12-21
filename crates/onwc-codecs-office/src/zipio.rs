//! Lectura y escritura de ZIP con límites contra archivos que se expanden en exceso.
use onwc_core::{Error, Result};
use std::io::{Cursor, Read, Seek, Write};
use zip::{write::SimpleFileOptions, CompressionMethod, ZipArchive, ZipWriter};

/// Tope por entrada descomprimida: protege la memoria frente a «bombas» ZIP.
pub const MAX_ENTRY: u64 = 256 * 1024 * 1024;

pub fn bad(what: &str, e: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("{what}: {e}"))
}

pub fn open(bytes: Vec<u8>) -> Result<ZipArchive<Cursor<Vec<u8>>>> {
    ZipArchive::new(Cursor::new(bytes)).map_err(|e| bad("el archivo no es un documento válido", e))
}

pub fn entry<R: Read + Seek>(z: &mut ZipArchive<R>, name: &str) -> Result<Option<Vec<u8>>> {
    let f = match z.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(bad(name, e)),
    };
    let mut buf = Vec::new();
    f.take(MAX_ENTRY + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_ENTRY {
        return Err(Error::Invalid(format!(
            "{name}: contenido descomprimido demasiado grande"
        )));
    }
    Ok(Some(buf))
}

pub struct Builder {
    z: ZipWriter<Cursor<Vec<u8>>>,
}

impl Builder {
    pub fn new() -> Self {
        Self {
            z: ZipWriter::new(Cursor::new(Vec::new())),
        }
    }

    pub fn add(&mut self, name: &str, data: &[u8]) -> Result<()> {
        self.add_with(name, data, CompressionMethod::Deflated)
    }

    /// Sin comprimir (el `mimetype` de ODF debe ir así y el primero).
    pub fn add_stored(&mut self, name: &str, data: &[u8]) -> Result<()> {
        self.add_with(name, data, CompressionMethod::Stored)
    }

    fn add_with(&mut self, name: &str, data: &[u8], m: CompressionMethod) -> Result<()> {
        self.z
            .start_file(name, SimpleFileOptions::default().compression_method(m))
            .map_err(|e| bad(name, e))?;
        self.z.write_all(data)?;
        Ok(())
    }

    /// Escribe una entrada comprimida por trozos, sin tenerla entera en memoria.
    pub fn add_streaming(
        &mut self,
        name: &str,
        f: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        self.z
            .start_file(
                name,
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated),
            )
            .map_err(|e| bad(name, e))?;
        let mut w = std::io::BufWriter::with_capacity(64 * 1024, &mut self.z);
        f(&mut w)?;
        w.flush()?;
        Ok(())
    }

    pub fn finish(self) -> Result<Vec<u8>> {
        Ok(self.z.finish().map_err(|e| bad("zip", e))?.into_inner())
    }
}

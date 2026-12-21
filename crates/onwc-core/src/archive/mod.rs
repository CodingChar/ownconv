//! Archivos comprimidos: contenedores (tar, zip, 7z, rar) y capas de compresión (gz, bz2, xz, zst).
//!
//! Este módulo solo define tipos, contratos y la política de seguridad; los formatos concretos
//! viven en `onwc-codecs-archive` y se añaden registrándose, sin tocar el motor.
//!
//! Flujo de una extracción o conversión de contenedor:
//! `ArchiveReader → Policy → Sink`. El lector produce entradas; la política (en un solo lugar)
//! valida rutas y límites; el destino escribe a disco, a otro contenedor, o solo lista o prueba.
mod disk;
mod path;
mod policy;
mod sinks;

pub use disk::DiskSink;
pub use path::{sanitize, symlink_stays_inside, windows_safe, Platform, Reject, SafePath};
pub use policy::{transfer, Limits, Policy, Progress, SafeEntry, Sink};
pub use sinks::{NullSink, WriterSink};

use crate::error::{Error, Result};
use std::{
    fs::File,
    io::{Read, Seek, Write},
    path::Path,
};

/// Capa de compresión de un solo flujo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Compression {
    Gz,
    Bz2,
    Xz,
    Zst,
}

impl Compression {
    pub const ALL: [Compression; 4] = [Self::Gz, Self::Bz2, Self::Xz, Self::Zst];

    pub fn name(self) -> &'static str {
        match self {
            Self::Gz => "gzip",
            Self::Bz2 => "bzip2",
            Self::Xz => "xz",
            Self::Zst => "zstd",
        }
    }

    /// Extensión canónica, sin punto.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Gz => "gz",
            Self::Bz2 => "bz2",
            Self::Xz => "xz",
            Self::Zst => "zst",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "gz" | "gzip" => Some(Self::Gz),
            "bz2" | "bzip2" => Some(Self::Bz2),
            "xz" => Some(Self::Xz),
            "zst" | "zstd" => Some(Self::Zst),
            _ => None,
        }
    }

    pub fn sniff(head: &[u8]) -> Option<Self> {
        match head {
            [0x1F, 0x8B, ..] => Some(Self::Gz),
            [b'B', b'Z', b'h', ..] => Some(Self::Bz2),
            [0xFD, b'7', b'z', b'X', b'Z', 0x00, ..] => Some(Self::Xz),
            [0x28, 0xB5, 0x2F, 0xFD, ..] => Some(Self::Zst),
            _ => None,
        }
    }
}

impl std::fmt::Display for Compression {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

impl std::str::FromStr for Compression {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self> {
        Self::from_extension(s).ok_or_else(|| Error::UnknownFormat(s.to_string()))
    }
}

/// Contenedor de varios archivos.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArchiveKind {
    Tar,
    Zip,
    SevenZ,
    Rar,
}

impl ArchiveKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Tar => "TAR",
            Self::Zip => "ZIP",
            Self::SevenZ => "7z",
            Self::Rar => "RAR",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Tar => "tar",
            Self::Zip => "zip",
            Self::SevenZ => "7z",
            Self::Rar => "rar",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "tar" => Some(Self::Tar),
            "zip" => Some(Self::Zip),
            "7z" => Some(Self::SevenZ),
            "rar" => Some(Self::Rar),
            _ => None,
        }
    }

    /// Reconoce el contenedor por su firma. Para TAR hacen falta al menos 262 bytes.
    pub fn sniff(head: &[u8]) -> Option<Self> {
        match head {
            [b'P', b'K', 3, 4, ..] | [b'P', b'K', 5, 6, ..] => Some(Self::Zip),
            [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, ..] => Some(Self::SevenZ),
            [b'R', b'a', b'r', b'!', 0x1A, 0x07, ..] => Some(Self::Rar),
            h if h.len() >= 262 && &h[257..262] == b"ustar" => Some(Self::Tar),
            _ => None,
        }
    }
}

impl std::fmt::Display for ArchiveKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Qué es un archivo según su nombre o su contenido: un contenedor, una capa, o ambos
/// (`.tar.gz` es TAR con capa gzip; `notas.csv.gz` es solo la capa, sobre un CSV).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveSpec {
    pub container: Option<ArchiveKind>,
    pub layer: Option<Compression>,
}

impl ArchiveSpec {
    /// Extensión completa, sin punto: `tar.gz`, `zip`, `gz`…
    pub fn extension(&self) -> String {
        match (self.container, self.layer) {
            (Some(c), Some(l)) => format!("{}.{}", c.extension(), l.extension()),
            (Some(c), None) => c.extension().to_string(),
            (None, Some(l)) => l.extension().to_string(),
            (None, None) => String::new(),
        }
    }

    /// Interpreta el nombre de un archivo. Devuelve el tipo y el nombre sin esas extensiones
    /// (`datos.tar.gz` → `datos`; `notas.csv.gz` → `notas.csv`).
    pub fn from_name(name: &str) -> Option<(Self, String)> {
        let lower = name.to_lowercase();
        let strip = |n: usize| name[..name.len() - n].to_string();
        // Alias de una sola extensión que significan «tar + capa».
        for (suffix, layer) in [
            (".tgz", Compression::Gz),
            (".tbz2", Compression::Bz2),
            (".tbz", Compression::Bz2),
            (".txz", Compression::Xz),
            (".tzst", Compression::Zst),
        ] {
            if lower.ends_with(suffix) && lower.len() > suffix.len() {
                let spec = Self {
                    container: Some(ArchiveKind::Tar),
                    layer: Some(layer),
                };
                return Some((spec, strip(suffix.len())));
            }
        }
        let (rest, ext) = lower.rsplit_once('.')?;
        if rest.is_empty() {
            return None;
        }
        if let Some(layer) = Compression::from_extension(ext) {
            let base = strip(ext.len() + 1);
            if rest.ends_with(".tar") && rest.len() > 4 {
                let spec = Self {
                    container: Some(ArchiveKind::Tar),
                    layer: Some(layer),
                };
                return Some((spec, base[..base.len() - 4].to_string()));
            }
            let spec = Self {
                container: None,
                layer: Some(layer),
            };
            return Some((spec, base));
        }
        let kind = ArchiveKind::from_extension(ext)?;
        let spec = Self {
            container: Some(kind),
            layer: None,
        };
        Some((spec, strip(ext.len() + 1)))
    }

    pub fn from_path(path: &Path) -> Option<(Self, String)> {
        Self::from_name(path.file_name()?.to_str()?)
    }
}

/// Tipo de una entrada de un contenedor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Hardlink,
    /// Dispositivos, FIFO, sockets: no se extraen.
    Other,
}

/// Descripción de una entrada tal como la declara el contenedor (sin fiarse de ella).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryMeta {
    /// Ruta tal como aparece en el contenedor.
    pub path: String,
    pub kind: EntryKind,
    /// Tamaño del contenido declarado (0 para carpetas y enlaces).
    pub size: u64,
    /// Permisos Unix, si el contenedor los guarda.
    pub mode: Option<u32>,
    /// Fecha de modificación en segundos Unix.
    pub mtime: Option<i64>,
    /// Destino de un enlace simbólico o duro.
    pub link_target: Option<String>,
}

impl EntryMeta {
    pub fn file(path: impl Into<String>, size: u64) -> Self {
        Self {
            path: path.into(),
            kind: EntryKind::File,
            size,
            mode: None,
            mtime: None,
            link_target: None,
        }
    }

    pub fn dir(path: impl Into<String>) -> Self {
        Self {
            kind: EntryKind::Dir,
            ..Self::file(path, 0)
        }
    }

    pub fn symlink(path: impl Into<String>, target: impl Into<String>) -> Self {
        Self {
            kind: EntryKind::Symlink,
            link_target: Some(target.into()),
            ..Self::file(path, 0)
        }
    }
}

pub trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}
pub trait WriteSeek: Write + Seek {}
impl<T: Write + Seek> WriteSeek for T {}

/// Origen de un contenedor: un flujo (tubería, capa de descompresión) o un archivo con búsqueda.
pub enum Input<'a> {
    Stream(Box<dyn Read + 'a>),
    Seekable(Box<dyn ReadSeek + 'a>),
}

/// Destino de un contenedor.
pub enum Output<'a> {
    Stream(Box<dyn Write + 'a>),
    Seekable(Box<dyn WriteSeek + 'a>),
}

/// Lee las entradas de un contenedor de una en una, sin cargarlo en memoria.
pub trait ArchiveReader {
    /// Valida el final de las capas que queden tras la última entrada.
    fn finish_read(&mut self, _progress: &Progress) -> Result<()> {
        Ok(())
    }

    /// Llama a `f` por cada entrada, con su contenido. Si `f` falla, se detiene.
    fn visit(&mut self, f: &mut dyn FnMut(&EntryMeta, &mut dyn Read) -> Result<()>) -> Result<()>;
}

/// Escribe entradas en un contenedor.
pub trait ArchiveWriter {
    fn add(&mut self, meta: &EntryMeta, data: &mut dyn Read) -> Result<()>;
    /// Cierra el contenedor (índice final, relleno). Hay que llamarlo siempre.
    fn finish(self: Box<Self>) -> Result<()>;
}

/// Opciones de lectura y escritura de un contenedor.
#[derive(Debug, Clone, Default)]
pub struct ArchiveOptions {
    /// Nivel de compresión del contenedor (si lo tiene); `None` usa el de por defecto.
    pub level: Option<u32>,
    pub password: Option<String>,
    /// Hilos para comprimir; 0 o 1 significa un solo hilo.
    pub threads: usize,
}

/// Lo que un contenedor sabe hacer; la CLI y la GUI lo leen sin conocer cada formato.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub read: bool,
    pub write: bool,
    /// Leer exige un origen con búsqueda (zip y 7z guardan el índice al final).
    pub read_needs_seek: bool,
    pub write_needs_seek: bool,
    pub password: bool,
    /// Rango de niveles de compresión y el de por defecto; `None` si no hay niveles.
    pub levels: Option<(u32, u32, u32)>,
}

/// Un formato de contenedor.
pub trait Container: Send + Sync {
    fn kind(&self) -> ArchiveKind;
    fn caps(&self) -> Caps;
    fn open<'a>(
        &self,
        src: Input<'a>,
        opts: &ArchiveOptions,
    ) -> Result<Box<dyn ArchiveReader + 'a>>;
    fn create<'a>(
        &self,
        dst: Output<'a>,
        opts: &ArchiveOptions,
    ) -> Result<Box<dyn ArchiveWriter + 'a>>;
}

/// Escritor de una capa de compresión: hay que cerrarlo para volcar el final del flujo.
pub trait LayerWriter: Write {
    fn finish(self: Box<Self>) -> std::io::Result<()>;
}

/// Una capa de compresión (gzip, bzip2, xz, zstd).
pub trait Layer: Send + Sync {
    fn compression(&self) -> Compression;
    fn can_write(&self) -> bool {
        true
    }
    /// Rango de niveles y el de por defecto.
    fn levels(&self) -> (u32, u32, u32);
    fn reader<'a>(&self, src: Box<dyn Read + 'a>) -> Result<Box<dyn Read + 'a>>;
    fn writer<'a>(
        &self,
        dst: Box<dyn Write + 'a>,
        level: Option<u32>,
        threads: usize,
    ) -> Result<Box<dyn LayerWriter + 'a>>;
}

/// Registro de contenedores y capas.
#[derive(Default)]
pub struct ArchiveRegistry {
    containers: Vec<Box<dyn Container>>,
    layers: Vec<Box<dyn Layer>>,
}

impl ArchiveRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_container(&mut self, c: impl Container + 'static) {
        self.containers.push(Box::new(c));
    }

    pub fn register_layer(&mut self, l: impl Layer + 'static) {
        self.layers.push(Box::new(l));
    }

    pub fn container(&self, kind: ArchiveKind) -> Option<&dyn Container> {
        self.containers
            .iter()
            .find(|c| c.kind() == kind)
            .map(|c| c.as_ref())
    }

    pub fn layer(&self, c: Compression) -> Option<&dyn Layer> {
        self.layers
            .iter()
            .find(|l| l.compression() == c)
            .map(|l| l.as_ref())
    }

    pub fn containers(&self) -> impl Iterator<Item = &dyn Container> {
        self.containers.iter().map(|c| c.as_ref())
    }

    pub fn layers(&self) -> impl Iterator<Item = &dyn Layer> {
        self.layers.iter().map(|l| l.as_ref())
    }

    /// Reconoce un archivo por su contenido y, si no se reconoce, por su nombre. Para
    /// `.tar.gz` descomprime los primeros bytes y busca la firma de TAR. No distingue un ZIP de
    /// Office de un ZIP normal: eso lo decide quien conoce los formatos de oficina.
    pub fn detect(&self, path: &Path) -> Option<ArchiveSpec> {
        let mut head = Vec::new();
        File::open(path)
            .ok()?
            .take(512)
            .read_to_end(&mut head)
            .ok()?;
        let by_name = ArchiveSpec::from_path(path).map(|(s, _)| s);
        if let Some(layer) = Compression::sniff(&head) {
            let mut container = None;
            if let (Some(l), Ok(f)) = (self.layer(layer), File::open(path)) {
                if let Ok(mut r) = l.reader(Box::new(f)) {
                    let mut inner = Vec::new();
                    if (&mut r).take(512).read_to_end(&mut inner).is_ok() {
                        container = ArchiveKind::sniff(&inner).or_else(|| {
                            by_name
                                .and_then(|s| s.container)
                                .filter(|_| inner.len() < 262)
                        });
                    }
                }
            }
            return Some(ArchiveSpec {
                container,
                layer: Some(layer),
            });
        }
        if let Some(kind) = ArchiveKind::sniff(&head) {
            return Some(ArchiveSpec {
                container: Some(kind),
                layer: None,
            });
        }
        by_name.filter(|s| s.container == Some(ArchiveKind::Tar) && s.layer.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str) -> Option<(Option<ArchiveKind>, Option<Compression>, String)> {
        ArchiveSpec::from_name(name).map(|(s, stem)| (s.container, s.layer, stem))
    }

    #[test]
    fn nombres_de_archivo() {
        use ArchiveKind::*;
        use Compression::*;
        assert_eq!(
            spec("datos.tar.gz"),
            Some((Some(Tar), Some(Gz), "datos".into()))
        );
        assert_eq!(
            spec("DATOS.TAR.XZ"),
            Some((Some(Tar), Some(Xz), "DATOS".into()))
        );
        assert_eq!(spec("a.tgz"), Some((Some(Tar), Some(Gz), "a".into())));
        assert_eq!(spec("a.tbz2"), Some((Some(Tar), Some(Bz2), "a".into())));
        assert_eq!(spec("a.txz"), Some((Some(Tar), Some(Xz), "a".into())));
        assert_eq!(spec("a.tzst"), Some((Some(Tar), Some(Zst), "a".into())));
        assert_eq!(spec("a.tar"), Some((Some(Tar), None, "a".into())));
        assert_eq!(spec("a.zip"), Some((Some(Zip), None, "a".into())));
        assert_eq!(spec("a.7z"), Some((Some(SevenZ), None, "a".into())));
        assert_eq!(spec("a.rar"), Some((Some(Rar), None, "a".into())));
        // Capa sola: el nombre interior conserva su extensión.
        assert_eq!(
            spec("notas.csv.gz"),
            Some((None, Some(Gz), "notas.csv".into()))
        );
        assert_eq!(
            spec("foto.raw.zst"),
            Some((None, Some(Zst), "foto.raw".into()))
        );
        assert_eq!(spec("a.docx"), None);
        assert_eq!(spec("sin_extension"), None);
        assert_eq!(spec(".gz"), None);
        let (s, _) = ArchiveSpec::from_name("x.tar.zst").unwrap();
        assert_eq!(s.extension(), "tar.zst");
    }

    #[test]
    fn firmas() {
        assert_eq!(Compression::sniff(&[0x1F, 0x8B, 8]), Some(Compression::Gz));
        assert_eq!(Compression::sniff(b"BZh9"), Some(Compression::Bz2));
        assert_eq!(
            Compression::sniff(&[0xFD, b'7', b'z', b'X', b'Z', 0]),
            Some(Compression::Xz)
        );
        assert_eq!(
            Compression::sniff(&[0x28, 0xB5, 0x2F, 0xFD, 0]),
            Some(Compression::Zst)
        );
        assert_eq!(Compression::sniff(b"plain"), None);
        assert_eq!(
            ArchiveKind::sniff(b"PK\x03\x04rest"),
            Some(ArchiveKind::Zip)
        );
        assert_eq!(ArchiveKind::sniff(b"PK\x05\x06"), Some(ArchiveKind::Zip));
        assert_eq!(
            ArchiveKind::sniff(&[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0]),
            Some(ArchiveKind::SevenZ)
        );
        assert_eq!(
            ArchiveKind::sniff(b"Rar!\x1A\x07\x01\x00"),
            Some(ArchiveKind::Rar)
        );
        let mut tar = vec![0u8; 512];
        tar[257..262].copy_from_slice(b"ustar");
        assert_eq!(ArchiveKind::sniff(&tar), Some(ArchiveKind::Tar));
        assert_eq!(ArchiveKind::sniff(&tar[..100]), None);
    }
}

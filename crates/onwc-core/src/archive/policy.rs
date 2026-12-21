//! Política de seguridad común a todos los contenedores: se aplica en un solo lugar, de modo que
//! un formato nuevo la hereda sin escribirla.
use super::{
    path::{sanitize, symlink_stays_inside, Platform, SafePath},
    ArchiveReader, EntryKind, EntryMeta,
};
use crate::error::{Error, Result};
use std::{
    collections::HashMap,
    io::{self, Read},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
};

/// Topes contra bombas de compresión y archivos hostiles. Los valores por defecto son
/// prudentes para un equipo modesto; se pueden ampliar a conciencia.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Bytes descomprimidos en total.
    pub max_total_bytes: u64,
    pub max_entries: u64,
    /// Razón máxima entre bytes descomprimidos y tamaño del archivo comprimido.
    pub max_ratio: u64,
    /// La razón solo se comprueba pasado este volumen (un archivo pequeño muy repetitivo es normal).
    pub ratio_floor: u64,
    /// Niveles de carpetas.
    pub max_depth: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_total_bytes: 64 << 30,
            max_entries: 1_000_000,
            max_ratio: 10_000,
            ratio_floor: 1 << 30,
            max_depth: 64,
        }
    }
}

/// Entrada ya validada y con la ruta limpia.
#[derive(Debug)]
pub struct SafeEntry<'a> {
    pub meta: &'a EntryMeta,
    pub path: SafePath,
    /// Destino de un enlace duro, también limpio.
    pub hardlink: Option<SafePath>,
}

/// Contadores compartidos con la interfaz: progreso y cancelación.
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub cancel: Arc<AtomicBool>,
    pub bytes: Arc<AtomicU64>,
}

impl Progress {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Estado de una operación: cuenta entradas y bytes y vigila nombres repetidos.
pub struct Policy {
    pub limits: Limits,
    pub platform: Platform,
    /// Tamaño del archivo comprimido, si se conoce, para la razón de compresión.
    pub input_size: Option<u64>,
    entries: u64,
    bytes: u64,
    /// Nombre en minúsculas → (nombre exacto, es carpeta).
    seen: HashMap<String, (String, bool)>,
    pub warnings: Vec<String>,
}

impl Policy {
    pub fn new(limits: Limits, platform: Platform) -> Self {
        Self {
            limits,
            platform,
            input_size: None,
            entries: 0,
            bytes: 0,
            seen: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    fn unsafe_(meta: &EntryMeta, why: impl Into<String>) -> Error {
        Error::Unsafe {
            entry: meta.path.clone(),
            why: why.into(),
        }
    }

    /// Valida una entrada. `Ok(None)` significa «omitir» (raíz, dispositivos).
    pub fn admit<'a>(&mut self, meta: &'a EntryMeta) -> Result<Option<SafeEntry<'a>>> {
        self.entries += 1;
        if self.entries > self.limits.max_entries {
            return Err(Self::unsafe_(
                meta,
                format!(
                    "el archivo tiene más de {} entradas",
                    self.limits.max_entries
                ),
            ));
        }
        let path = sanitize(&meta.path, self.platform, self.limits.max_depth)
            .map_err(|r| Self::unsafe_(meta, r.message()))?;
        if path.parts.is_empty() {
            return if meta.kind == EntryKind::Dir {
                Ok(None) // «./»: la propia carpeta de destino
            } else {
                Err(Self::unsafe_(meta, "nombre vacío"))
            };
        }
        let mut hardlink = None;
        match meta.kind {
            EntryKind::Other => {
                self.warnings.push(format!(
                    "«{}»: dispositivo o archivo especial omitido",
                    meta.path
                ));
                return Ok(None);
            }
            EntryKind::Symlink => {
                let target = meta.link_target.as_deref().unwrap_or("");
                if target.is_empty() || !symlink_stays_inside(&path.parts, target, self.platform) {
                    return Err(Self::unsafe_(
                        meta,
                        format!(
                            "enlace simbólico hacia «{target}», que sale de la carpeta de destino"
                        ),
                    ));
                }
            }
            EntryKind::Hardlink => {
                let target = meta.link_target.as_deref().unwrap_or("");
                hardlink = Some(
                    sanitize(target, self.platform, self.limits.max_depth)
                        .ok()
                        .filter(|p| !p.parts.is_empty())
                        .ok_or_else(|| {
                            Self::unsafe_(meta, format!("enlace duro hacia «{target}» no válido"))
                        })?,
                );
            }
            EntryKind::File | EntryKind::Dir => {}
        }
        if meta.size > self.limits.max_total_bytes.saturating_sub(self.bytes) {
            return Err(Self::unsafe_(
                meta,
                format!(
                    "declara {} bytes y superaría el límite total de {}",
                    meta.size, self.limits.max_total_bytes
                ),
            ));
        }
        let mut path = path;
        self.claim(meta, &mut path)?;
        if path.renamed {
            self.warnings.push(format!(
                "«{}» se guardará como «{}» porque Windows no admite ese nombre",
                meta.path,
                path.joined()
            ));
        }
        Ok(Some(SafeEntry {
            meta,
            path,
            hardlink,
        }))
    }

    /// Detecta nombres repetidos: idénticos (el último sustituye, salvo carpeta contra archivo)
    /// y los que solo difieren en mayúsculas (en Windows se renombra el segundo para no perderlo).
    fn claim(&mut self, meta: &EntryMeta, path: &mut SafePath) -> Result<()> {
        let is_dir = meta.kind == EntryKind::Dir;
        let mut exact = path.joined();
        let mut key = exact.to_lowercase();
        if let Some((prev, prev_dir)) = self.seen.get(&key).cloned() {
            if prev == exact {
                if prev_dir != is_dir {
                    return Err(Self::unsafe_(
                        meta,
                        "el mismo nombre es carpeta y archivo a la vez",
                    ));
                }
                return Ok(());
            }
            if self.platform == Platform::Windows {
                // Se busca un nombre libre: «a (2).txt», «a (3).txt»…
                let last = path.parts.last().cloned().unwrap_or_default();
                let (stem, ext) = match last.rfind('.') {
                    Some(i) if i > 0 => (&last[..i], &last[i..]),
                    _ => (last.as_str(), ""),
                };
                for n in 2.. {
                    let mut parts = path.parts.clone();
                    *parts.last_mut().expect("ruta no vacía") = format!("{stem} ({n}){ext}");
                    let cand = parts.join("/");
                    if !self.seen.contains_key(&cand.to_lowercase()) {
                        path.parts = parts;
                        path.renamed = true;
                        exact = cand;
                        key = exact.to_lowercase();
                        break;
                    }
                }
            } else {
                self.warnings.push(format!(
                    "«{}» y «{prev}» solo difieren en mayúsculas: no se podrán extraer juntos en Windows",
                    meta.path
                ));
            }
        }
        self.seen.insert(key, (exact, is_dir));
        Ok(())
    }

    /// Suma bytes realmente descomprimidos y vigila el total y la razón de compresión.
    pub fn account(&mut self, n: u64, entry: &str) -> Result<()> {
        self.bytes = self.bytes.saturating_add(n);
        let unsafe_ = |why: String| Error::Unsafe {
            entry: entry.to_string(),
            why,
        };
        if self.bytes > self.limits.max_total_bytes {
            return Err(unsafe_(format!(
                "se superó el límite de {} bytes descomprimidos",
                self.limits.max_total_bytes
            )));
        }
        if let Some(inp) = self.input_size {
            if self.bytes > self.limits.ratio_floor
                && self.bytes / inp.max(1) > self.limits.max_ratio
            {
                return Err(unsafe_(format!(
                    "razón de compresión sospechosa (más de {} a 1): posible bomba de compresión",
                    self.limits.max_ratio
                )));
            }
        }
        Ok(())
    }
}

/// Lector que no se fía del contenedor: cuenta los bytes reales, no deja pasar de lo declarado,
/// comprueba que no falten y atiende la cancelación.
struct Guarded<'a, 'b> {
    inner: &'a mut dyn Read,
    expected: u64,
    got: u64,
    policy: &'a mut Policy,
    progress: &'a Progress,
    name: &'b str,
    violation: Option<Error>,
}

impl Read for Guarded<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.progress.cancelled() {
            self.violation = Some(Error::Cancelled);
            return Err(io::Error::other("cancelado"));
        }
        let n = self.inner.read(buf)?;
        if n == 0 && !buf.is_empty() {
            if self.got != self.expected {
                self.violation = Some(Error::Invalid(format!(
                    "«{}»: el contenido está incompleto (esperaba {} bytes y hay {})",
                    self.name, self.expected, self.got
                )));
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "contenido incompleto",
                ));
            }
            return Ok(0);
        }
        self.got += n as u64;
        if self.got > self.expected {
            self.violation = Some(Self::too_big(self.name, self.expected));
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "más datos de los declarados",
            ));
        }
        if let Err(e) = self.policy.account(n as u64, self.name) {
            self.violation = Some(e);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "límite superado",
            ));
        }
        self.progress.bytes.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

impl Guarded<'_, '_> {
    fn too_big(name: &str, expected: u64) -> Error {
        Error::Unsafe {
            entry: name.to_string(),
            why: format!("tiene más datos de los {expected} bytes que declara"),
        }
    }
}

/// Destino de las entradas ya validadas: disco, otro contenedor, o solo probar.
pub trait Sink {
    fn entry(&mut self, e: &SafeEntry<'_>, data: &mut dyn Read) -> Result<()>;
    fn finish(&mut self) -> Result<()>;
}

/// Pasa todas las entradas del lector al destino, aplicando la política.
pub fn transfer(
    reader: &mut dyn ArchiveReader,
    sink: &mut dyn Sink,
    policy: &mut Policy,
    progress: &Progress,
) -> Result<()> {
    reader.visit(&mut |meta, data| {
        if progress.cancelled() {
            return Err(Error::Cancelled);
        }
        let Some(safe) = policy.admit(meta)? else {
            return Ok(());
        };
        let mut g = Guarded {
            inner: data,
            expected: meta.size,
            got: 0,
            policy,
            progress,
            name: &meta.path,
            violation: None,
        };
        let r = sink.entry(&safe, &mut g);
        let violation = g.violation.take();
        let consumed = meta.kind != EntryKind::File || g.got == g.expected;
        match (r, violation) {
            (_, Some(v)) => Err(v),
            (Err(e), None) => Err(e),
            (Ok(()), None) if !consumed => Err(Error::Invalid(format!(
                "«{}»: el destino no leyó todo el contenido de la entrada",
                meta.path
            ))),
            (Ok(()), None) => Ok(()),
        }
    })?;
    reader.finish_read(progress)?;
    if progress.cancelled() {
        return Err(Error::Cancelled);
    }
    sink.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(p: Platform) -> Policy {
        Policy::new(Limits::default(), p)
    }

    fn rejected(p: &mut Policy, m: &EntryMeta) -> String {
        match p.admit(m) {
            Err(Error::Unsafe { why, .. }) => why,
            other => panic!("se esperaba un rechazo para {:?}, salió {other:?}", m.path),
        }
    }

    #[test]
    fn rechaza_rutas_enlaces_y_exceso_de_entradas() {
        for plat in [Platform::Unix, Platform::Windows] {
            let mut p = policy(plat);
            assert!(rejected(&mut p, &EntryMeta::file("../x", 1)).contains("«..»"));
            assert!(rejected(&mut p, &EntryMeta::file("/etc/passwd", 1)).contains("absoluta"));
            assert!(rejected(&mut p, &EntryMeta::symlink("l", "/etc")).contains("sale"));
            assert!(rejected(&mut p, &EntryMeta::symlink("a/l", "../../x")).contains("sale"));
            assert!(p
                .admit(&EntryMeta::symlink("a/l", "../x"))
                .unwrap()
                .is_some());
        }
        let mut p = Policy::new(
            Limits {
                max_entries: 2,
                ..Limits::default()
            },
            Platform::Unix,
        );
        p.admit(&EntryMeta::file("a", 0)).unwrap();
        p.admit(&EntryMeta::file("b", 0)).unwrap();
        assert!(rejected(&mut p, &EntryMeta::file("c", 0)).contains("más de 2"));
    }

    #[test]
    fn raiz_y_dispositivos_se_omiten() {
        let mut p = policy(Platform::Unix);
        assert!(p.admit(&EntryMeta::dir("./")).unwrap().is_none());
        let mut dev = EntryMeta::file("dev/null", 0);
        dev.kind = EntryKind::Other;
        assert!(p.admit(&dev).unwrap().is_none());
        assert_eq!(p.warnings.len(), 1);
        assert!(
            p.admit(&EntryMeta::file("./", 0)).is_err(),
            "un archivo sin nombre no vale"
        );
    }

    #[test]
    fn el_tamano_declarado_no_puede_pasar_del_limite() {
        let mut p = Policy::new(
            Limits {
                max_total_bytes: 100,
                ..Limits::default()
            },
            Platform::Unix,
        );
        assert!(rejected(&mut p, &EntryMeta::file("big", 101)).contains("límite total"));
        p.admit(&EntryMeta::file("ok", 100)).unwrap();
        assert!(p.account(101, "ok").is_err());
    }

    #[test]
    fn razon_de_compresion_solo_pasado_el_umbral() {
        let mut p = Policy::new(
            Limits {
                max_ratio: 100,
                ratio_floor: 1000,
                ..Limits::default()
            },
            Platform::Unix,
        );
        p.input_size = Some(10);
        p.account(999, "a").unwrap(); // razón 99, bajo el umbral de volumen
        let e = p.account(2000, "a").unwrap_err().to_string();
        assert!(e.contains("bomba"), "{e}");
    }

    #[test]
    fn nombres_repetidos_y_mayusculas() {
        let (m1, m2, m3) = (
            EntryMeta::file("Dir/Foto.JPG", 1),
            EntryMeta::file("dir/foto.jpg", 1),
            EntryMeta::file("DIR/FOTO.jpg", 1),
        );
        let mut w = policy(Platform::Windows);
        let a = w.admit(&m1).unwrap().unwrap();
        assert_eq!(a.path.joined(), "Dir/Foto.JPG");
        let b = w.admit(&m2).unwrap().unwrap();
        assert_eq!(
            b.path.joined(),
            "dir/foto (2).jpg",
            "en Windows no se pisa el primero"
        );
        assert!(b.path.renamed);
        let c = w.admit(&m3).unwrap().unwrap();
        assert_eq!(c.path.joined(), "DIR/FOTO (3).jpg");
        // En Linux ambos conviven, con aviso de portabilidad.
        let (u1, u2) = (EntryMeta::file("A.txt", 1), EntryMeta::file("a.txt", 1));
        let mut u = policy(Platform::Unix);
        u.admit(&u1).unwrap();
        let b = u.admit(&u2).unwrap().unwrap();
        assert_eq!(b.path.joined(), "a.txt");
        assert!(u.warnings.iter().any(|w| w.contains("mayúsculas")));
        // El mismo nombre exacto sustituye; carpeta contra archivo no.
        let (x1, x2) = (EntryMeta::file("x", 1), EntryMeta::file("x", 2));
        u.admit(&x1).unwrap();
        u.admit(&x2).unwrap();
        assert!(rejected(&mut u, &EntryMeta::dir("x")).contains("carpeta y archivo"));
    }

    #[test]
    fn avisa_de_los_nombres_que_windows_cambia() {
        let mut w = policy(Platform::Windows);
        let m = EntryMeta::file("nul.txt", 1);
        let e = w.admit(&m).unwrap().unwrap();
        assert_eq!(e.path.joined(), "_nul.txt");
        assert!(w.warnings[0].contains("Windows"));
    }
}

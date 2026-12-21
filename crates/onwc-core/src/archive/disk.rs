//! Extracción a disco confinada a una carpeta raíz.
//!
//! Defensas: ningún componente intermedio puede ser un enlace simbólico (no se escribe «a través»
//! de un enlace), los permisos se limitan a `rwx` de usuario/grupo/otros (sin setuid, setgid ni
//! sticky), los dispositivos no se crean y los enlaces duros solo apuntan a archivos ya extraídos.
use super::{
    policy::{SafeEntry, Sink},
    EntryKind,
};
use crate::error::{Error, Result};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{self, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::{Duration, UNIX_EPOCH},
};

pub struct DiskSink {
    root: PathBuf,
    /// Permisos de carpetas, que se aplican al final para no impedir escribir dentro.
    dir_modes: Vec<(PathBuf, u32)>,
    /// Archivos ya extraídos, por ruta limpia, para los enlaces duros.
    extracted: HashMap<String, PathBuf>,
    pub warnings: Vec<String>,
}

impl DiskSink {
    /// `root` debe existir y estar vacío (o ser una carpeta temporal propia).
    pub fn new(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            dir_modes: Vec::new(),
            extracted: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    fn unsafe_(e: &SafeEntry<'_>, why: &str) -> Error {
        Error::Unsafe {
            entry: e.meta.path.clone(),
            why: why.to_string(),
        }
    }

    /// Crea las carpetas intermedias una a una comprobando que ninguna es un enlace simbólico
    /// ni un archivo, y devuelve la ruta completa de la entrada.
    fn confined(&self, e: &SafeEntry<'_>) -> Result<PathBuf> {
        let mut cur = self.root.clone();
        let (last, dirs) = e
            .path
            .parts
            .split_last()
            .expect("la política descarta rutas vacías");
        for part in dirs {
            cur.push(part);
            match fs::symlink_metadata(&cur) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(Self::unsafe_(e, "pasa por un enlace simbólico"))
                }
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Err(Self::unsafe_(e, "un archivo ocupa el lugar de una carpeta")),
                Err(err) if err.kind() == io::ErrorKind::NotFound => fs::create_dir(&cur)?,
                Err(err) => return Err(err.into()),
            }
        }
        cur.push(last);
        Ok(cur)
    }

    /// Quita lo que haya en `dest` si es un archivo o un enlace; una carpeta no se sustituye.
    fn clear_for_file(e: &SafeEntry<'_>, dest: &Path) -> Result<()> {
        match fs::symlink_metadata(dest) {
            Ok(m) if m.is_dir() => Err(Self::unsafe_(e, "hay una carpeta con ese nombre")),
            Ok(_) => Ok(fs::remove_file(dest)?),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    }

    #[cfg(unix)]
    fn set_mode(path: &Path, mode: u32, dir: bool) -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        // Sin setuid/setgid/sticky, y el propietario siempre puede leer y escribir (y entrar).
        let m = (mode & 0o777) | if dir { 0o700 } else { 0o600 };
        fs::set_permissions(path, fs::Permissions::from_mode(m))
    }

    #[cfg(not(unix))]
    fn set_mode(_: &Path, _: u32, _: bool) -> io::Result<()> {
        Ok(())
    }

    fn write_file(&mut self, e: &SafeEntry<'_>, dest: &Path, data: &mut dyn Read) -> Result<()> {
        Self::clear_for_file(e, dest)?;
        let file = OpenOptions::new().write(true).create_new(true).open(dest)?;
        let mut w = BufWriter::with_capacity(64 * 1024, file);
        io::copy(data, &mut w)?;
        w.flush()?;
        let file = w.into_inner().map_err(|e| e.into_error())?;
        if let Some(t) = e.meta.mtime.filter(|t| *t >= 0) {
            if let Some(when) = UNIX_EPOCH.checked_add(Duration::from_secs(t as u64)) {
                let _ = file.set_modified(when);
            }
        }
        drop(file);
        if let Some(mode) = e.meta.mode {
            Self::set_mode(dest, mode, false)?;
        }
        Ok(())
    }

    fn make_symlink(&mut self, e: &SafeEntry<'_>, dest: &Path) -> Result<()> {
        Self::clear_for_file(e, dest)?;
        let target = e.meta.link_target.as_deref().unwrap_or("");
        #[cfg(unix)]
        let made = std::os::unix::fs::symlink(target, dest);
        #[cfg(windows)]
        let made = std::os::windows::fs::symlink_file(target.replace('/', "\\"), dest);
        #[cfg(not(any(unix, windows)))]
        let made: io::Result<()> = Err(io::Error::from(io::ErrorKind::Unsupported));
        if let Err(err) = made {
            // En Windows crear enlaces exige permisos especiales: se avisa y se sigue.
            self.warnings.push(format!(
                "«{}»: no se pudo crear el enlace simbólico ({err}); se omite",
                e.meta.path
            ));
        }
        Ok(())
    }

    fn make_hardlink(&mut self, e: &SafeEntry<'_>, dest: &Path) -> Result<()> {
        let key = e.hardlink.as_ref().map(|h| h.joined()).unwrap_or_default();
        let Some(src) = self.extracted.get(&key).cloned() else {
            return Err(Self::unsafe_(
                e,
                "enlace duro hacia un archivo que no está en el archivo comprimido",
            ));
        };
        Self::clear_for_file(e, dest)?;
        if fs::hard_link(&src, dest).is_err() {
            fs::copy(&src, dest)?; // sistemas sin enlaces duros: se copia
        }
        Ok(())
    }
}

impl Sink for DiskSink {
    fn entry(&mut self, e: &SafeEntry<'_>, data: &mut dyn Read) -> Result<()> {
        let dest = self.confined(e)?;
        match e.meta.kind {
            EntryKind::Dir => {
                match fs::symlink_metadata(&dest) {
                    Ok(m) if m.is_dir() => {}
                    Ok(_) => return Err(Self::unsafe_(e, "ya existe un archivo con ese nombre")),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => fs::create_dir(&dest)?,
                    Err(err) => return Err(err.into()),
                }
                if let Some(mode) = e.meta.mode {
                    self.dir_modes.push((dest, mode));
                }
            }
            EntryKind::File => {
                self.write_file(e, &dest, data)?;
                self.extracted.insert(e.path.joined(), dest);
            }
            EntryKind::Symlink => self.make_symlink(e, &dest)?,
            EntryKind::Hardlink => {
                self.make_hardlink(e, &dest)?;
                self.extracted.insert(e.path.joined(), dest);
            }
            EntryKind::Other => {}
        }
        Ok(())
    }

    fn finish(&mut self) -> Result<()> {
        // Las carpetas más profundas primero: un padre sin permiso de escritura no estorba.
        for (dir, mode) in std::mem::take(&mut self.dir_modes).into_iter().rev() {
            Self::set_mode(&dir, mode, true)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        policy::{transfer, Limits, Policy, Progress},
        ArchiveReader, EntryMeta, Platform,
    };
    use super::*;

    /// Lector sintético: permite probar ataques sin ningún formato real.
    struct Fake(Vec<(EntryMeta, Vec<u8>)>);

    impl ArchiveReader for Fake {
        fn visit(
            &mut self,
            f: &mut dyn FnMut(&EntryMeta, &mut dyn Read) -> Result<()>,
        ) -> Result<()> {
            for (m, d) in &self.0 {
                f(m, &mut &d[..])?;
            }
            Ok(())
        }
    }

    fn file(path: &str, data: &[u8]) -> (EntryMeta, Vec<u8>) {
        (EntryMeta::file(path, data.len() as u64), data.to_vec())
    }

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("onwc-disk-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(d.join("destino")).unwrap();
            Tmp(d)
        }
        fn dest(&self) -> PathBuf {
            self.0.join("destino")
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn extract(t: &Tmp, entries: Vec<(EntryMeta, Vec<u8>)>, platform: Platform) -> Result<()> {
        let mut sink = DiskSink::new(&t.dest());
        let mut policy = Policy::new(Limits::default(), platform);
        transfer(
            &mut Fake(entries),
            &mut sink,
            &mut policy,
            &Progress::default(),
        )
    }

    /// Todo lo que hay fuera de `destino` (nada debe aparecer ahí).
    fn outside(t: &Tmp) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(&t.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n != "destino")
            .collect();
        v.sort();
        v
    }

    #[test]
    fn extrae_estructura_contenido_y_fechas() {
        let t = Tmp::new("ok");
        let mut f = file("dir/sub/a.txt", b"hola");
        f.0.mtime = Some(1_000_000_000);
        extract(
            &t,
            vec![
                (EntryMeta::dir("dir/"), vec![]),
                f,
                file("b.bin", &[0, 1, 2]),
                file("vacio", b""),
            ],
            Platform::current(),
        )
        .unwrap();
        assert_eq!(fs::read(t.dest().join("dir/sub/a.txt")).unwrap(), b"hola");
        assert_eq!(fs::read(t.dest().join("b.bin")).unwrap(), [0, 1, 2]);
        assert_eq!(fs::read(t.dest().join("vacio")).unwrap(), b"");
        let m = fs::metadata(t.dest().join("dir/sub/a.txt"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            m.duration_since(UNIX_EPOCH).unwrap().as_secs(),
            1_000_000_000
        );
    }

    #[test]
    fn los_ataques_de_ruta_no_escriben_nada_fuera() {
        for (name, attack) in [
            ("zipslip", "../fuera.txt"),
            ("profundo", "a/../../fuera.txt"),
            ("absoluta", "/tmp/onwc-fuera.txt"),
            ("barra", "..\\fuera.txt"),
            ("unc", "\\\\srv\\x\\fuera.txt"),
        ] {
            for platform in [Platform::Unix, Platform::Windows] {
                let t = Tmp::new(name);
                let e = extract(
                    &t,
                    vec![file("antes.txt", b"1"), file(attack, b"malo")],
                    platform,
                )
                .unwrap_err();
                assert!(matches!(e, Error::Unsafe { .. }), "{attack}: {e}");
                assert_eq!(outside(&t), Vec::<String>::new(), "{attack} escribió fuera");
                assert!(!Path::new("/tmp/onwc-fuera.txt").exists());
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn no_se_escribe_a_traves_de_un_enlace() {
        // Entrada 1: enlace `l` → `..` (sale: rechazado). Variante válida: `l` → `sub` y luego `l/x`.
        let t = Tmp::new("enlace");
        let e = extract(
            &t,
            vec![
                (EntryMeta::symlink("l", ".."), vec![]),
                file("l/fuera.txt", b"malo"),
            ],
            Platform::Unix,
        )
        .unwrap_err();
        assert!(matches!(e, Error::Unsafe { .. }), "{e}");
        assert_eq!(outside(&t), Vec::<String>::new());

        let t = Tmp::new("enlace-interno");
        fs::create_dir_all(t.dest()).unwrap();
        let e = extract(
            &t,
            vec![
                (EntryMeta::dir("sub"), vec![]),
                (EntryMeta::symlink("l", "sub"), vec![]),
                file("l/x.txt", b"a traves"),
            ],
            Platform::Unix,
        )
        .unwrap_err();
        assert!(e.to_string().contains("enlace simbólico"), "{e}");
        assert!(!t.dest().join("sub/x.txt").exists());
        // El enlace interno en sí sí se crea.
        assert!(fs::symlink_metadata(t.dest().join("l"))
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn enlace_duro_a_archivo_ajeno_y_permisos_peligrosos() {
        use std::os::unix::fs::PermissionsExt;
        let t = Tmp::new("hardlink");
        let mut hl = EntryMeta::file("dup", 0);
        hl.kind = EntryKind::Hardlink;
        hl.link_target = Some("../../etc/passwd".into());
        let e = extract(&t, vec![(hl.clone(), vec![])], Platform::Unix).unwrap_err();
        assert!(matches!(e, Error::Unsafe { .. }));
        hl.link_target = Some("noexiste".into());
        assert!(extract(&Tmp::new("hardlink2"), vec![(hl, vec![])], Platform::Unix).is_err());

        let t = Tmp::new("modo");
        let mut f = file("suid", b"x");
        f.0.mode = Some(0o4755);
        let mut g = file("ejecutable", b"x");
        g.0.mode = Some(0o755);
        let mut z = file("cerrado", b"x");
        z.0.mode = Some(0o000);
        let mut d = EntryMeta::dir("solo-lectura");
        d.mode = Some(0o555);
        extract(
            &t,
            vec![(d, vec![]), file("solo-lectura/dentro", b"ok"), f, g, z],
            Platform::Unix,
        )
        .unwrap();
        let mode = |p: &str| fs::metadata(t.dest().join(p)).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode("suid"), 0o755, "se elimina el setuid");
        assert_eq!(mode("ejecutable"), 0o755);
        assert_eq!(mode("cerrado"), 0o600, "el propietario conserva acceso");
        assert_eq!(mode("solo-lectura"), 0o755 & 0o555 | 0o700);
        // Para poder limpiar el directorio de pruebas.
        fs::set_permissions(
            t.dest().join("solo-lectura"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    #[test]
    fn dispositivos_se_omiten_y_la_carpeta_y_el_archivo_no_chocan() {
        let t = Tmp::new("otros");
        let mut dev = EntryMeta::file("dev", 0);
        dev.kind = EntryKind::Other;
        extract(&t, vec![(dev, vec![]), file("ok", b"1")], Platform::Unix).unwrap();
        assert!(!t.dest().join("dev").exists() && t.dest().join("ok").exists());
        let t = Tmp::new("choque");
        let e = extract(&t, vec![file("a", b"1"), file("a/b", b"2")], Platform::Unix).unwrap_err();
        assert!(
            e.to_string().contains("ocupa el lugar de una carpeta"),
            "{e}"
        );
    }

    #[test]
    fn el_ultimo_duplicado_gana() {
        let t = Tmp::new("dup");
        extract(
            &t,
            vec![file("a", b"viejo"), file("a", b"nuevo")],
            Platform::Unix,
        )
        .unwrap();
        assert_eq!(fs::read(t.dest().join("a")).unwrap(), b"nuevo");
    }

    #[test]
    fn contenido_incompleto_o_excesivo_se_detecta() {
        // Declara 10 bytes y trae 3; y declara 2 y trae 5.
        let t = Tmp::new("tamano");
        let mut m = EntryMeta::file("corto", 10);
        m.size = 10;
        let e = extract(&t, vec![(m, b"abc".to_vec())], Platform::Unix).unwrap_err();
        assert!(e.to_string().contains("incompleto"), "{e}");
        let t = Tmp::new("tamano2");
        let mut m = EntryMeta::file("largo", 2);
        m.size = 2;
        let e = extract(&t, vec![(m, b"abcde".to_vec())], Platform::Unix).unwrap_err();
        assert!(matches!(e, Error::Unsafe { .. }), "{e}");
    }

    #[test]
    fn bomba_por_total_de_bytes_y_cancelacion() {
        let t = Tmp::new("bomba");
        let mut sink = DiskSink::new(&t.dest());
        let mut policy = Policy::new(
            Limits {
                max_total_bytes: 1000,
                ..Limits::default()
            },
            Platform::Unix,
        );
        // Declara poco pero entrega mucho (el lector miente): se corta por exceso del declarado.
        let mut liar = EntryMeta::file("mentira", 10);
        liar.size = 10;
        let e = transfer(
            &mut Fake(vec![(liar, vec![0u8; 5000])]),
            &mut sink,
            &mut policy,
            &Progress::default(),
        )
        .unwrap_err();
        assert!(matches!(e, Error::Unsafe { .. }), "{e}");
        // Total acumulado de varias entradas honestas.
        let mut policy = Policy::new(
            Limits {
                max_total_bytes: 1000,
                ..Limits::default()
            },
            Platform::Unix,
        );
        let t2 = Tmp::new("bomba2");
        let e = transfer(
            &mut Fake(
                (0..5)
                    .map(|i| file(&format!("f{i}"), &[0u8; 300]))
                    .collect(),
            ),
            &mut DiskSink::new(&t2.dest()),
            &mut policy,
            &Progress::default(),
        )
        .unwrap_err();
        assert!(e.to_string().contains("límite"), "{e}");
        // Cancelación.
        let t3 = Tmp::new("cancel");
        let progress = Progress::default();
        progress
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        let e = transfer(
            &mut Fake(vec![file("a", b"x")]),
            &mut DiskSink::new(&t3.dest()),
            &mut Policy::new(Limits::default(), Platform::Unix),
            &progress,
        )
        .unwrap_err();
        assert!(matches!(e, Error::Cancelled));
        assert!(!t3.dest().join("a").exists());
    }

    #[test]
    fn nombres_de_windows_se_extraen_con_nombre_seguro() {
        let t = Tmp::new("win");
        extract(
            &t,
            vec![
                file("nul.txt", b"1"),
                file("doc.txt:oculto", b"2"),
                file("fin.", b"3"),
            ],
            Platform::Windows,
        )
        .unwrap();
        let mut names: Vec<String> = fs::read_dir(t.dest())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["_nul.txt", "doc.txt_oculto", "fin"]);
    }
}

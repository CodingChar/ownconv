//! Operaciones con archivos del sistema, sin dependencias gráficas: abrir, mostrar en el
//! explorador, renombrar, borrar y portapapeles de archivos.
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

fn spawn(mut c: Command) -> io::Result<()> {
    let mut child = c
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Se recoge el proceso en segundo plano para no dejar zombis ni bloquear la interfaz.
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Abre un archivo o carpeta con la aplicación predeterminada del sistema.
pub fn open(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    let c = {
        let mut c = Command::new("explorer.exe");
        c.arg(path);
        c
    };
    #[cfg(not(windows))]
    let c = {
        let mut c = Command::new("xdg-open");
        c.arg(path);
        c
    };
    spawn(c)
}

/// Abre el explorador de archivos en la carpeta del archivo y, si el sistema lo permite, lo deja seleccionado.
pub fn reveal(path: &Path) -> io::Result<()> {
    if !path.exists() {
        // El archivo ya no está: lo mejor que se puede hacer es abrir su carpeta.
        return match path.parent() {
            Some(p) if p.is_dir() => open(p),
            _ => Err(io::Error::new(
                io::ErrorKind::NotFound,
                "la carpeta ya no existe",
            )),
        };
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("explorer.exe");
        // `explorer` exige este formato exacto y no tolera el entrecomillado que añade `arg`.
        c.raw_arg(format!("/select,\"{}\"", path.display()));
        spawn(c)
    }
    #[cfg(not(windows))]
    {
        let uri = file_uri(path);
        let path = path.to_path_buf();
        thread::spawn(move || {
            // Protocolo estándar de los exploradores de Linux (Nautilus, Dolphin, Nemo, Thunar…).
            let ok = Command::new("dbus-send")
                .args([
                    "--session",
                    "--print-reply",
                    "--dest=org.freedesktop.FileManager1",
                    "/org/freedesktop/FileManager1",
                    "org.freedesktop.FileManager1.ShowItems",
                ])
                .arg(format!("array:string:{uri}"))
                .arg("string:")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !ok {
                if let Some(dir) = path.parent() {
                    let _ = open(dir);
                }
            }
        });
        Ok(())
    }
}

/// `file://` con codificación porcentual de todo lo que no sea seguro.
/// (En Windows no se usa: el explorador recibe la ruta directamente.)
#[cfg_attr(windows, allow(dead_code))]
pub fn file_uri(path: &Path) -> String {
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        path.as_os_str().as_bytes().to_vec()
    };
    #[cfg(not(unix))]
    let bytes = path.to_string_lossy().replace('\\', "/").into_bytes();
    let mut s = String::from("file://");
    if !bytes.starts_with(b"/") {
        s.push('/');
    }
    for b in bytes {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                s.push(b as char)
            }
            // La unidad de Windows (`C:`) va tal cual.
            b':' if cfg!(windows) => s.push(':'),
            _ => s.push_str(&format!("%{b:02X}")),
        }
    }
    s
}

/// Cambia el nombre de un archivo dentro de su carpeta. Nunca pisa otro archivo.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    let name = new_name.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err("El nombre no es válido.".into());
    }
    if name
        .chars()
        .any(|c| c == '/' || c == '\\' || c == '\0' || (cfg!(windows) && "<>:\"|?*".contains(c)))
    {
        return Err("El nombre contiene caracteres no permitidos.".into());
    }
    let dest = path.with_file_name(name);
    if dest == path {
        return Ok(dest);
    }
    // Un enlace duro falla si el destino existe, así no hay carrera entre comprobar y renombrar.
    match fs::hard_link(path, &dest) {
        Ok(()) => fs::remove_file(path).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            return Err("Ya existe un archivo con ese nombre.".into())
        }
        Err(_) => {
            // Sistemas de archivos sin enlaces duros: comprobación normal.
            if dest.exists() {
                return Err("Ya existe un archivo con ese nombre.".into());
            }
            fs::rename(path, &dest).map_err(|e| e.to_string())?;
        }
    }
    Ok(dest)
}

/// Borra un archivo del disco (definitivo; la interfaz pide confirmación antes).
pub fn delete(path: &Path) -> io::Result<()> {
    if !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "no es un archivo",
        ));
    }
    fs::remove_file(path)
}

/// Rutas contenidas en un texto: una por línea, con o sin `file://`.
pub fn parse_paths(text: &str) -> Vec<PathBuf> {
    text.lines()
        .map(|l| l.trim().trim_matches(['"', '\'']))
        .filter(|l| !l.is_empty())
        .map(|l| match l.strip_prefix("file://") {
            Some(rest) => {
                let rest = rest.strip_prefix("localhost").unwrap_or(rest);
                let dec = percent_decode(rest);
                // `/C:/dir` → `C:/dir`
                match dec.as_bytes() {
                    [b'/', d, b':', ..] if d.is_ascii_alphabetic() => PathBuf::from(&dec[1..]),
                    _ => PathBuf::from(dec),
                }
            }
            None => PathBuf::from(l),
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            // Se trabaja con bytes: cortar el `str` aquí podría caer dentro de un carácter multibyte.
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Portapapeles del sistema (puede no estar disponible, por ejemplo sin pantalla).
pub struct Clip {
    inner: Option<arboard::Clipboard>,
}

impl Clip {
    pub fn new() -> Self {
        Self {
            inner: arboard::Clipboard::new().ok(),
        }
    }

    fn cb(&mut self) -> Result<&mut arboard::Clipboard, String> {
        self.inner
            .as_mut()
            .ok_or_else(|| "El portapapeles del sistema no está disponible.".to_string())
    }

    /// Deja los archivos en el portapapeles para pegarlos en el explorador u otra aplicación.
    pub fn copy_files(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        self.cb()?
            .set()
            .file_list(paths)
            .map_err(|e| format!("No se pudo copiar: {e}"))
    }

    pub fn copy_text(&mut self, text: &str) -> Result<(), String> {
        self.cb()?
            .set_text(text.to_string())
            .map_err(|e| format!("No se pudo copiar: {e}"))
    }

    pub fn text(&mut self) -> Option<String> {
        self.cb().ok()?.get_text().ok()
    }

    /// Archivos del portapapeles; si solo hay texto, las rutas que contenga.
    pub fn paste_files(&mut self) -> Result<Vec<PathBuf>, String> {
        let cb = self.cb()?;
        if let Ok(list) = cb.get().file_list() {
            if !list.is_empty() {
                return Ok(list);
            }
        }
        Ok(cb.get_text().map(|t| parse_paths(&t)).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("onwc-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn renombrar_no_pisa_y_valida() {
        let d = tmp("ren");
        fs::write(d.join("a.txt"), "A").unwrap();
        fs::write(d.join("b.txt"), "B").unwrap();
        assert!(rename(&d.join("a.txt"), "b.txt")
            .unwrap_err()
            .contains("Ya existe"));
        assert_eq!(fs::read_to_string(d.join("b.txt")).unwrap(), "B");
        assert!(rename(&d.join("a.txt"), "x/y.txt").is_err());
        assert!(rename(&d.join("a.txt"), "..").is_err());
        assert!(rename(&d.join("a.txt"), "  ").is_err());
        let nuevo = rename(&d.join("a.txt"), " ñandú.txt ").unwrap();
        assert_eq!(nuevo, d.join("ñandú.txt"));
        assert!(!d.join("a.txt").exists());
        assert_eq!(fs::read_to_string(&nuevo).unwrap(), "A");
        // Mismo nombre: no hace nada y no falla.
        assert_eq!(rename(&nuevo, "ñandú.txt").unwrap(), nuevo);
        assert!(nuevo.exists());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn borrar_solo_archivos() {
        let d = tmp("del");
        fs::write(d.join("a.txt"), "A").unwrap();
        assert!(delete(&d).is_err(), "una carpeta no se borra");
        delete(&d.join("a.txt")).unwrap();
        assert!(!d.join("a.txt").exists());
        assert!(delete(&d.join("a.txt")).is_err());
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn rutas_desde_texto_y_uris() {
        let t = "copy\nfile:///home/u/mi%20carpeta/a%C3%B1o.txt\n\n  \"/tmp/b.csv\"  \nfile://localhost/x/y.md\nfile:///C:/Users/a.txt\n";
        let p = parse_paths(t);
        assert_eq!(
            p,
            [
                PathBuf::from("copy"),
                PathBuf::from("/home/u/mi carpeta/año.txt"),
                PathBuf::from("/tmp/b.csv"),
                PathBuf::from("/x/y.md"),
                PathBuf::from("C:/Users/a.txt"),
            ]
        );
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(
            percent_decode("%ñ1"),
            "%ñ1",
            "no debe entrar en pánico con multibyte"
        );
    }

    #[cfg(unix)]
    #[test]
    fn uri_de_archivo_codifica_y_se_lee_de_vuelta() {
        let p = Path::new("/tmp/mi carpeta/a,ñ#1.txt");
        let u = file_uri(p);
        assert_eq!(u, "file:///tmp/mi%20carpeta/a%2C%C3%B1%231.txt");
        assert_eq!(parse_paths(&u), [p.to_path_buf()]);
    }
}

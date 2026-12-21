//! Reglas de nombres de entradas de archivos comprimidos, iguales en Linux y Windows.
//!
//! Son funciones puras que reciben la plataforma de destino como parámetro, de modo que las
//! reglas de Windows se prueban también en Linux (y al revés) en los dos CI.

/// Sistema de archivos donde se va a escribir.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Unix,
    Windows,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Unix
        }
    }
}

/// Por qué se rechaza una ruta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    Empty,
    Nul,
    Absolute,
    Traversal,
    TooDeep,
    NameTooLong,
}

impl Reject {
    pub fn message(self) -> &'static str {
        match self {
            Reject::Empty => "nombre vacío",
            Reject::Nul => "el nombre contiene un carácter nulo",
            Reject::Absolute => "ruta absoluta (el destino de una entrada debe ser relativo)",
            Reject::Traversal => "la ruta contiene «..» y saldría de la carpeta de destino",
            Reject::TooDeep => "ruta con demasiados niveles de carpetas",
            Reject::NameTooLong => "un nombre de la ruta supera los 255 caracteres",
        }
    }
}

/// Ruta limpia: componentes sin separadores, sin `.` ni `..`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafePath {
    pub parts: Vec<String>,
    /// `true` si se tuvo que cambiar algún nombre para que el sistema de destino lo admita.
    pub renamed: bool,
}

impl SafePath {
    /// Ruta con `/` como separador (como se guarda dentro de un archivo comprimido).
    pub fn joined(&self) -> String {
        self.parts.join("/")
    }
}

const WIN_BAD: &[char] = &['<', '>', ':', '"', '|', '?', '*'];

/// ¿Es `stem` un nombre de dispositivo reservado en Windows (CON, NUL, COM1…, COM¹…)?
fn is_reserved(stem: &str) -> bool {
    let up = stem.trim_end_matches([' ', '.']).to_uppercase();
    match up.as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        s => {
            let mut it = s.chars();
            let head: String = it.by_ref().take(3).collect();
            let rest: Vec<char> = it.collect();
            (head == "COM" || head == "LPT")
                && rest.len() == 1
                && matches!(rest[0], '1'..='9' | '¹' | '²' | '³')
        }
    }
}

/// Adapta un componente a Windows: sustituye lo prohibido, quita punto o espacio final y evita
/// los nombres de dispositivo. Devuelve el nombre y si hubo cambios.
fn windows_component(part: &str) -> (String, bool) {
    let mut changed = false;
    let mut s: String = part
        .chars()
        .map(|c| {
            if WIN_BAD.contains(&c) || (c as u32) < 32 {
                changed = true;
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = s.trim_end_matches([' ', '.']).len();
    if trimmed != s.len() {
        changed = true;
        s.truncate(trimmed);
        if s.is_empty() {
            s.push('_');
        }
    }
    // Un nombre reservado lo es aunque lleve extensión: se mira lo que hay antes del primer punto.
    if is_reserved(s.split('.').next().unwrap_or("")) {
        changed = true;
        s.insert(0, '_');
    }
    (s, changed)
}

/// Normaliza una ruta de entrada para extraerla en `platform`.
///
/// Las barras invertidas se tratan como separador en las dos plataformas, de modo que un mismo
/// archivo se extrae igual en Linux y en Windows. Una ruta `.` o `./` (la raíz) devuelve cero
/// componentes: quien llama decide si la ignora (carpeta) o la rechaza (archivo).
pub fn sanitize(raw: &str, platform: Platform, max_depth: usize) -> Result<SafePath, Reject> {
    if raw.contains('\0') {
        return Err(Reject::Nul);
    }
    let unified = raw.replace('\\', "/");
    if unified.starts_with('/') {
        return Err(Reject::Absolute); // también cubre `\\servidor\…` y `\\?\…`
    }
    let mut parts: Vec<String> = Vec::new();
    let mut renamed = false;
    for (i, c) in unified.split('/').enumerate() {
        match c {
            "" | "." => continue,
            ".." => return Err(Reject::Traversal),
            _ => {}
        }
        let b = c.as_bytes();
        if i == 0 && platform == Platform::Windows && b.len() >= 2 && b[1] == b':' {
            // `C:` o `C:x` como primer componente: letra de unidad en Windows.
            if b[0].is_ascii_alphabetic() {
                return Err(Reject::Absolute);
            }
        }
        if c.len() > 255 {
            return Err(Reject::NameTooLong);
        }
        if platform == Platform::Windows {
            let (name, changed) = windows_component(c);
            renamed |= changed;
            parts.push(name);
        } else {
            parts.push(c.to_string());
        }
    }
    if parts.len() > max_depth {
        return Err(Reject::TooDeep);
    }
    if raw.is_empty() {
        return Err(Reject::Empty);
    }
    Ok(SafePath { parts, renamed })
}

/// ¿Se podría extraer `raw` tal cual en Windows? Sirve para avisar al crear un archivo en Linux
/// que no se extraerá igual en Windows.
pub fn windows_safe(raw: &str) -> bool {
    matches!(sanitize(raw, Platform::Windows, usize::MAX), Ok(p) if !p.renamed)
}

/// Comprueba que el destino de un enlace simbólico, resuelto desde la carpeta de la entrada,
/// no sale de la raíz de extracción. Es un análisis de texto: no toca el disco.
pub fn symlink_stays_inside(entry_parts: &[String], target: &str, platform: Platform) -> bool {
    if target.contains('\0') {
        return false;
    }
    let t = target.replace('\\', "/");
    if t.starts_with('/') {
        return false;
    }
    let first = t.split('/').next().unwrap_or("");
    if platform == Platform::Windows && first.contains(':') {
        return false;
    }
    let mut stack: Vec<&str> = entry_parts
        .split_last()
        .map(|(_, dir)| dir.iter().map(String::as_str).collect())
        .unwrap_or_default();
    for c in t.split('/') {
        match c {
            "" | "." => {}
            ".." => {
                if stack.pop().is_none() {
                    return false;
                }
            }
            c => stack.push(c),
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use Platform::{Unix, Windows};

    fn ok(raw: &str, p: Platform) -> Vec<String> {
        sanitize(raw, p, 64).unwrap().parts
    }

    #[test]
    fn rutas_normales_y_normalizacion() {
        assert_eq!(ok("a/b/c.txt", Unix), ["a", "b", "c.txt"]);
        assert_eq!(ok("./a//b/./c", Unix), ["a", "b", "c"]);
        assert_eq!(
            ok("a\\b\\c", Unix),
            ["a", "b", "c"],
            "la barra invertida separa en ambos"
        );
        assert_eq!(ok("a\\b\\c", Windows), ["a", "b", "c"]);
        assert!(ok("./", Unix).is_empty() && ok(".", Windows).is_empty());
        assert_eq!(ok("café/ñandú.txt", Windows), ["café", "ñandú.txt"]);
    }

    #[test]
    fn ataques_de_ruta_se_rechazan_en_las_dos_plataformas() {
        for p in [Unix, Windows] {
            for (raw, why) in [
                ("../x", Reject::Traversal),
                ("a/../../x", Reject::Traversal),
                ("a/b/..", Reject::Traversal),
                ("..\\x", Reject::Traversal),
                ("/etc/passwd", Reject::Absolute),
                ("\\\\servidor\\c$\\x", Reject::Absolute),
                ("\\\\?\\C:\\x", Reject::Absolute),
                ("a\0b", Reject::Nul),
                ("", Reject::Empty),
            ] {
                assert_eq!(sanitize(raw, p, 64), Err(why), "{raw:?} en {p:?}");
            }
        }
        assert_eq!(
            sanitize("C:\\Windows\\x", Windows, 64),
            Err(Reject::Absolute)
        );
        assert_eq!(sanitize("c:x", Windows, 64), Err(Reject::Absolute));
        // En Linux «C:» es un nombre de carpeta válido.
        assert_eq!(ok("C:/x", Unix), ["C:", "x"]);
    }

    #[test]
    fn limites_de_profundidad_y_de_nombre() {
        let deep = vec!["d"; 65].join("/");
        assert_eq!(sanitize(&deep, Unix, 64), Err(Reject::TooDeep));
        assert!(sanitize(&vec!["d"; 64].join("/"), Unix, 64).is_ok());
        assert_eq!(
            sanitize(&"n".repeat(256), Unix, 64),
            Err(Reject::NameTooLong)
        );
        assert!(sanitize(&"n".repeat(255), Unix, 64).is_ok());
    }

    #[test]
    fn windows_renombra_lo_prohibido() {
        let w = |s: &str| sanitize(s, Windows, 64).unwrap();
        assert_eq!(w("a<b>c.txt").parts, ["a_b_c.txt"]);
        assert!(w("a<b>c.txt").renamed);
        assert_eq!(w("a?b*c|d\"e").parts, ["a_b_c_d_e"]);
        // Flujos alternativos de NTFS: `archivo.txt:oculto` no puede crear un flujo.
        assert_eq!(w("doc.txt:payload.exe").parts, ["doc.txt_payload.exe"]);
        assert_eq!(w("nombre.").parts, ["nombre"]);
        assert_eq!(w("nombre  ").parts, ["nombre"]);
        assert_eq!(w("...").parts, ["_"]);
        assert_eq!(w("tab\tchar").parts, ["tab_char"]);
        assert!(!w("normal.txt").renamed);
        // En Linux esos nombres son legales y se conservan.
        assert_eq!(ok("a<b>:c", Unix), ["a<b>:c"]);
    }

    #[test]
    fn windows_nombres_de_dispositivo_incluidos_superindices_y_con_extension() {
        let w = |s: &str| sanitize(s, Windows, 64).unwrap();
        for name in [
            "CON",
            "con",
            "PRN",
            "AUX",
            "NUL",
            "COM1",
            "COM9",
            "LPT1",
            "LPT9",
            "COM¹",
            "COM²",
            "COM³",
            "LPT¹",
            "LPT²",
            "LPT³",
            "NUL.txt",
            "NUL.tar.gz",
            "aux.log",
            "Com3.dat",
        ] {
            let r = w(name);
            assert!(
                r.renamed && r.parts[0].starts_with('_'),
                "{name} → {:?}",
                r.parts
            );
        }
        for name in [
            "COM0", "COM10", "CONSOLE", "NULO", "LPT", "COM", "a.CON", "xCON",
        ] {
            assert!(!w(name).renamed, "{name} no es un nombre reservado");
        }
        assert_eq!(w("dir/NUL/x").parts, ["dir", "_NUL", "x"]);
    }

    #[test]
    fn aviso_de_portabilidad_a_windows() {
        assert!(windows_safe("a/b.txt"));
        assert!(!windows_safe("a/b:c"));
        assert!(!windows_safe("nul.txt"));
        assert!(!windows_safe("fin."));
    }

    #[test]
    fn enlaces_simbolicos_solo_dentro_del_destino() {
        let p = |s: &str| s.split('/').map(String::from).collect::<Vec<_>>();
        assert!(symlink_stays_inside(&p("a/l"), "x", Unix));
        assert!(symlink_stays_inside(&p("a/b/l"), "../x", Unix));
        assert!(symlink_stays_inside(&p("a/b/l"), "../../x", Unix));
        assert!(!symlink_stays_inside(&p("a/b/l"), "../../../x", Unix));
        assert!(!symlink_stays_inside(&p("l"), "..", Unix));
        assert!(!symlink_stays_inside(&p("l"), "/etc/passwd", Unix));
        assert!(!symlink_stays_inside(&p("a/l"), "\\\\srv\\x", Windows));
        assert!(!symlink_stays_inside(&p("a/l"), "C:\\x", Windows));
        assert!(!symlink_stays_inside(&p("a/l"), "b/../../../x", Unix));
    }
}

//! Integración con el explorador de archivos: «Extraer con OwnConv…» en archivos y
//! «Comprimir con OwnConv…» en archivos y carpetas, en el menú contextual. Todo es por usuario, sin permisos de administrador, y se puede quitar.
//!
//! - Linux: Dolphin (servicemenu), Nautilus y Caja (scripts), Nemo (acción) y Thunar (acción personalizada).
//! - Windows: claves bajo `HKCU\Software\Classes\SystemFileAssociations` (menú clásico;
//!   en Windows 11 aparece en «Mostrar más opciones»).
use onwc_core::{Error, Format, Result};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const LABEL: &str = "Extraer con OwnConv…";
/// Entrada para archivos y carpetas: la interfaz se abre preguntando nombre y formato.
pub const PACK_LABEL: &str = "Comprimir con OwnConv…";
/// Argumento con el que la interfaz abre directamente «Comprimir en un archivo».
pub const PACK_FLAG: &str = "--comprimir";

/// Extensiones de archivos comprimidos: también llevan la entrada en Windows.
const ARCHIVE_EXTENSIONS: &[&str] = &[
    "zip", "7z", "rar", "tar", "gz", "tgz", "bz2", "tbz2", "xz", "txz", "zst", "tzst",
];
const MARK: &str = "onwc";

fn io(e: std::io::Error, what: &Path) -> Error {
    Error::Invalid(format!("{}: {e}", what.display()))
}

fn all_extensions() -> Vec<&'static str> {
    let mut v: Vec<&str> = Format::ALL
        .iter()
        .flat_map(|f| f.extensions().iter().copied())
        .collect();
    for e in ARCHIVE_EXTENSIONS {
        if !v.contains(e) {
            v.push(e);
        }
    }
    v
}

// -------------------------------------------------------------------- Linux

/// Cita un argumento para `Exec=` de un archivo .desktop.
fn exec_quote(p: &str) -> String {
    let mut s = String::from("\"");
    for c in p.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('"');
    s
}

fn sh_quote(p: &str) -> String {
    format!("'{}'", p.replace('\'', "'\\''"))
}

pub fn dolphin_desktop(gui: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Service\nMimeType=all/allfiles;\nActions=onwcExtract;\nX-KDE-Priority=TopLevel\n\n\
         [Desktop Action onwcExtract]\nName={LABEL}\nIcon=document-save-as\nExec={} %F\n",
        exec_quote(gui)
    )
}

/// Servicio de Dolphin para comprimir archivos y carpetas.
pub fn dolphin_pack_desktop(gui: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Service\nMimeType=all/allfiles;inode/directory;\nActions=onwcPack;\nX-KDE-Priority=TopLevel\n\n\
         [Desktop Action onwcPack]\nName={PACK_LABEL}\nIcon=archive-insert\nExec={} {PACK_FLAG} %F\n",
        exec_quote(gui)
    )
}

/// Acción de Nemo para comprimir archivos y carpetas.
pub fn nemo_pack_action(gui: &str) -> String {
    format!(
        "[Nemo Action]\nName={PACK_LABEL}\nComment=Comprimir con OwnConv\nExec={} {PACK_FLAG} %F\nIcon-Name=archive-insert\nSelection=NotNone\nExtensions=any;\n",
        exec_quote(gui)
    )
}

pub fn nemo_action(gui: &str) -> String {
    format!(
        "[Nemo Action]\nName={LABEL}\nComment=Convertir con OwnConv\nExec={} %F\nIcon-Name=document-save-as\nSelection=NotNone\nExtensions=any;\n",
        exec_quote(gui)
    )
}

pub fn script(gui: &str) -> String {
    format!(
        "#!/bin/sh\n# Instalado por OwnConv (onwc shell install)\nexec {} \"$@\"\n",
        sh_quote(gui)
    )
}

/// Script de Nautilus y Caja que abre la interfaz pidiendo nombre y formato.
pub fn pack_script(gui: &str) -> String {
    format!(
        "#!/bin/sh\n# Instalado por OwnConv (onwc shell install)\nexec {} {PACK_FLAG} \"$@\"\n",
        sh_quote(gui)
    )
}

fn thunar_block(gui: &str) -> String {
    let cmd = gui
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let files = format!(
        "<action>\n\t<icon>document-save-as</icon>\n\t<name>{LABEL}</name>\n\t<unique-id>1700000000000000-1-{MARK}</unique-id>\n\t<command>\"{cmd}\" %F</command>\n\t<description>Convertir con OwnConv</description>\n\t<patterns>*</patterns>\n\t<other-files/>\n\t<text-files/>\n\t<image-files/>\n\t<audio-files/>\n\t<video-files/>\n</action>\n"
    );
    let dirs = format!(
        "<action>\n\t<icon>archive-insert</icon>\n\t<name>{PACK_LABEL}</name>\n\t<unique-id>1700000000000001-2-{MARK}</unique-id>\n\t<command>\"{cmd}\" {PACK_FLAG} %F</command>\n\t<description>Comprimir con OwnConv</description>\n\t<patterns>*</patterns>\n\t<directories/>\n\t<other-files/>\n\t<text-files/>\n\t<image-files/>\n\t<audio-files/>\n\t<video-files/>\n</action>\n"
    );
    files + &dirs
}

pub fn thunar_add(existing: Option<&str>, gui: &str) -> String {
    let base = thunar_remove(
        existing.unwrap_or("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n</actions>\n"),
    );
    match base.rfind("</actions>") {
        Some(i) => format!("{}{}{}", &base[..i], thunar_block(gui), &base[i..]),
        None => format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n{}</actions>\n",
            thunar_block(gui)
        ),
    }
}

pub fn thunar_remove(xml: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    while let Some(s) = rest.find("<action>") {
        let Some(e) = rest[s..].find("</action>") else {
            break;
        };
        let end = s + e + "</action>".len();
        if rest[s..end].contains(&format!("-{MARK}</unique-id>")) {
            out.push_str(&rest[..s]);
            // Quita también el salto de línea que seguía al bloque.
            rest = rest[end..].strip_prefix('\n').unwrap_or(&rest[end..]);
        } else {
            out.push_str(&rest[..end]);
            rest = &rest[end..];
        }
    }
    out.push_str(rest);
    out
}

pub struct LinuxPaths {
    pub dolphin: PathBuf,
    pub dolphin_pack: PathBuf,
    pub nautilus: PathBuf,
    pub nautilus_pack: PathBuf,
    pub caja: PathBuf,
    pub caja_pack: PathBuf,
    pub nemo: PathBuf,
    pub nemo_pack: PathBuf,
    pub thunar: PathBuf,
}

impl LinuxPaths {
    pub fn new(home: &Path) -> Self {
        let share = home.join(".local/share");
        Self {
            dolphin: share.join("kio/servicemenus/onwc.desktop"),
            dolphin_pack: share.join("kio/servicemenus/onwc-pack.desktop"),
            nautilus: share.join("nautilus/scripts").join(LABEL),
            nautilus_pack: share.join("nautilus/scripts").join(PACK_LABEL),
            caja: home.join(".config/caja/scripts").join(LABEL),
            caja_pack: home.join(".config/caja/scripts").join(PACK_LABEL),
            nemo: share.join("nemo/actions/onwc.nemo_action"),
            nemo_pack: share.join("nemo/actions/onwc-pack.nemo_action"),
            thunar: home.join(".config/Thunar/uca.xml"),
        }
    }
}

fn write_file(p: &Path, content: &str, exec: bool) -> Result<()> {
    if let Some(d) = p.parent() {
        fs::create_dir_all(d).map_err(|e| io(e, d))?;
    }
    fs::write(p, content).map_err(|e| io(e, p))?;
    #[cfg(unix)]
    if exec {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(p, fs::Permissions::from_mode(0o755)).map_err(|e| io(e, p))?;
    }
    let _ = exec;
    Ok(())
}

/// Instala la entrada en los gestores de archivos indicados; devuelve los archivos escritos.
pub fn install_linux(home: &Path, gui: &Path, managers: &[&str]) -> Result<Vec<PathBuf>> {
    let gui = gui
        .to_str()
        .ok_or_else(|| Error::Invalid("la ruta del programa no es UTF-8".into()))?;
    let p = LinuxPaths::new(home);
    let mut done = Vec::new();
    let mut put = |path: &Path, content: String, exec: bool| -> Result<()> {
        write_file(path, &content, exec)?;
        done.push(path.to_path_buf());
        Ok(())
    };
    for m in managers {
        match *m {
            "dolphin" => {
                put(&p.dolphin, dolphin_desktop(gui), false)?;
                put(&p.dolphin_pack, dolphin_pack_desktop(gui), false)?;
            }
            "nautilus" => {
                put(&p.nautilus, script(gui), true)?;
                put(&p.nautilus_pack, pack_script(gui), true)?;
            }
            "caja" => {
                put(&p.caja, script(gui), true)?;
                put(&p.caja_pack, pack_script(gui), true)?;
            }
            "nemo" => {
                put(&p.nemo, nemo_action(gui), false)?;
                put(&p.nemo_pack, nemo_pack_action(gui), false)?;
            }
            "thunar" => {
                let old = fs::read_to_string(&p.thunar).ok();
                put(&p.thunar, thunar_add(old.as_deref(), gui), false)?;
            }
            other => {
                return Err(Error::Invalid(format!(
                    "gestor de archivos desconocido: {other}"
                )))
            }
        }
    }
    Ok(done)
}

/// Quita lo instalado por `install_linux`; solo toca archivos y bloques propios.
pub fn uninstall_linux(home: &Path) -> Result<Vec<PathBuf>> {
    let p = LinuxPaths::new(home);
    let mut gone = Vec::new();
    for f in [
        &p.dolphin,
        &p.dolphin_pack,
        &p.nautilus,
        &p.nautilus_pack,
        &p.caja,
        &p.caja_pack,
        &p.nemo,
        &p.nemo_pack,
    ] {
        if f.exists() {
            fs::remove_file(f).map_err(|e| io(e, f))?;
            gone.push(f.clone());
        }
    }
    if let Ok(xml) = fs::read_to_string(&p.thunar) {
        let new = thunar_remove(&xml);
        if new != xml {
            fs::write(&p.thunar, new).map_err(|e| io(e, &p.thunar))?;
            gone.push(p.thunar.clone());
        }
    }
    Ok(gone)
}

/// Gestores de archivos que parecen estar instalados (por su ejecutable en `PATH`).
pub fn detect_managers(path_var: &str) -> Vec<&'static str> {
    let has = |exe: &str| std::env::split_paths(path_var).any(|d| d.join(exe).is_file());
    [
        ("dolphin", "dolphin"),
        ("nautilus", "nautilus"),
        ("caja", "caja"),
        ("nemo", "nemo"),
        ("thunar", "thunar"),
    ]
    .iter()
    .filter(|(_, exe)| has(exe))
    .map(|(m, _)| *m)
    .collect()
}

// ------------------------------------------------------------------ Windows

fn reg_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Contenido de un archivo .reg que añade (o quita) la entrada para cada extensión y, para
/// cualquier archivo y las carpetas, «Comprimir con OwnConv…».
pub fn windows_reg(gui: &str, exts: &[&str], install: bool) -> String {
    let mut s = String::from("Windows Registry Editor Version 5.00\r\n\r\n");
    for e in exts {
        let key = format!(
            "HKEY_CURRENT_USER\\Software\\Classes\\SystemFileAssociations\\.{e}\\shell\\OwnConv"
        );
        if install {
            s.push_str(&format!(
                "[{key}]\r\n@=\"{LABEL}\"\r\n\"Icon\"=\"{},0\"\r\n\"MultiSelectModel\"=\"Single\"\r\n\r\n[{key}\\command]\r\n@=\"\\\"{}\\\" \\\"%1\\\"\"\r\n\r\n",
                reg_escape(gui),
                reg_escape(gui)
            ));
        } else {
            s.push_str(&format!("[-{key}]\r\n\r\n"));
        }
    }
    for key in [
        "HKEY_CURRENT_USER\\Software\\Classes\\Directory\\shell\\OwnConv",
        "HKEY_CURRENT_USER\\Software\\Classes\\*\\shell\\OwnConvPack",
    ] {
        if install {
            s.push_str(&format!(
                "[{key}]\r\n@=\"{PACK_LABEL}\"\r\n\"Icon\"=\"{},0\"\r\n\"MultiSelectModel\"=\"Single\"\r\n\r\n[{key}\\command]\r\n@=\"\\\"{}\\\" {PACK_FLAG} \\\"%1\\\"\"\r\n\r\n",
                reg_escape(gui),
                reg_escape(gui)
            ));
        } else {
            s.push_str(&format!("[-{key}]\r\n\r\n"));
        }
    }
    s
}

fn utf16le_bom(s: &str) -> Vec<u8> {
    let mut v = vec![0xFF, 0xFE];
    for u in s.encode_utf16() {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v
}

fn run_reg_import(content: &str) -> Result<()> {
    let tmp = std::env::temp_dir().join(format!("onwc-shell-{}.reg", std::process::id()));
    fs::write(&tmp, utf16le_bom(content)).map_err(|e| io(e, &tmp))?;
    let out = std::process::Command::new("reg")
        .arg("import")
        .arg(&tmp)
        .output();
    let _ = fs::remove_file(&tmp);
    match out {
        Ok(o) if o.status.success() => Ok(()),
        Ok(o) => Err(Error::Invalid(format!(
            "reg import falló: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ))),
        Err(e) => Err(Error::Invalid(format!("no se pudo ejecutar reg.exe: {e}"))),
    }
}

// --------------------------------------------------------------- Entrada común

/// Ruta de la interfaz gráfica: el ejecutable `onwc-gui` junto al actual.
pub fn gui_path() -> Result<PathBuf> {
    let exe = std::env::current_exe()
        .map_err(|e| Error::Invalid(format!("no se conoce la ruta del programa: {e}")))?;
    let name = if cfg!(windows) {
        "onwc-gui.exe"
    } else {
        "onwc-gui"
    };
    let p = exe.with_file_name(name);
    if p.is_file() {
        Ok(p)
    } else {
        Err(Error::Invalid(format!(
            "no se encuentra {} junto a onwc",
            p.display()
        )))
    }
}

pub fn install(all_managers: bool) -> Result<Vec<String>> {
    let gui = gui_path()?;
    if cfg!(windows) {
        let exts = all_extensions();
        run_reg_import(&windows_reg(gui.to_str().unwrap_or_default(), &exts, true))?;
        return Ok(vec![format!(
            "HKCU\\Software\\Classes\\SystemFileAssociations\\*\\shell\\OwnConv ({} extensiones)",
            exts.len()
        )]);
    }
    let home = PathBuf::from(
        std::env::var_os("HOME").ok_or_else(|| Error::Invalid("HOME no está definido".into()))?,
    );
    let managers: Vec<&str> = if all_managers {
        vec!["dolphin", "nautilus", "caja", "nemo", "thunar"]
    } else {
        detect_managers(&std::env::var("PATH").unwrap_or_default())
    };
    if managers.is_empty() {
        return Err(Error::Invalid(
            "no se encontró ningún gestor de archivos compatible; use --all para instalar en todos"
                .into(),
        ));
    }
    Ok(install_linux(&home, &gui, &managers)?
        .into_iter()
        .map(|p| p.display().to_string())
        .collect())
}

pub fn uninstall() -> Result<Vec<String>> {
    if cfg!(windows) {
        let exts = all_extensions();
        run_reg_import(&windows_reg("", &exts, false))?;
        return Ok(vec!["entradas del registro eliminadas".into()]);
    }
    let home = PathBuf::from(
        std::env::var_os("HOME").ok_or_else(|| Error::Invalid("HOME no está definido".into()))?,
    );
    Ok(uninstall_linux(&home)?
        .into_iter()
        .map(|p| p.display().to_string())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contenidos_linux() {
        let d = dolphin_desktop("/opt/own conv/onwc-gui");
        assert!(d.contains("Exec=\"/opt/own conv/onwc-gui\" %F"));
        assert!(d.contains("Name=Extraer con OwnConv…"));
        assert_eq!(script("/a/it's/gui"), "#!/bin/sh\n# Instalado por OwnConv (onwc shell install)\nexec '/a/it'\\''s/gui' \"$@\"\n");
        assert!(nemo_action("/x/gui").contains("Exec=\"/x/gui\" %F"));
        let dp = dolphin_pack_desktop("/x/gui");
        assert!(
            dp.contains("MimeType=all/allfiles;inode/directory;")
                && dp.contains("Name=Comprimir con OwnConv…")
                && dp.contains("Exec=\"/x/gui\" --comprimir %F")
        );
        let np = nemo_pack_action("/x/gui");
        assert!(np.contains("Extensions=any;") && np.contains("--comprimir %F"));
        assert!(pack_script("/x/gui").contains("exec '/x/gui' --comprimir \"$@\""));
    }

    #[test]
    fn thunar_agrega_y_quita_sin_tocar_lo_ajeno() {
        let ajeno = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<actions>\n<action>\n\t<name>Otra</name>\n\t<unique-id>123-1</unique-id>\n</action>\n</actions>\n";
        let con = thunar_add(Some(ajeno), "/x/onwc-gui");
        assert!(con.contains("Extraer con OwnConv") && con.contains("<name>Otra</name>"));
        assert!(con.contains("Comprimir con OwnConv") && con.contains("<directories/>"));
        assert!(con.contains("\" --comprimir %F</command>"));
        let pack = &con[con.find("archive-insert").unwrap()..];
        assert!(
            pack.contains("<other-files/>"),
            "también para archivos sueltos"
        );
        // Reinstalar no duplica.
        assert_eq!(
            thunar_add(Some(&con), "/x/onwc-gui")
                .matches("-onwc</unique-id>")
                .count(),
            2
        );
        assert_eq!(thunar_remove(&con), ajeno);
        assert!(thunar_add(None, "/x/g").contains("<actions>"));
    }

    #[test]
    fn registro_de_windows() {
        let r = windows_reg(
            "C:\\Program Files\\OwnConv\\onwc-gui.exe",
            &["docx", "pdf"],
            true,
        );
        assert!(r.starts_with("Windows Registry Editor Version 5.00\r\n"));
        assert!(r.contains("[HKEY_CURRENT_USER\\Software\\Classes\\SystemFileAssociations\\.docx\\shell\\OwnConv\\command]"));
        assert!(
            r.contains("@=\"\\\"C:\\\\Program Files\\\\OwnConv\\\\onwc-gui.exe\\\" \\\"%1\\\"\"")
        );
        assert!(r.contains(
            "[HKEY_CURRENT_USER\\Software\\Classes\\Directory\\shell\\OwnConv\\command]"
        ));
        assert!(r.contains("@=\"Comprimir con OwnConv…\""));
        assert!(
            r.contains("[HKEY_CURRENT_USER\\Software\\Classes\\*\\shell\\OwnConvPack\\command]")
        );
        assert!(r.contains("onwc-gui.exe\\\" --comprimir \\\"%1\\\"\""));
        let q = windows_reg("", &["pdf"], false);
        assert!(q.contains("[-HKEY_CURRENT_USER\\Software\\Classes\\Directory\\shell\\OwnConv]"));
        assert!(q.contains("[-HKEY_CURRENT_USER\\Software\\Classes\\*\\shell\\OwnConvPack]"));
        assert!(q.contains(
            "[-HKEY_CURRENT_USER\\Software\\Classes\\SystemFileAssociations\\.pdf\\shell\\OwnConv]"
        ));
        assert_eq!(&utf16le_bom("A")[..4], &[0xFF, 0xFE, b'A', 0]);
    }

    #[test]
    fn instala_y_desinstala_en_un_home_de_prueba() {
        let home = std::env::temp_dir().join(format!("onwc-shell-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let gui = Path::new("/opt/onwc/onwc-gui");
        let files = install_linux(
            &home,
            gui,
            &["dolphin", "nautilus", "nemo", "thunar", "caja"],
        )
        .unwrap();
        assert_eq!(files.len(), 9, "dos entradas por gestor, salvo Thunar");
        let p = LinuxPaths::new(&home);
        assert!(fs::read_to_string(&p.dolphin).unwrap().contains("onwc-gui"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&p.nautilus).unwrap().permissions().mode() & 0o111,
                0o111
            );
        }
        assert_eq!(uninstall_linux(&home).unwrap().len(), 9);
        assert!(!p.dolphin.exists() && !p.nemo.exists() && !p.dolphin_pack.exists());
        assert!(!fs::read_to_string(&p.thunar).unwrap().contains("OwnConv"));
        assert!(install_linux(&home, gui, &["raro"]).is_err());
        fs::remove_dir_all(home).unwrap();
    }
}

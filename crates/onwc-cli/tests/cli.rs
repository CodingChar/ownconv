use std::{fs, path::PathBuf, process::Command};

fn onwc() -> Command {
    Command::new(env!("CARGO_BIN_EXE_onwc"))
}

fn tmpdir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("onwc-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn convierte_csv_a_json_y_no_sobrescribe() {
    let d = tmpdir("json");
    fs::write(d.join("t.csv"), "id,n\n007,ñ\n").unwrap();
    let st = onwc()
        .args(["convert", "-q", "--to", "json"])
        .arg(d.join("t.csv"))
        .status()
        .unwrap();
    assert!(st.success());
    let j = fs::read_to_string(d.join("t.json")).unwrap();
    assert!(j.contains("\"007\"") && j.contains("ñ"));
    // Segunda vez: ya existe, falla sin tocar el archivo.
    let out = onwc()
        .args(["convert", "-q", "--to", "json"])
        .arg(d.join("t.csv"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("ya existe"));
    let st = onwc()
        .args(["convert", "-q", "--force", "--to", "json"])
        .arg(d.join("t.csv"))
        .status()
        .unwrap();
    assert!(st.success());
    assert!(!d.join(".t.json.onwc-tmp").exists());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn lote_a_carpeta_con_un_error_parcial() {
    let d = tmpdir("lote");
    fs::write(d.join("a.csv"), "x\n1\n").unwrap();
    fs::write(d.join("b.csv"), "x\n2\n").unwrap();
    let out = onwc()
        .args(["convert", "-q", "--to", "tsv", "-j", "2", "-o"])
        .arg(d.join("sal"))
        .arg(d.join("a.csv"))
        .arg(d.join("b.csv"))
        .arg(d.join("falta.csv"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read_to_string(d.join("sal/a.tsv")).unwrap(), "x\n1\n");
    assert_eq!(fs::read_to_string(d.join("sal/b.tsv")).unwrap(), "x\n2\n");
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn entrada_y_salida_estandar_con_codificacion() {
    use std::io::Write;
    let mut child = onwc()
        .args([
            "convert",
            "-",
            "--from",
            "txt",
            "--to",
            "txt",
            "-o",
            "-",
            "--to-encoding",
            "windows-1252",
            "--eol",
            "crlf",
            "-q",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all("año\n€".as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"a\xf1o\r\n\x80");
}

#[test]
fn rutas_y_formatos() {
    let out = onwc().args(["routes", "csv", "txt"]).output().unwrap();
    let s = String::from_utf8(out.stdout).unwrap();
    assert!(s.starts_with("CSV → Markdown → TXT"));
    assert!(!onwc()
        .args(["routes", "txt", "csv"])
        .status()
        .unwrap()
        .success());
    assert!(
        String::from_utf8(onwc().arg("formats").output().unwrap().stdout)
            .unwrap()
            .contains("Markdown")
    );
}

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

#[test]
fn opciones_de_texto_no_dañan_formatos_binarios() {
    let d = tmpdir("binario");
    fs::write(d.join("a.md"), "# Título\n\nHola\n").unwrap();
    // --eol y --to-encoding sobre un PDF no deben tocar sus bytes.
    let st = onwc()
        .args([
            "convert",
            "-q",
            "--to",
            "pdf",
            "--eol",
            "crlf",
            "--to-encoding",
            "utf-16le",
        ])
        .arg(d.join("a.md"))
        .output()
        .unwrap();
    assert!(
        !st.status.success(),
        "debe rechazar opciones de texto para un destino binario"
    );
    let st = onwc()
        .args(["convert", "-q", "--to", "pdf"])
        .arg(d.join("a.md"))
        .status()
        .unwrap();
    assert!(st.success());
    let pdf = fs::read(d.join("a.pdf")).unwrap();
    assert!(pdf.starts_with(b"%PDF-") && pdf.windows(5).any(|w| w == b"%%EOF"));
    // Y el PDF de entrada se lee de vuelta.
    let txt = onwc()
        .args(["convert", "-q", "--to", "txt", "-o", "-"])
        .arg(d.join("a.pdf"))
        .output()
        .unwrap();
    assert!(txt.status.success());
    let t = String::from_utf8_lossy(&txt.stdout);
    assert!(t.contains("Título") && t.contains("Hola"), "{t}");
}

#[test]
fn subtitulos_srt_a_vtt_con_codificacion() {
    let d = tmpdir("subs");
    // SRT en Windows-1252 con ñ.
    let srt = b"1\r\n00:00:01,000 --> 00:00:02,000\r\nA\xf1o nuevo\r\n\r\n".to_vec();
    fs::write(d.join("s.srt"), srt).unwrap();
    let st = onwc()
        .args([
            "convert",
            "-q",
            "--to",
            "vtt",
            "--from-encoding",
            "windows-1252",
        ])
        .arg(d.join("s.srt"))
        .status()
        .unwrap();
    assert!(st.success());
    let v = fs::read_to_string(d.join("s.vtt")).unwrap();
    assert!(v.starts_with("WEBVTT\n") && v.contains("Año nuevo"), "{v}");
}

#[test]
fn salida_json_para_scripts_y_codigos_de_salida() {
    let d = tmpdir("json-out");
    fs::write(d.join("a.csv"), "x,y\n1,2\n").unwrap();
    let out = onwc()
        .args(["convert", "--json", "--to", "json"])
        .arg(d.join("a.csv"))
        .arg(d.join("falta.csv"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "algún fallo → código 1");
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    let ok = lines.iter().find(|l| l["status"] == "ok").unwrap();
    assert!(ok["output"].as_str().unwrap().ends_with("a.json") && ok["warnings"].is_array());
    let err = lines.iter().find(|l| l["status"] == "error").unwrap();
    assert!(err["input"].as_str().unwrap().ends_with("falta.csv") && err["error"].is_string());
    assert!(
        out.stderr.is_empty(),
        "con --json no hay mensajes en stderr"
    );
    // Uso incorrecto → código 2.
    let bad = onwc().args(["convert"]).output().unwrap();
    assert_eq!(bad.status.code(), Some(2));
    assert_eq!(
        onwc()
            .args(["convert", "--json", "-o", "-", "--to", "json"])
            .arg(d.join("a.csv"))
            .status()
            .unwrap()
            .code(),
        Some(2)
    );
}

#[test]
fn opciones_csv_no_alteran_un_formato_intermedio() {
    let d = tmpdir("csv-interno");
    fs::write(d.join("a.csv"), "a;b\n1;\"a,b\"\n").unwrap();
    assert!(onwc()
        .current_dir(&d)
        .args([
            "convert",
            "a.csv",
            "--to",
            "xlsx",
            "--opt",
            "csv.input_delimiter=;"
        ])
        .status()
        .unwrap()
        .success());
    let out = onwc()
        .current_dir(&d)
        .args([
            "convert",
            "a.xlsx",
            "--to",
            "json",
            "--opt",
            "csv.delimiter=;",
            "--opt",
            "csv.bom=yes",
            "-o",
            "-",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap(),
        serde_json::json!([{"a":"1","b":"a,b"}])
    );
}

#[test]
fn todas_las_hojas_respetan_opciones_y_rechazan_stdout() {
    use onwc_codecs_office::sheets::{write_xlsx, Cell, Sheet};
    let d = tmpdir("todas");
    let sheets = ["Enero", "Febrero"].map(|name| Sheet {
        name: name.into(),
        rows: vec![vec![Cell::Text(name.into()), Cell::Number(1.0)]],
    });
    fs::write(d.join("libro.xlsx"), write_xlsx(&sheets).unwrap()).unwrap();
    let args = ["convert", "libro.xlsx", "--to", "csv", "--all-sheets", "-o"];
    let out = onwc().current_dir(&d).args(args).arg("-").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let out = onwc()
        .current_dir(&d)
        .args(args)
        .args([
            "hojas",
            "--eol",
            "crlf",
            "--opt",
            "csv.delimiter=;",
            "--opt",
            "csv.bom=yes",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    for sheet in sheets {
        let name = sheet.name;
        assert_eq!(
            fs::read_to_string(d.join(format!("hojas/libro-{name}.csv"))).unwrap(),
            format!("\u{feff}{name};1\r\n")
        );
    }
}

#[test]
fn uso_incorrecto_y_destinos_duplicados_se_rechazan_antes_del_lote() {
    let d = tmpdir("conflicto");
    fs::write(d.join("a.txt"), "uno").unwrap();
    fs::write(d.join("a.md"), "dos").unwrap();
    for args in [
        vec!["convert", "a.txt", "--to", "html", "--opt", "x=1"],
        vec![
            "convert", "a.txt", "a.md", "--to", "html", "-j", "2", "--force",
        ],
    ] {
        let out = onwc().current_dir(&d).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(!d.join("a.html").exists());
    }
    fs::write(d.join(".a-convertido.txt.onwc-tmp"), "previo").unwrap();
    assert!(onwc()
        .current_dir(&d)
        .args(["convert", "a.txt", "--to", "txt"])
        .status()
        .unwrap()
        .success());
    assert_eq!(
        fs::read_to_string(d.join("a-convertido.txt")).unwrap(),
        "uno"
    );
    assert_eq!(
        fs::read_to_string(d.join(".a-convertido.txt.onwc-tmp")).unwrap(),
        "previo"
    );
}

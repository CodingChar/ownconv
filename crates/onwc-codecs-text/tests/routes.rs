use onwc_core::{pipeline, Error, Format::*, Options, Registry};
use std::io::Cursor;

fn reg() -> Registry {
    let mut r = Registry::new();
    onwc_codecs_text::register_all(&mut r);
    r
}

fn run(from: onwc_core::Format, to: onwc_core::Format, input: &[u8], o: &Options) -> Vec<u8> {
    let r = reg();
    let route = r.route(from, to).unwrap();
    let mut out = Vec::new();
    pipeline::run(&route, &mut Cursor::new(input), &mut out, o).unwrap();
    out
}

#[test]
fn rutas_directas_y_encadenadas() {
    let r = reg();
    assert_eq!(r.route(Csv, Tsv).unwrap().formats(), [Csv, Tsv]);
    // CSV → TXT no tiene paso directo: pasa por Markdown.
    assert_eq!(r.route(Csv, Txt).unwrap().formats(), [Csv, Markdown, Txt]);
    // Entre formatos sin pérdida se prefiere el camino sin pérdida.
    assert_eq!(r.route(Json, Tsv).unwrap().formats(), [Json, Tsv]);
    assert!(r.route(Txt, Txt).unwrap().is_empty());
    assert!(matches!(r.route(Txt, Csv), Err(Error::NoRoute { .. })));
}

#[test]
fn todas_las_rutas_posibles_funcionan() {
    let r = reg();
    for &a in onwc_core::Format::ALL {
        for &b in onwc_core::Format::ALL {
            if !a.is_text() || !b.is_text() {
                continue; // los binarios se prueban en su propio crate
            }
            if let Ok(route) = r.route(a, b) {
                let sample: &[u8] = match a {
                    Json => r#"[{"a":"1","b":"ñ"}]"#.as_bytes(),
                    Html => b"<p>hola</p><table><tr><td>1</td></tr></table>",
                    Markdown => "| a |\n|---|\n| ñ |\n".as_bytes(),
                    _ => "a,b\n1,ñ\n".as_bytes(),
                };
                let mut out = Vec::new();
                pipeline::run(
                    &route,
                    &mut Cursor::new(sample),
                    &mut out,
                    &Options::default(),
                )
                .unwrap_or_else(|e| panic!("{a} → {b}: {e}"));
            }
        }
    }
}

#[test]
fn codificacion_y_saltos_con_la_muestra_del_catalogo() {
    let o = Options {
        to_encoding: "windows-1252".into(),
        eol: Some(onwc_core::text::LineEnding::Crlf),
        ..Options::default()
    };
    let out = run(Txt, Txt, "año\npingüino ¿qué? €\n".as_bytes(), &o);
    assert_eq!(out, b"a\xf1o\r\nping\xfcino \xbfqu\xe9? \x80\r\n");
    let back = Options {
        from_encoding: "windows-1252".into(),
        ..Options::default()
    };
    assert_eq!(
        run(Txt, Txt, &out, &back),
        "año\r\npingüino ¿qué? €\r\n".as_bytes()
    );
}

#[test]
fn bom_utf8_no_contamina_el_encabezado() {
    let out = run(Csv, Json, b"\xEF\xBB\xBFid,n\n1,x\n", &Options::default());
    assert!(String::from_utf8(out).unwrap().contains("\"id\""));
}

#[test]
fn caracteres_no_representables_se_informan() {
    let r = reg();
    let route = r.route(Txt, Txt).unwrap();
    let o = Options {
        to_encoding: "iso-8859-1".into(),
        ..Options::default()
    };
    let e = pipeline::run(
        &route,
        &mut Cursor::new("precio €".as_bytes()),
        &mut Vec::new(),
        &o,
    )
    .unwrap_err();
    assert!(e.to_string().contains('€'));
}

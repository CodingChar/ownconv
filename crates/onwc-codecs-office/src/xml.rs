//! Lectura de XML a una lista plana de eventos con entidades ya resueltas.
use onwc_core::{Error, Result};
use quick_xml::{events::Event, Reader, XmlVersion};

#[derive(Debug, Clone, PartialEq)]
pub enum Ev {
    Start(String, Vec<(String, String)>),
    End(String),
    Text(String),
}

pub fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn bad(e: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("XML no válido: {e}"))
}

fn start(e: &quick_xml::events::BytesStart<'_>) -> Result<(String, Vec<(String, String)>)> {
    let name = e.name().as_ref().to_string();
    let mut attrs = Vec::new();
    for a in e.attributes() {
        let a = a.map_err(bad)?;
        attrs.push((
            a.key.as_ref().to_string(),
            a.normalized_value(XmlVersion::Implicit1_0)
                .map_err(bad)?
                .into_owned(),
        ));
    }
    Ok((name, attrs))
}

pub fn parse(bytes: &[u8]) -> Result<Vec<Ev>> {
    let mut rd = Reader::from_reader(bytes);
    let mut out = Vec::new();
    loop {
        match rd.read_event().map_err(bad)? {
            Event::Start(e) => {
                let (n, a) = start(&e)?;
                out.push(Ev::Start(n, a));
            }
            Event::Empty(e) => {
                let (n, a) = start(&e)?;
                out.push(Ev::Start(n.clone(), a));
                out.push(Ev::End(n));
            }
            Event::End(e) => out.push(Ev::End(e.name().as_ref().to_string())),
            Event::Text(t) => {
                push_text(&mut out, &t.xml10_content());
            }
            Event::CData(c) => push_text(&mut out, &c.xml10_content()),
            Event::GeneralRef(r) => {
                let name = r.xml10_content();
                let text = format!("&{name};");
                // Una entidad desconocida se omite: nunca se expande contenido definido por el documento.
                if let Ok(s) = quick_xml::escape::unescape(&text) {
                    push_text(&mut out, &s);
                }
            }
            Event::Eof => return Ok(out),
            _ => {}
        }
    }
}

fn push_text(out: &mut Vec<Ev>, s: &str) {
    if let Some(Ev::Text(prev)) = out.last_mut() {
        prev.push_str(s);
    } else {
        out.push(Ev::Text(s.to_string()));
    }
}

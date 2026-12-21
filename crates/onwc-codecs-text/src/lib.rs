//! Conversiones de texto: tablas (CSV, TSV, JSON), Markdown, HTML y TXT.
mod html;

/// Analizador de HTML reutilizable por otros códecs.
pub mod htmltok {
    pub use crate::html::{tokenize, Tok};
}

/// Opciones de Markdown compartidas con otros códecs.
pub use markup::parser_options as markdown_options;
pub mod markup;
mod table;

use onwc_core::{Format, Registry};

/// Registra todas las conversiones de esta familia.
pub fn register_all(r: &mut Registry) {
    use Format::*;
    r.register(table::Retabulate::new(Csv, Tsv));
    r.register(table::Retabulate::new(Tsv, Csv));
    for f in [Csv, Tsv] {
        r.register(table::TableToJson::new(f));
        r.register(table::JsonToTable::new(f));
        r.register(table::TableToHtml::new(f));
        r.register(table::TableToMarkdown::new(f));
        r.register(html::HtmlTableToTable::new(f));
        r.register(markup::MarkdownTableToTable::new(f));
    }
    r.register(markup::TxtToMarkdown);
    r.register(markup::MarkdownToTxt);
    r.register(markup::TxtToHtml);
    r.register(markup::MarkdownToHtml);
    r.register(html::HtmlToTxt);
    r.register(html::HtmlToMarkdown);
}

#[cfg(test)]
pub(crate) fn run_str(c: &dyn onwc_core::Converter, input: &str) -> String {
    let mut out = Vec::new();
    c.convert(
        &mut std::io::Cursor::new(input.as_bytes()),
        &mut out,
        &onwc_core::Options::default(),
    )
    .unwrap();
    String::from_utf8(out).unwrap()
}

use crate::error::Error;
use std::{fmt, path::Path, str::FromStr};

/// Formatos conocidos. Crece con cada familia de códecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Format {
    Txt,
    Markdown,
    Html,
    Csv,
    Tsv,
    Json,
    Rtf,
    Docx,
    Odt,
    Xlsx,
    Xls,
    Ods,
    Pdf,
    Pptx,
    Odp,
    Doc,
    Ppt,
    Wav,
    Flac,
    Aiff,
    Mp3,
    Ogg,
    Aac,
    Mp4,
    Mov,
    Mkv,
    Webm,
    Png,
    Jpeg,
    Gif,
    Bmp,
    Tiff,
    Webp,
    Srt,
    Vtt,
    Ass,
}

impl Format {
    pub const ALL: &'static [Format] = &[
        Format::Txt,
        Format::Markdown,
        Format::Html,
        Format::Csv,
        Format::Tsv,
        Format::Json,
        Format::Rtf,
        Format::Docx,
        Format::Odt,
        Format::Xlsx,
        Format::Xls,
        Format::Ods,
        Format::Pdf,
        Format::Pptx,
        Format::Odp,
        Format::Doc,
        Format::Ppt,
        Format::Wav,
        Format::Flac,
        Format::Aiff,
        Format::Mp3,
        Format::Ogg,
        Format::Aac,
        Format::Mp4,
        Format::Mov,
        Format::Mkv,
        Format::Webm,
        Format::Png,
        Format::Jpeg,
        Format::Gif,
        Format::Bmp,
        Format::Tiff,
        Format::Webp,
        Format::Srt,
        Format::Vtt,
        Format::Ass,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Txt => "TXT",
            Self::Markdown => "Markdown",
            Self::Html => "HTML",
            Self::Csv => "CSV",
            Self::Tsv => "TSV",
            Self::Json => "JSON",
            Self::Rtf => "RTF",
            Self::Docx => "DOCX",
            Self::Odt => "ODT",
            Self::Xlsx => "XLSX",
            Self::Xls => "XLS",
            Self::Ods => "ODS",
            Self::Pdf => "PDF",
            Self::Pptx => "PPTX",
            Self::Odp => "ODP",
            Self::Doc => "DOC",
            Self::Ppt => "PPT",
            Self::Wav => "WAV",
            Self::Flac => "FLAC",
            Self::Aiff => "AIFF",
            Self::Mp3 => "MP3",
            Self::Ogg => "OGG",
            Self::Aac => "AAC",
            Self::Mp4 => "MP4",
            Self::Mov => "MOV",
            Self::Mkv => "MKV",
            Self::Webm => "WebM",
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Gif => "GIF",
            Self::Bmp => "BMP",
            Self::Tiff => "TIFF",
            Self::Webp => "WebP",
            Self::Srt => "SRT",
            Self::Vtt => "VTT",
            Self::Ass => "ASS",
        }
    }

    /// Extensiones reconocidas; la primera es la canónica al escribir.
    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            Self::Txt => &["txt", "text", "log"],
            Self::Markdown => &["md", "markdown"],
            Self::Html => &["html", "htm"],
            Self::Csv => &["csv"],
            Self::Tsv => &["tsv", "tab"],
            Self::Json => &["json"],
            Self::Rtf => &["rtf"],
            Self::Docx => &["docx"],
            Self::Odt => &["odt"],
            Self::Xlsx => &["xlsx", "xlsm"],
            Self::Xls => &["xls"],
            Self::Ods => &["ods"],
            Self::Pdf => &["pdf"],
            Self::Pptx => &["pptx", "pptm"],
            Self::Odp => &["odp"],
            Self::Doc => &["doc", "dot"],
            Self::Ppt => &["ppt", "pps"],
            Self::Wav => &["wav", "wave"],
            Self::Flac => &["flac"],
            Self::Aiff => &["aiff", "aif", "aifc"],
            Self::Mp3 => &["mp3"],
            Self::Ogg => &["ogg", "oga"],
            Self::Aac => &["aac", "m4a"],
            Self::Mp4 => &["mp4", "m4v"],
            Self::Mov => &["mov", "qt"],
            Self::Mkv => &["mkv", "mka"],
            Self::Webm => &["webm"],
            Self::Png => &["png"],
            Self::Jpeg => &["jpg", "jpeg", "jpe"],
            Self::Gif => &["gif"],
            Self::Bmp => &["bmp"],
            Self::Tiff => &["tiff", "tif"],
            Self::Webp => &["webp"],
            Self::Srt => &["srt"],
            Self::Vtt => &["vtt"],
            Self::Ass => &["ass", "ssa"],
        }
    }

    /// `true` si el contenido es texto y admite opciones de codificación.
    pub fn is_text(self) -> bool {
        !matches!(
            self,
            Self::Docx
                | Self::Odt
                | Self::Xlsx
                | Self::Xls
                | Self::Ods
                | Self::Pdf
                | Self::Pptx
                | Self::Odp
                | Self::Doc
                | Self::Ppt
                | Self::Wav
                | Self::Flac
                | Self::Aiff
                | Self::Mp3
                | Self::Ogg
                | Self::Aac
                | Self::Mp4
                | Self::Mov
                | Self::Mkv
                | Self::Webm
                | Self::Png
                | Self::Jpeg
                | Self::Gif
                | Self::Bmp
                | Self::Tiff
                | Self::Webp
        )
    }

    pub fn from_extension(ext: &str) -> Option<Format> {
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        Self::ALL
            .iter()
            .copied()
            .find(|f| f.extensions().contains(&ext.as_str()))
    }

    pub fn from_path(path: &Path) -> Option<Format> {
        Self::from_extension(path.extension()?.to_str()?)
    }

    pub(crate) fn index(self) -> usize {
        self as usize
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Format {
    type Err = Error;
    fn from_str(s: &str) -> Result<Self, Error> {
        Self::from_extension(s)
            .or_else(|| {
                Self::ALL
                    .iter()
                    .copied()
                    .find(|f| f.name().eq_ignore_ascii_case(s))
            })
            .ok_or_else(|| Error::UnknownFormat(s.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extensiones_y_nombres() {
        assert_eq!(
            Format::from_path(Path::new("a/B.MD")),
            Some(Format::Markdown)
        );
        assert_eq!("htm".parse::<Format>().unwrap(), Format::Html);
        assert_eq!("markdown".parse::<Format>().unwrap(), Format::Markdown);
        assert!("xyz".parse::<Format>().is_err());
        assert_eq!(Format::from_path(Path::new("sin_extension")), None);
    }
}

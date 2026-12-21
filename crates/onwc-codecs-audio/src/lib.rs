//! Audio (y extracción del audio de video MP4/MOV/MKV/WebM): decodifica WAV, FLAC, AIFF, MP3, OGG Vorbis, AAC y ALAC, y escribe WAV, FLAC y AIFF.
//! Los formatos con pérdida (MP3, AAC, OGG, Opus, WMA) solo se leen: no existe un codificador
//! en Rust puro con calidad suficiente, y se prefiere no ofrecer una conversión mala.
//!
//! WAV, AIFF y FLAC se escriben en streaming: el audio sin comprimir nunca se guarda entero en memoria.
mod write;

use onwc_core::{Converter, Error, Format, Loss, Options, Registry, Result};
use std::{
    io::{BufRead, Cursor, Read, Write},
    sync::Arc,
};
use symphonia::core::{
    audio::GenericAudioBufferRef,
    codecs::audio::{AudioDecoder, AudioDecoderOptions},
    errors::Error as SymError,
    formats::{probe::Hint, FormatOptions, FormatReader, TrackType},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

/// Tope de memoria de entrada comprimida (el audio sin comprimir no se guarda, salvo en FLAC).
const MAX_INPUT: u64 = 1 << 30;

/// Bytes de entrada compartidos entre las dos pasadas, sin copiarlos.
#[derive(Clone)]
pub struct Shared(Arc<Vec<u8>>);

impl Shared {
    pub fn new(v: Vec<u8>) -> Self {
        Self(Arc::new(v))
    }
}

impl AsRef<[u8]> for Shared {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

fn bad(e: impl std::fmt::Display) -> Error {
    Error::Invalid(format!("audio no válido o no admitido: {e}"))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Info {
    pub rate: u32,
    pub channels: u16,
    /// Bits por muestra con los que se escribirá (16, 24 o 32).
    pub bits: u32,
    /// Fotogramas totales si el contenedor los declara de forma fiable.
    pub declared_frames: Option<u64>,
}

struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    declared_frames: Option<u64>,
    src_bits: Option<u32>,
    lossy: bool,
    rate: Option<u32>,
    channels: Option<u16>,
    buf: Vec<i32>,
}

fn open(data: &Shared, ext: &str) -> Result<Source> {
    let mss = MediaSourceStream::new(Box::new(Cursor::new(data.clone())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let format = symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(bad)?;
    let track = format
        .default_track(TrackType::Audio)
        .ok_or_else(|| Error::Invalid("el archivo no contiene audio".into()))?;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|p| p.audio())
        .ok_or_else(|| Error::Invalid("pista de audio sin parámetros".into()))?;
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(bad)?;
    let lossy = !matches!(ext, "wav" | "flac" | "aif" | "aiff" | "aifc")
        && params.bits_per_sample.is_none();
    Ok(Source {
        track_id: track.id,
        // Solo es fiable en contenedores sin relleno de códec.
        declared_frames: if lossy { None } else { track.num_frames },
        src_bits: params.bits_per_sample,
        lossy,
        rate: params.sample_rate,
        channels: params.channels.as_ref().map(|c| c.count() as u16),
        buf: Vec::new(),
        format,
        decoder,
    })
}

impl Source {
    /// Siguiente bloque de muestras entrelazadas en escala de 32 bits; `None` al terminar.
    fn next(&mut self) -> Result<Option<&[i32]>> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(None),
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(None)
                }
                Err(e) => return Err(bad(e)),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(b) => {
                    let b: GenericAudioBufferRef = b;
                    if self.rate.is_none() {
                        self.rate = Some(b.spec().rate());
                    }
                    if self.channels.is_none() {
                        self.channels = Some(b.spec().channels().count() as u16);
                    }
                    self.buf.resize(b.samples_interleaved(), 0);
                    b.copy_to_slice_interleaved::<i32, _>(&mut self.buf[..]);
                    if self.buf.is_empty() {
                        continue;
                    }
                    return Ok(Some(&self.buf));
                }
                // Un paquete dañado se omite: es mejor un chasquido que abandonar el archivo.
                Err(SymError::DecodeError(_)) => continue,
                Err(e) => return Err(bad(e)),
            }
        }
    }
}

/// Reduce una muestra de 32 bits a `bits` con redondeo y saturación.
fn scale(x: i32, bits: u32) -> i32 {
    if bits >= 32 {
        return x;
    }
    let shift = 32 - bits;
    let v = (i64::from(x) + (1i64 << (shift - 1))) >> shift;
    v.clamp(-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1) as i32
}

pub struct Decoded {
    pub info: Info,
    src: Source,
    first: Option<Vec<i32>>,
    counted: Option<u64>,
}

/// Abre el audio y determina sus parámetros. Si el contenedor no declara la duración,
/// hace una primera pasada para contar fotogramas (así WAV/AIFF se escriben sin almacenar nada).
pub fn decode(data: Shared, ext: &str, need_total: bool) -> Result<Decoded> {
    let mut src = open(&data, ext)?;
    let first = src.next()?.map(<[i32]>::to_vec);
    let (Some(rate), Some(channels)) = (src.rate, src.channels) else {
        return Err(Error::Invalid("el audio no tiene muestras".into()));
    };
    if channels == 0 || rate == 0 {
        return Err(Error::Invalid("parámetros de audio no válidos".into()));
    }
    let bits = match (src.lossy, src.src_bits) {
        (false, Some(b)) if b > 16 => b.clamp(16, 32),
        _ => 16,
    };
    let mut total = src.declared_frames;
    let mut counted = None;
    if need_total && total.is_none() {
        let mut n = first
            .as_ref()
            .map_or(0, |f| f.len() as u64 / u64::from(channels));
        let mut s2 = open(&data, ext)?;
        s2.next()?; // el primer bloque ya está contado
        while let Some(b) = s2.next()? {
            n += b.len() as u64 / u64::from(channels);
        }
        total = Some(n);
        counted = Some(n);
    }
    Ok(Decoded {
        info: Info {
            rate,
            channels,
            bits,
            declared_frames: total,
        },
        src,
        first,
        counted,
    })
}

impl Decoded {
    /// Entrega todos los bloques, ya escalados a `bits`, a `f`.
    pub fn for_each(mut self, bits: u32, mut f: impl FnMut(&[i32]) -> Result<()>) -> Result<()> {
        let mut tmp: Vec<i32> = Vec::new();
        let mut push = |chunk: &[i32], f: &mut dyn FnMut(&[i32]) -> Result<()>| -> Result<()> {
            tmp.clear();
            tmp.extend(chunk.iter().map(|&x| scale(x, bits)));
            f(&tmp)
        };
        if let Some(first) = self.first.take() {
            push(&first, &mut f)?;
        }
        while let Some(b) = self.src.next()? {
            push(b, &mut f)?;
        }
        Ok(())
    }
}

fn read_input(input: &mut dyn BufRead) -> Result<Shared> {
    let mut v = Vec::new();
    input.take(MAX_INPUT + 1).read_to_end(&mut v)?;
    if v.len() as u64 > MAX_INPUT {
        return Err(Error::Invalid(
            "archivo de audio demasiado grande (más de 1 GiB)".into(),
        ));
    }
    Ok(Shared::new(v))
}

struct AudioConv {
    from: Format,
    to: Format,
}

fn lossy_source(f: Format) -> bool {
    matches!(f, Format::Mp3 | Format::Ogg | Format::Aac)
}

impl Converter for AudioConv {
    fn input_format(&self) -> Format {
        self.from
    }
    fn output_format(&self) -> Format {
        self.to
    }
    fn loss(&self) -> Loss {
        if matches!(
            self.from,
            Format::Mp4 | Format::Mov | Format::Mkv | Format::Webm
        ) {
            Loss::Possible("se extrae solo la primera pista de audio; el video se descarta y el audio, si tenía pérdida, no la recupera")
        } else if lossy_source(self.from) {
            Loss::Possible("el original ya tenía pérdida de calidad: el resultado no la recupera y ocupa mucho más")
        } else {
            Loss::None
        }
    }
    fn convert(&self, input: &mut dyn BufRead, out: &mut dyn Write, _opts: &Options) -> Result<()> {
        let data = read_input(input)?;
        let ext = self.from.extensions()[0];
        let flac = self.to == Format::Flac;
        let d = decode(data, ext, !flac)?;
        let mut info = d.info;
        if flac {
            info.bits = info.bits.min(24);
            if info.channels > 8 {
                return Err(Error::Invalid("FLAC admite como máximo 8 canales".into()));
            }
        }
        let _ = d.counted;
        match self.to {
            Format::Wav => write::wav(d, info, out),
            Format::Aiff => write::aiff(d, info, out),
            Format::Flac => write::flac(d, info, out),
            _ => Err(Error::NoRoute {
                from: self.from,
                to: self.to,
            }),
        }
    }
}

pub fn register_all(r: &mut Registry) {
    use Format::*;
    for from in [Wav, Flac, Aiff, Mp3, Ogg, Aac, Mp4, Mov, Mkv, Webm] {
        for to in [Wav, Flac, Aiff] {
            if from != to {
                r.register(AudioConv { from, to });
            }
        }
    }
}

#[cfg(test)]
mod tests;

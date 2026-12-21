//! Contrato de los códecs y grafo de conversiones.
use crate::{
    error::*,
    format::Format,
    options::{OptionSpec, Options},
};
use std::io::{BufRead, BufReader, Seek, Write};

/// Qué se puede perder al aplicar una conversión.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loss {
    None,
    Possible(&'static str),
}

/// Una conversión directa entre dos formatos.
pub trait Converter: Send + Sync {
    fn input_format(&self) -> Format;
    fn output_format(&self) -> Format;
    fn loss(&self) -> Loss {
        Loss::None
    }
    /// `false` si solo tiene sentido como primer paso de una ruta (por ejemplo,
    /// extraer una tabla de un documento): evita rutas absurdas como TXT → CSV.
    fn chainable(&self) -> bool {
        true
    }
    /// Opciones declaradas que este conversor entiende (ver `OptionSpec`).
    fn options(&self) -> &'static [OptionSpec] {
        &[]
    }
    fn convert(
        &self,
        input: &mut dyn BufRead,
        output: &mut dyn Write,
        opts: &Options,
    ) -> Result<()>;
}

/// Registro de todas las conversiones disponibles.
#[derive(Default)]
pub struct Registry {
    converters: Vec<Box<dyn Converter>>,
}

/// Ruta resuelta: una o varias conversiones encadenadas.
pub struct Route<'a> {
    pub from: Format,
    pub to: Format,
    steps: Vec<&'a dyn Converter>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, c: impl Converter + 'static) {
        self.converters.push(Box::new(c));
    }

    pub fn converters(&self) -> impl Iterator<Item = &dyn Converter> {
        self.converters.iter().map(|c| c.as_ref())
    }

    /// Opciones que admite algún conversor que produce `to`, sin repetir claves.
    pub fn options_for_target(&self, to: Format) -> Vec<OptionSpec> {
        let mut v: Vec<OptionSpec> = Vec::new();
        for c in self.converters.iter().filter(|c| c.output_format() == to) {
            for s in c.options() {
                if !v.iter().any(|o| o.key == s.key) {
                    v.push(*s);
                }
            }
        }
        v
    }

    /// Todas las opciones declaradas por cualquier conversor, sin repetir claves.
    pub fn all_options(&self) -> Vec<OptionSpec> {
        let mut v: Vec<OptionSpec> = Vec::new();
        for c in &self.converters {
            for s in c.options() {
                if !v.iter().any(|o| o.key == s.key) {
                    v.push(*s);
                }
            }
        }
        v.sort_by_key(|s| s.key);
        v
    }

    /// Comprueba que `key=value` es una opción conocida y de valor válido, aunque no
    /// se aplique a la ruta concreta (sirve para detectar erratas en la línea de órdenes).
    pub fn check_option(&self, key: &str, value: &str) -> Result<()> {
        let all = self.all_options();
        match all.iter().find(|s| s.key == key) {
            Some(s) => s.validate(value),
            None => Err(Error::Invalid(format!(
                "opción desconocida «{key}»; las disponibles son: {}",
                all.iter().map(|s| s.key).collect::<Vec<_>>().join(", ")
            ))),
        }
    }

    /// Ruta de menor coste: cada paso cuesta 1 y cada paso con pérdida 10,
    /// de modo que se prefiere pasar por varios formatos sin pérdida.
    pub fn route(&self, from: Format, to: Format) -> Result<Route<'_>> {
        let n = Format::ALL.len();
        let cost = |c: &dyn Converter| if c.loss() == Loss::None { 1u32 } else { 10 };
        let mut dist = vec![u32::MAX; n];
        let mut prev: Vec<Option<usize>> = vec![None; n]; // índice de conversor
        dist[from.index()] = 0;
        for _ in 0..n {
            let mut changed = false;
            for (i, c) in self.converters.iter().enumerate() {
                let (a, b) = (c.input_format().index(), c.output_format().index());
                if dist[a] != u32::MAX
                    && (c.chainable() || a == from.index())
                    && dist[a] + cost(c.as_ref()) < dist[b]
                {
                    dist[b] = dist[a] + cost(c.as_ref());
                    prev[b] = Some(i);
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        if dist[to.index()] == u32::MAX {
            return Err(Error::NoRoute { from, to });
        }
        let mut steps = Vec::new();
        let mut at = to;
        while at != from {
            let i = prev[at.index()].expect("ruta consistente");
            steps.push(self.converters[i].as_ref());
            at = self.converters[i].input_format();
        }
        steps.reverse();
        Ok(Route { from, to, steps })
    }
}

impl Route<'_> {
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Formatos recorridos, del origen al destino.
    pub fn formats(&self) -> Vec<Format> {
        let mut v = vec![self.from];
        v.extend(self.steps.iter().map(|s| s.output_format()));
        v
    }

    // El CSV interno siempre usa comas y UTF-8 sin BOM, independientemente de las
    // preferencias del usuario para el archivo de origen o destino.
    fn external_option(&self, key: &str) -> bool {
        !key.starts_with("csv.")
            || crate::csv_options(self.from, self.to)
                .iter()
                .any(|s| s.key == key)
    }

    /// Opciones declaradas por los pasos de la ruta, sin repetir claves.
    pub fn option_specs(&self) -> Vec<OptionSpec> {
        let mut v: Vec<OptionSpec> = Vec::new();
        for s in self.steps.iter().flat_map(|c| c.options()) {
            if self.external_option(s.key) && !v.iter().any(|o| o.key == s.key) {
                v.push(*s);
            }
        }
        v
    }

    /// Valida las opciones declaradas que esta ruta entiende (error si alguna es inválida).
    pub fn validate_options(&self, opts: &Options) -> Result<()> {
        let specs = self.option_specs();
        for (k, v) in &opts.values {
            if let Some(s) = specs.iter().find(|s| s.key == k) {
                s.validate(v)?;
            }
        }
        Ok(())
    }

    /// Avisos para las opciones fijadas que esta ruta no usa: no se ignoran en silencio.
    pub fn inapplicable_options(&self, opts: &Options) -> Vec<String> {
        let specs = self.option_specs();
        opts.values
            .keys()
            .filter(|k| !specs.iter().any(|s| s.key == k.as_str()))
            .map(|k| format!("la opción «{k}» no se aplica a esta conversión y se ignora"))
            .collect()
    }

    /// Avisos de pérdida de cada paso, para mostrar antes de convertir.
    pub fn warnings(&self) -> Vec<(Format, Format, &'static str)> {
        self.steps
            .iter()
            .filter_map(|s| match s.loss() {
                Loss::Possible(m) => Some((s.input_format(), s.output_format(), m)),
                Loss::None => None,
            })
            .collect()
    }

    /// Ejecuta la ruta. El primer y último paso van en flujo; los
    /// intermedios de más de 8 MiB pasan a un temporal anónimo.
    pub fn run(
        &self,
        input: &mut dyn BufRead,
        output: &mut dyn Write,
        opts: &Options,
    ) -> Result<()> {
        match self.steps.as_slice() {
            [] => {
                std::io::copy(input, output)?;
                Ok(())
            }
            [only] => only.convert(input, output, opts),
            [first, middle @ .., last] => {
                let mut external = opts.clone();
                external.values.retain(|k, _| self.external_option(k));
                let mut buf = tempfile::spooled_tempfile(8 << 20);
                first.convert(input, &mut buf, &external)?;
                for step in middle {
                    buf.rewind()?;
                    let mut next = tempfile::spooled_tempfile(8 << 20);
                    step.convert(&mut BufReader::new(buf), &mut next, &external)?;
                    buf = next;
                }
                buf.rewind()?;
                last.convert(&mut BufReader::new(buf), output, &external)
            }
        }
    }
}

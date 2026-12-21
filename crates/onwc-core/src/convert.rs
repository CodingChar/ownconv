//! Contrato de los códecs y grafo de conversiones.
use crate::{error::*, format::Format, options::Options};
use std::io::{BufRead, Cursor, Write};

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
    /// intermedios se guardan en memoria.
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
                let mut buf = Vec::new();
                first.convert(input, &mut buf, opts)?;
                for step in middle {
                    let mut next = Vec::new();
                    step.convert(&mut Cursor::new(&buf), &mut next, opts)?;
                    buf = next;
                }
                last.convert(&mut Cursor::new(&buf), output, opts)
            }
        }
    }
}

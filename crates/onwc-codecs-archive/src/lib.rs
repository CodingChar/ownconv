//! Contenedores y capas de compresión de OwnConv.
mod layers;
mod sevenc;
mod tarc;
mod timeconv;
mod zipc;

pub use layers::{Bz2, Gz, Xz, Zst};
use onwc_core::archive::ArchiveRegistry;
pub use sevenc::SevenZ;
pub use tarc::Tar;
pub use zipc::Zip;

/// Añade todas las capas y contenedores disponibles.
pub fn register_all(r: &mut ArchiveRegistry) {
    r.register_layer(Gz);
    r.register_layer(Bz2);
    r.register_layer(Xz);
    r.register_layer(Zst);
    r.register_container(Tar);
    r.register_container(Zip);
    r.register_container(SevenZ);
}

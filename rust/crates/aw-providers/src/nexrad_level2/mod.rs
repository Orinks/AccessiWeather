//! US NEXRAD Level II radial velocity near a place.

pub mod decode;
pub mod provider;
pub mod velocity;

pub use provider::Level2;

/// One provider for the whole app, so its newest-volume hint is shared by
/// Local Radar, Local Broadcast and every refresh.
pub fn shared_provider() -> &'static Level2 {
    static PROVIDER: std::sync::LazyLock<Level2> = std::sync::LazyLock::new(Level2::default);
    &PROVIDER
}

#[cfg(test)]
mod tests;

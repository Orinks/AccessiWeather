//! US NEXRAD Level II radial velocity near a place.

pub mod decode;
pub mod provider;
pub mod velocity;

pub use provider::Level2;

#[cfg(test)]
mod tests;

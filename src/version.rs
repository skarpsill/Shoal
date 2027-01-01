//! Cargo's patch component is the Shoal build number.
pub const VERSION: &str = env!("SHOAL_VERSION");
pub const CHANNEL: &str = env!("SHOAL_CHANNEL");
pub const BUILD: Option<&str> = Some(env!("CARGO_PKG_VERSION_PATCH"));

pub fn display() -> String {
    format!("Shoal {VERSION}")
}

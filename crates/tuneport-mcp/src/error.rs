/// Errors produced by the MCP layer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An error propagated from the core domain crate.
    #[error(transparent)]
    Core(#[from] tuneport_core::Error),
}

/// Convenience result alias used throughout the MCP crate.
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_errors_propagate_transparently() {
        let core = tuneport_core::Error::Io {
            path: "config.toml".into(),
            source: std::io::Error::new(std::io::ErrorKind::NotFound, "missing"),
        };

        let err = Error::from(core);

        assert_eq!(err.to_string(), "I/O error at config.toml: missing");
    }
}

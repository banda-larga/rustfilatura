//! Network helpers (courlan.network): implemented in the downloads module.
use crate::errors::{Error, Result};

/// courlan.network.redirection_test(url)
pub fn redirection_test(url: &str) -> Result<String> {
    crate::downloads::redirection_test(url).ok_or_else(|| Error::value(format!("cannot reach URL: {}", url)))
}

//! YAML that is read as it is written, with nothing guessed.

use anyhow::Context;
use serde::de::DeserializeOwned;

/// `yes` or `1.0` where a string is meant has to be quoted, and `yes` is no `true`. The crate
/// refuses the one or the other, so it is read both ways.
pub fn read<T: DeserializeOwned>(text: &str) -> anyhow::Result<T> {
    let read = |strict_booleans| -> Result<T, serde_saphyr::Error> {
        let how = serde_saphyr::options! {
            no_schema: true,
            strict_booleans: strict_booleans,
            duplicate_keys: serde_saphyr::DuplicateKeyPolicy::Error,
            with_snippet: false,
        };
        serde_saphyr::from_str_with_options(text, how)
    };
    read(false).context("it can't be read")?;
    read(true).context("it can't be read")
}

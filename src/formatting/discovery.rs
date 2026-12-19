//! Display policy for discovery failures, shared by both terminal adapters.
use std::fmt;

use super::ellipsize;
use crate::client::TargetError;
use crate::models::invalid_rows_note;
use crate::python::python_repr;

const MAX_INDEXER_LIST: usize = 300;

impl fmt::Display for TargetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let skipped = match self {
            Self::Prowlarr(error) => return error.fmt(f),
            Self::NoMatch {
                needle,
                available,
                skipped,
            } => {
                let mut names: Vec<_> = available.iter().map(String::as_str).collect();
                names.sort_unstable();
                let available = match names.join(", ") {
                    list if list.is_empty() => "none configured".to_owned(),
                    list => ellipsize(&list, MAX_INDEXER_LIST),
                };
                write!(
                    f,
                    "no Prowlarr indexer name contains {}; available: {available}",
                    python_repr(needle)
                )?;
                skipped
            }
            Self::Disabled {
                needle,
                matches,
                skipped,
            } => {
                write!(
                    f,
                    "every indexer matching {} is disabled in Prowlarr: {}",
                    python_repr(needle),
                    ellipsize(&matches.join(", "), MAX_INDEXER_LIST)
                )?;
                skipped
            }
        };
        if *skipped != 0 {
            write!(f, "; {}", invalid_rows_note("indexer", *skipped))?;
        }
        Ok(())
    }
}

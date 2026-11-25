use serde::{Deserialize, Serialize};

use crate::{PackageName, RestartKind};

/// The restart that an update needs because of the packages it changes, with
/// the packages that cause it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct RestartNeed {
    pub kind: RestartKind,
    pub packages: Vec<PackageName>,
}

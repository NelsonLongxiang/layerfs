/// The formats this build writes, as `--version --json` shows them.
#[cfg(windows)]
pub const FORMATS: [(&str, i64); 1] = [("sqlite", layerfs_persistence::upgrade::SQLITE_LATEST)];

/// The formats this build writes, as `--version --json` shows them.
#[cfg(not(windows))]
pub const FORMATS: [(&str, i64); 2] = [
    ("sqlite", layerfs_persistence::upgrade::SQLITE_LATEST),
    (
        "postgresql",
        layerfs_persistence::upgrade::POSTGRESQL_LATEST,
    ),
];

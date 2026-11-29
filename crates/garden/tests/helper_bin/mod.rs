//! The embedder helper `paseka-garden-embed`, a binary of its own package (ADR-0104), which a test
//! run of the workspace builds beside this package's `paseka-garden`.

use std::path::PathBuf;
use std::sync::LazyLock;

static EMBED: LazyLock<String> = LazyLock::new(|| {
    let path =
        PathBuf::from(env!("CARGO_BIN_EXE_paseka-garden")).with_file_name("paseka-garden-embed");
    assert!(
        path.is_file(),
        "{} is not built: run the workspace's tests, or first `cargo build -p paseka-garden-embed` \
         with this run's profile, target and features",
        path.display()
    );
    path.to_string_lossy().into_owned()
});

/// The helper's path; panics when it is not built.
pub(crate) fn embed() -> &'static str {
    &EMBED
}

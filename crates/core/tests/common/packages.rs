//! Builders of test packages run by the scripted `paseka-plugin-fake`, and the host settings of a
//! scratch install holding them.

use std::fs;
use std::path::{Path, PathBuf};

use paseka_core::plugins::Settings;

use super::Scratch;

/// The top-level keys of the package `name` of `class` run by the fake.
pub(crate) fn head(name: &str, class: &str) -> String {
    format!(
        "name = \"{name}\"\nversion = \"0.1.0\"\ncontract = \"1.0.0\"\nclass = \"{class}\"\n\
         default_enabled = false\ntitle_en = \"{name}\"\nsummary_en = \"A test package.\"\n\
         program = \"paseka-plugin-fake\"\n"
    )
}

/// A `[[tool]]` `name` of `kind` for the client's face, taking any object.
pub(crate) fn tool(name: &str, kind: &str) -> String {
    format!(
        "\n[[tool]]\nname = \"{name}\"\nkind = \"{kind}\"\nfaces = [\"client\"]\n\
         description_en = \"A tool.\"\ninput = \"schema/tools.json#/any\"\n"
    )
}

/// Writes the package `name` with `toml` as its `plugin.toml` and the schema its tools name
/// into `dir`.
pub(crate) fn write_package(dir: &Path, name: &str, toml: &str) {
    let package = dir.join(name);
    fs::create_dir_all(package.join("schema")).expect("package dir");
    fs::write(package.join("plugin.toml"), toml).expect("plugin.toml");
    fs::write(
        package.join("schema/tools.json"),
        r#"{"any": {"type": "object"}}"#,
    )
    .expect("tools schema");
}

/// The settings of a host over the packages in `scratch`'s `plugins`, with no stash.
pub(crate) fn settings(scratch: &Scratch) -> Settings {
    let root = &scratch.0;
    let fake = PathBuf::from(env!("CARGO_BIN_EXE_paseka-plugin-fake"));
    Settings {
        dir: root.join("plugins"),
        state: root.join("state"),
        socket: root.join("plugins.sock"),
        listen: "127.0.0.1:0".parse().expect("address"),
        env_file: root.join("state/mcp.env"),
        skills_dir: None,
        timezone: None,
        day_start: 0,
        lang: "en",
        launcher: PathBuf::from(env!("CARGO_BIN_EXE_paseka-plugins")),
        config: root.join("paseka.toml"),
        bin_dir: fake.parent().expect("bin dir").to_path_buf(),
        hive: None,
        inbox: None,
        stash: None,
    }
}

/// Writes the `paseka.toml` holding the `[plugins]` keys of [`settings`] and answers its path.
pub(crate) fn config(scratch: &Scratch) -> PathBuf {
    let settings = settings(scratch);
    let text = format!(
        "[plugins]\ndir = \"{}\"\nstate = \"{}\"\nsocket = \"{}\"\nenv_file = \"{}\"\n",
        settings.dir.display(),
        settings.state.display(),
        settings.socket.display(),
        settings.env_file.display(),
    );
    fs::write(&settings.config, text).expect("paseka.toml");
    settings.config
}

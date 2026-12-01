//! Packages in `plugins.dir` (ADR-0126 section 2, ADR-0129 section 1): `plugin.toml` read with
//! the strict TOML subset into C12's `Manifest`, the schemas and views the package ships and its
//! sha256.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use paseka_contracts::generated::c12::{
    Manifest, SettingType, Text, Tool, ToolKind, View, ViewKind,
};
use paseka_toml_subset::{Entry, Value as TomlValue};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// The C12 version this host speaks.
pub const CONTRACT: &str = "0.1.5";
/// The manifest's file name in a package.
pub const MANIFEST: &str = "plugin.toml";

/// One installed package.
#[derive(Debug, Clone, PartialEq)]
pub struct Package {
    /// Its directory.
    pub dir: PathBuf,
    /// Its manifest.
    pub manifest: Manifest,
}

/// Whether `name` is a plugin name: `^[a-z][a-z0-9_-]{0,31}$`.
pub fn is_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 32
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// The text of `text` in `lang` (`ru` or `en`), English when it has no such text.
pub fn text_in(text: &Text, lang: &str) -> String {
    match (&text.ru, lang) {
        (Some(ru), "ru") => ru.clone(),
        _ => text.en.clone(),
    }
}

/// Whether the C12 version `theirs` is compatible with [`CONTRACT`]: the same major, and while
/// the major is 0 the same minor.
pub fn compatible(theirs: &str) -> bool {
    let parts = |v: &str| -> Vec<String> { v.split('.').map(str::to_owned).collect() };
    let (ours, theirs) = (parts(CONTRACT), parts(theirs));
    if theirs.len() != 3 || ours.len() != 3 {
        return false;
    }
    if ours[0] == "0" {
        ours[0] == theirs[0] && ours[1] == theirs[1]
    } else {
        ours[0] == theirs[0]
    }
}

/// The checks of a `[[schedule]]` with `day_setting` (C12 0.1.5, ADR-0149): it names an `int`
/// setting, its time is an `at_setting` naming a `time` setting, and `days` is 1 to 7.
///
/// # Errors
/// One line naming the schedule and what is wrong.
pub fn check_schedules(manifest: &Manifest) -> Result<(), String> {
    let settings = manifest.setting.as_deref().unwrap_or_default();
    let typed =
        |key: &str, ty: SettingType| settings.iter().any(|s| s.key == key && s.r#type == ty);
    for schedule in manifest.schedule.as_deref().unwrap_or_default() {
        let id = &schedule.id;
        if let Some(days) = schedule.days
            && (schedule.day_setting.is_none() || !(1..=7).contains(&days))
        {
            return Err(format!(
                "schedule {id}: days is 1 to 7 and goes with day_setting"
            ));
        }
        let Some(day) = &schedule.day_setting else {
            continue;
        };
        if !typed(day, SettingType::Int) {
            return Err(format!(
                "schedule {id}: day_setting {day} is not an int setting of the plugin"
            ));
        }
        if schedule.cron.is_some() || schedule.every.is_some() {
            return Err(format!("schedule {id}: day_setting takes no cron or every"));
        }
        match &schedule.at_setting {
            Some(at) if typed(at, SettingType::Time) => {}
            _ => {
                return Err(format!(
                    "schedule {id}: day_setting needs an at_setting naming a time setting"
                ));
            }
        }
    }
    Ok(())
}

/// The JSON value of one TOML value.
fn json_of(value: &TomlValue) -> Value {
    match value {
        TomlValue::Str(s) => Value::String(s.clone()),
        TomlValue::Int(n) => Value::from(*n),
        TomlValue::Bool(b) => Value::Bool(*b),
        TomlValue::Strs(items) => Value::Array(items.iter().cloned().map(Value::String).collect()),
        TomlValue::Ints(items) => Value::Array(items.iter().map(|n| Value::from(*n)).collect()),
        // `paseka_toml_subset::parse` refuses floats: a manifest holds none.
        TomlValue::Float(n) => Value::from(*n),
    }
}

/// The JSON object of a table's entries: `<key>_en` and `<key>_ru` become the object `<key>`.
fn object_of(entries: &[Entry]) -> Map<String, Value> {
    let mut out = Map::new();
    for entry in entries {
        let value = json_of(&entry.value);
        let split = entry
            .key
            .rsplit_once('_')
            .filter(|(stem, lang)| !stem.is_empty() && (*lang == "en" || *lang == "ru"));
        if let Some((stem, lang)) = split {
            let slot = out
                .entry(stem.to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            if let Value::Object(texts) = slot {
                texts.insert(lang.to_owned(), value);
            }
            continue;
        }
        out.insert(entry.key.clone(), value);
    }
    out
}

/// The manifest of a `plugin.toml` text.
///
/// # Errors
/// The text is outside the subset, or its JSON form is not a C12 `Manifest`; one line.
pub fn parse(text: &str) -> Result<Manifest, String> {
    let doc =
        paseka_toml_subset::parse(text).map_err(|e| format!("line {}: {}", e.line, e.reason))?;
    let mut root = object_of(&doc.root);
    for table in &doc.tables {
        let value = Value::Object(object_of(&table.entries));
        if table.array {
            let slot = root
                .entry(table.name.clone())
                .or_insert_with(|| Value::Array(Vec::new()));
            match slot {
                Value::Array(items) => items.push(value),
                _ => {
                    return Err(format!(
                        "line {}: [[{}]] is also a key",
                        table.line, table.name
                    ));
                }
            }
        } else {
            root.insert(table.name.clone(), value);
        }
    }
    serde_json::from_value(Value::Object(root)).map_err(|e| format!("not a C12 manifest: {e}"))
}

impl Package {
    /// The package in `dir`, its manifest checked: its name is the directory's, its contract
    /// compatible, its tool names unique.
    ///
    /// # Errors
    /// One line naming what is wrong.
    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(MANIFEST);
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let manifest = parse(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let dir_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if !is_name(&manifest.name) || manifest.name != dir_name {
            return Err(format!(
                "{}: name {:?} is not the directory's name or not a plugin name",
                path.display(),
                manifest.name
            ));
        }
        if !compatible(&manifest.contract) {
            return Err(format!(
                "{}: contract {} is not compatible with C12 {CONTRACT}",
                path.display(),
                manifest.contract
            ));
        }
        let tools = manifest.tool.as_deref().unwrap_or_default();
        for (i, tool) in tools.iter().enumerate() {
            if tools[..i].iter().any(|t| t.name == tool.name) {
                return Err(format!("{}: tool {} twice", path.display(), tool.name));
            }
        }
        if let Some(evening) = &manifest.evening
            && !tools
                .iter()
                .any(|t| t.name == evening.tool && t.kind == ToolKind::Read)
        {
            return Err(format!(
                "{}: [evening] tool {} is not a read tool of the plugin",
                path.display(),
                evening.tool
            ));
        }
        if let Some(goals) = &manifest.goals
            && !tools
                .iter()
                .any(|t| t.name == goals.tool && t.kind == ToolKind::Read)
        {
            return Err(format!(
                "{}: [goals] tool {} is not a read tool of the plugin",
                path.display(),
                goals.tool
            ));
        }
        check_schedules(&manifest).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            dir: dir.to_path_buf(),
            manifest,
        })
    }

    /// The plugin's name.
    pub fn name(&self) -> &str {
        &self.manifest.name
    }

    /// Its tools.
    pub fn tools(&self) -> &[Tool] {
        self.manifest.tool.as_deref().unwrap_or_default()
    }

    /// Its tool `name`.
    pub fn tool(&self, name: &str) -> Option<&Tool> {
        self.tools().iter().find(|t| t.name == name)
    }

    /// Its `read` tool `name` listed in its `[[uses]]` of `used`, or why not.
    pub fn may_call(&self, used: &str, tool: &str) -> bool {
        self.manifest
            .uses
            .as_deref()
            .unwrap_or_default()
            .iter()
            .any(|u| {
                u.plugin == used
                    && u.tools
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .any(|t| t == tool)
            })
    }

    /// The JSON Schema a `<file>#<pointer>` reference of the package names.
    ///
    /// # Errors
    /// The file is outside the package, unreadable, not JSON, or the pointer names nothing.
    pub fn schema(&self, reference: &str) -> Result<Value, String> {
        let (file, pointer) = reference.split_once('#').unwrap_or((reference, ""));
        if file.is_empty() || file.starts_with('/') || file.split('/').any(|p| p == "..") {
            return Err(format!("schema {reference}: not a path in the package"));
        }
        let path = self.dir.join(file);
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let doc: Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        doc.pointer(pointer)
            .cloned()
            .ok_or_else(|| format!("{}: no {pointer}", path.display()))
    }

    /// The input schema of a tool, an open object schema when the package's reference fails.
    pub fn input_schema(&self, tool: &Tool) -> Value {
        self.schema(&tool.input).unwrap_or_else(|e| {
            eprintln!("paseka-plugins: {}: {e}", self.name());
            serde_json::json!({"type": "object"})
        })
    }

    /// The view `kind` the package ships, none when it has none.
    ///
    /// # Errors
    /// The file exists but is not a C12 `View`.
    pub fn view(&self, kind: ViewKind) -> Result<Option<View>, String> {
        let path = self
            .dir
            .join("views")
            .join(format!("{}.json", kind.as_str()));
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    /// The text of a factory prompt file of the package.
    ///
    /// # Errors
    /// The file is unreadable.
    pub fn prompt_text(&self, file: &str) -> Result<String, String> {
        let path = self.dir.join(file);
        fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Whether a tool is a `write` tool.
    pub fn writes(&self, tool: &str) -> bool {
        self.tool(tool).is_some_and(|t| t.kind == ToolKind::Write)
    }

    /// The sha256 of the package: of the sorted lines `<relative path> <sha256 of the file>`.
    ///
    /// # Errors
    /// A file cannot be read.
    pub fn sha256(&self) -> Result<String, String> {
        let mut files = Vec::new();
        walk(&self.dir, &mut files)?;
        files.sort();
        let mut list = String::new();
        for file in &files {
            let bytes = fs::read(file).map_err(|e| format!("{}: {e}", file.display()))?;
            let rel = file.strip_prefix(&self.dir).unwrap_or(file);
            let _ = writeln!(list, "{} {}", rel.display(), hex(&Sha256::digest(&bytes)));
        }
        Ok(hex(&Sha256::digest(list.as_bytes())))
    }
}

/// Lower-case hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if kind.is_dir() {
            walk(&path, out)?;
        } else if kind.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

/// The packages of `dir` by name, and one line per directory that is not a valid package.
pub fn discover(dir: &Path) -> (Vec<Package>, Vec<String>) {
    let mut packages = Vec::new();
    let mut faults = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return (packages, faults);
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join(MANIFEST).is_file())
        .collect();
    dirs.sort();
    for dir in dirs {
        match Package::load(&dir) {
            Ok(package) => packages.push(package),
            Err(e) => faults.push(e),
        }
    }
    (packages, faults)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOML: &str = r#"
name = "example"
version = "0.1.0"
contract = "0.1.0"
class = "product"
default_enabled = false
title_en = "Example"
title_ru = "Пример"
summary_en = "Keeps a ledger."
program = "paseka-plugin-example"

[rights]
network = ["example.invalid:443"]
hive = true

[[tool]]
name = "example_add"
kind = "write"
faces = ["agent", "client"]
description_en = "Adds."
input = "schema/tools.json#/example_add/input"

[[tool]]
name = "example_day"
kind = "read"
faces = ["client"]
description_en = "A day."
input = "schema/tools.json#/example_day/input"

[[on]]
event = "core.day_closed"
tool = "example_add"
"#;

    #[test]
    fn a_manifest_reads_into_c12_with_texts_and_arrays_of_tables() {
        let m = parse(TOML).unwrap();
        assert_eq!(m.name, "example");
        assert_eq!(m.title.ru.as_deref(), Some("Пример"));
        assert_eq!(m.summary.ru, None);
        assert_eq!(m.tool.as_ref().map(Vec::len), Some(2));
        assert_eq!(m.on.as_ref().map(Vec::len), Some(1));
        assert_eq!(text_in(&m.summary, "ru"), "Keeps a ledger.");
        assert!(parse("name = \"x\"\nunknown = 1\n").is_err());
        assert!(parse("name = 1.5\n").is_err());
    }

    #[test]
    fn names_and_contract_versions() {
        assert!(is_name("nutrition") && is_name("a-b_c1"));
        assert!(
            !is_name("Nutrition") && !is_name("1a") && !is_name("") && !is_name(&"a".repeat(33))
        );
        assert!(compatible("0.1.0") && compatible("0.1.7"));
        assert!(!compatible("0.2.0") && !compatible("1.1.0") && !compatible("0.1"));
    }
}

//! The databases Litestream replicates (ADR-0118 section 16): each one's replica and the
//! Litestream config `paseka-backup litestream-config` prints, whose secrets and age keys are only
//! `${VAR}` references Litestream expands from its environment.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::config::{Config, R2, Replicated};
use crate::shown;

/// The directory of the replicas in the R2 bucket, beside the restic repository at its root.
pub const BUCKET_DIR: &str = "litestream";
/// The line of `plan` and `litestream-config` while `[replication] enabled` is false.
pub const OFF: &str = "replication is off: set enabled = true in [replication] of backup.toml to \
     hand the core's databases and replicate = true states to Litestream";
/// Litestream's S3 access key id.
pub const ENV_ACCESS_KEY_ID: &str = "LITESTREAM_ACCESS_KEY_ID";
/// Litestream's S3 secret access key.
pub const ENV_SECRET_ACCESS_KEY: &str = "LITESTREAM_SECRET_ACCESS_KEY";
/// The age identity that decrypts the replicas.
pub const ENV_AGE_IDENTITY: &str = "LITESTREAM_AGE_IDENTITY";
/// The age recipient the replicas are encrypted to.
pub const ENV_AGE_RECIPIENT: &str = "LITESTREAM_AGE_RECIPIENT";

/// Where a database's replica is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// `<path>` in `bucket` at `endpoint`, R2's S3 API.
    S3 {
        /// `https://<account_id>.r2.cloudflarestorage.com`.
        endpoint: String,
        /// The bucket of the stash entry.
        bucket: String,
        /// `litestream/<module>/<name>`.
        path: String,
    },
    /// `<dir>/<module>/<name>` under `[replication] dir`.
    File(PathBuf),
}

impl fmt::Display for Target {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Target::S3 {
                endpoint,
                bucket,
                path,
            } => write!(f, "s3 {endpoint}/{bucket}/{path}"),
            Target::File(path) => write!(f, "file {}", shown(path)),
        }
    }
}

/// The replica of `db`: in the R2 bucket when the stash gave one, else under `[replication] dir`.
pub fn target(config: &Config, db: &Replicated) -> Target {
    match &config.r2 {
        R2::Added {
            endpoint, bucket, ..
        } => Target::S3 {
            endpoint: endpoint.clone(),
            bucket: bucket.clone(),
            path: format!("{BUCKET_DIR}/{}/{}", db.module, db.name),
        },
        R2::Absent | R2::NotSetUp | R2::Failed(_) => {
            Target::File(config.replication.dir.join(&db.module).join(&db.name))
        }
    }
}

/// Litestream's shadow directory `.<name>-litestream` beside the database at `path`.
pub fn shadow_dir(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}-litestream"))
}

/// The stdout of `litestream-config`: the Litestream YAML of every replicated database, an R2
/// target not set up named in a comment, or one line while replication is off or replicates
/// nothing.
///
/// # Errors
/// The R2 entry's failure line, or a value holding `$`, which Litestream would expand.
pub fn litestream_config(config: &Config) -> Result<String, String> {
    if !config.replication.enabled {
        return Ok(format!("{OFF}\n"));
    }
    if let R2::Failed(line) = &config.r2 {
        return Err(line.clone());
    }
    if config.replication.databases.is_empty() {
        return Ok("no database is replicated\n".to_owned());
    }
    let r = &config.replication;
    let mut lines = vec![
        "# Written by paseka-backup litestream-config; Litestream fills each variable reference \
         from its environment."
            .to_owned(),
    ];
    if let R2::NotSetUp = config.r2 {
        lines.push(format!("# {}", crate::plan::r2_not_set_up()));
    }
    lines.push("dbs:".to_owned());
    for db in &r.databases {
        lines.push(format!("  - path: {}", quoted(&db.path.to_string_lossy())?));
        lines.push("    replicas:".to_owned());
        let mut keys: Vec<(&str, String)> = Vec::new();
        match target(config, db) {
            Target::S3 {
                endpoint,
                bucket,
                path,
            } => {
                keys.push(("type", "s3".to_owned()));
                keys.push(("endpoint", quoted(&endpoint)?));
                keys.push(("bucket", quoted(&bucket)?));
                keys.push(("path", quoted(&path)?));
                keys.push(("region", "auto".to_owned()));
                keys.push(("force-path-style", "true".to_owned()));
                keys.push(("access-key-id", reference(ENV_ACCESS_KEY_ID)));
                keys.push(("secret-access-key", reference(ENV_SECRET_ACCESS_KEY)));
            }
            Target::File(path) => {
                keys.push(("type", "file".to_owned()));
                keys.push(("path", quoted(&path.to_string_lossy())?));
            }
        }
        keys.push(("sync-interval", r.sync_interval.clone()));
        keys.push(("snapshot-interval", r.snapshot_interval.clone()));
        keys.push(("retention", r.retention.clone()));
        for (n, (key, value)) in keys.into_iter().enumerate() {
            let lead = if n == 0 { "      - " } else { "        " };
            lines.push(format!("{lead}{key}: {value}"));
        }
        lines.extend([
            "        age:".to_owned(),
            "          identities:".to_owned(),
            format!("            - {}", reference(ENV_AGE_IDENTITY)),
            "          recipients:".to_owned(),
            format!("            - {}", reference(ENV_AGE_RECIPIENT)),
        ]);
    }
    lines.push(String::new());
    Ok(lines.join("\n"))
}

/// `"${name}"`, which Litestream replaces with the variable's value.
fn reference(name: &str) -> String {
    format!("\"${{{name}}}\"")
}

/// `value` as a YAML double-quoted scalar, which JSON's string syntax is.
fn quoted(value: &str) -> Result<String, String> {
    if value.contains('$') {
        return Err(format!(
            "paseka-backup: litestream-config: {value} holds $, which Litestream would expand"
        ));
    }
    Ok(serde_json::Value::String(value.to_owned()).to_string())
}

//! `paseka-backup r2-bucket BUCKET` (ADR-0163 section 5): the stash entry of the R2 target with
//! another bucket, for a host that goes on with the backup of a host of another hostname.

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use paseka_stash::r2::{BUCKET_RULE, COMMENT, ENTRY, TOKEN, Target, valid_bucket};
use paseka_stash::{Secret, Store};

use crate::{Dirs, config, escape_controls, unwritten};

/// Writes `bucket` into the entry of the stash and says so on `out`; returns the exit code.
pub fn set(dirs: &Dirs, bucket: &str, mut out: impl Write) -> u8 {
    let text = match replaced(dirs, bucket) {
        Ok(before) => format!(
            "r2-bucket: {ENTRY}: bucket {before} -> {bucket}\n\
             r2-bucket: a host that still backs up into {bucket} must be stopped first: two hosts \
             would write the same replicas\n\
             r2-bucket: paseka-backup snapshots r2 shows whether it is the right one; a running \
             paseka-backup-replicate.service takes it at its next start\n"
        ),
        Err(reason) => {
            eprintln!("paseka-backup: r2-bucket: {reason}");
            return 1;
        }
    };
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", unwritten(&e));
            1
        }
    }
}

/// The bucket the entry named before `bucket` took its place.
fn replaced(dirs: &Dirs, bucket: &str) -> Result<String, String> {
    if !valid_bucket(bucket) {
        return Err(format!(
            "{}: a bucket {BUCKET_RULE}",
            escape_controls(bucket)
        ));
    }
    let store = Store::new(config::stash(dirs)?);
    let value = store
        .get(ENTRY)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            format!("the stash holds no {ENTRY}; save the token with /secret {TOKEN} first")
        })?;
    let mut target = Target::parse(&value).map_err(|e| format!("stash entry {ENTRY}: {e}"))?;
    let before = std::mem::replace(&mut target.bucket, bucket.to_owned());
    let secret = Secret {
        name: ENTRY.to_owned(),
        comment: COMMENT.to_owned(),
        value: target.to_json(),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    store.put(&secret, now).map_err(|e| e.to_string())?;
    Ok(before)
}

//! What Litestream still has to copy of a database (ADR-0118 section 16): its live WAL compared
//! with the shadow WAL, the copy Litestream keeps in `.<name>-litestream` and ships from. A
//! checkpoint moves the database file's time without a new frame, so the time alone does not say
//! that a replica lacks something.

use std::fs::{self, File};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::replicate::shadow_dir;

/// The WAL file's header: magic, version, page size, checkpoint number, two salts, checksum.
const WAL_HEADER: usize = 32;
/// The header before each page: page number, database size after a commit (0 in a frame that ends
/// no transaction), the WAL header's two salts, checksum.
const FRAME_HEADER: usize = 24;

/// When Litestream last copied frames of `db` into the current generation's newest shadow WAL, if
/// that shadow WAL holds every committed frame of the live `-wal`. None when it does not, or when
/// that cannot be told: a WAL absent, empty or begun anew since, no generation, an unreadable file.
pub(crate) fn copied_at(db: &Path) -> Option<SystemTime> {
    let shadow = File::open(newest_shadow_wal(db)?).ok()?;
    let copied = shadow.metadata().ok()?;
    let mut wal = db.as_os_str().to_owned();
    wal.push("-wal");
    let live = File::open(PathBuf::from(wal)).ok()?;
    let mut header = [0; WAL_HEADER];
    let mut copied_header = [0; WAL_HEADER];
    live.read_exact_at(&mut header, 0).ok()?;
    shadow.read_exact_at(&mut copied_header, 0).ok()?;
    let end = copied.len();
    if header != copied_header || live.metadata().ok()?.len() < end {
        return None;
    }
    if commits_after(&live, &header, end).ok()? {
        return None;
    }
    copied.modified().ok()
}

/// `<shadow>/generations/<current>/wal/<index>.wal` of the highest index; the names are eight hex
/// digits, so their order is the indexes'.
fn newest_shadow_wal(db: &Path) -> Option<PathBuf> {
    let shadow = shadow_dir(db);
    let generation = fs::read_to_string(shadow.join("generation")).ok()?;
    let generation = generation.trim();
    if generation.is_empty() || !generation.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    fs::read_dir(shadow.join("generations").join(generation).join("wal"))
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|e| e == "wal"))
        .max()
}

/// Whether `wal` holds a commit at or after the byte `at`. Frames with other salts than `header`
/// are left from before the WAL began anew; ones without a later commit are of a transaction that
/// is still open or was rolled back.
fn commits_after(wal: &File, header: &[u8; WAL_HEADER], mut at: u64) -> std::io::Result<bool> {
    let page = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
    let mut frame = [0; FRAME_HEADER];
    loop {
        match wal.read_exact_at(&mut frame, at) {
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
            read => read?,
        }
        if frame[8..16] != header[16..24] {
            return Ok(false);
        }
        if frame[4..8] != [0; 4] {
            return Ok(true);
        }
        at += u64::from(page) + FRAME_HEADER as u64;
    }
}

//! Synthetic `TZif` files of zones with a POSIX rule, so that a test does not depend on the host's
//! zone database. A test crate uses them with `mod zone_files;`.

use std::fs;
use std::path::Path;

/// A `TZif` file of zone `name` under `dir` without transitions: one local time type of
/// `offset` and `abbrev`, then the POSIX rule `footer`.
pub(crate) fn zone_file(dir: &Path, name: &str, offset: i32, abbrev: &str, footer: &str) {
    let header = |out: &mut Vec<u8>| {
        out.extend_from_slice(b"TZif2");
        out.extend_from_slice(&[0; 15]);
        let chars = u32::try_from(abbrev.len() + 1).unwrap();
        for count in [0u32, 0, 0, 0, 1, chars] {
            out.extend_from_slice(&count.to_be_bytes());
        }
    };
    let data = |out: &mut Vec<u8>| {
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(abbrev.as_bytes());
        out.push(0);
    };
    let mut bytes = Vec::new();
    header(&mut bytes);
    data(&mut bytes);
    header(&mut bytes);
    data(&mut bytes);
    bytes.extend_from_slice(format!("\n{footer}\n").as_bytes());
    let path = dir.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

/// UTC+1, UTC+2 from the last Sunday of March to the last of October.
pub(crate) fn central_european_zone(dir: &Path, name: &str) {
    zone_file(dir, name, 3600, "CET", "CET-1CEST,M3.5.0,M10.5.0/3");
}

//! Zones through the public API: loading by name, refused names and files, the POSIX rule's
//! boundaries, local time at both ends of the Unix time range, and day counts.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use paseka_civil::{Error, Zone, civil_from_days, days_from_civil};

/// Wednesday, 2026-07-01 12:00:00 UTC.
const SUMMER: i64 = 1_782_907_200;

/// A fresh directory under the system temporary directory, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "paseka-civil-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).expect("scratch");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// A `TZif` version 2 file without transitions: one local time type of `offset` and `abbrev`,
/// then the POSIX rule `footer`.
fn tzif(offset: i32, abbrev: &str, footer: &str) -> Vec<u8> {
    let header = |out: &mut Vec<u8>| {
        out.extend_from_slice(b"TZif2");
        out.extend_from_slice(&[0; 15]);
        let chars = u32::try_from(abbrev.len() + 1).expect("chars");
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
    bytes
}

/// UTC+2, UTC+3 from the last Sunday of March to the last of October.
fn eastern_european_tzif() -> Vec<u8> {
    tzif(7200, "EET", "EET-2EEST,M3.5.0/3,M10.5.0/4")
}

/// A `TZif` version 1 header with the six counts, then one local time type of UTC+2 `EET`.
fn tzif_v1(isutcnt: u32, isstdcnt: u32, leapcnt: u32) -> Vec<u8> {
    let mut bytes = b"TZif\0".to_vec();
    bytes.extend_from_slice(&[0; 15]);
    for count in [isutcnt, isstdcnt, leapcnt, 0, 1, 4] {
        bytes.extend_from_slice(&count.to_be_bytes());
    }
    bytes.extend_from_slice(&7200i32.to_be_bytes());
    bytes.extend_from_slice(&[0, 0]);
    bytes.extend_from_slice(b"EET\0");
    bytes
}

fn write_zone(dir: &Path, name: &str, bytes: &[u8]) {
    let path = dir.join(name);
    fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    fs::write(path, bytes).expect("zone file");
}

#[test]
fn header_counts_past_the_end_of_the_file_are_refused() {
    assert_eq!(
        Zone::from_tzif(&tzif_v1(0, 0, 0))
            .expect("zone")
            .offset_at(0),
        7200
    );
    for counts in [(u32::MAX, u32::MAX, u32::MAX), (0, 0, u32::MAX), (1, 0, 0)] {
        assert_eq!(
            Zone::from_tzif(&tzif_v1(counts.0, counts.1, counts.2)),
            None,
            "{counts:?}"
        );
    }
}

#[test]
fn a_daylight_rule_answers_at_both_ends_of_the_unix_time_range() {
    let zone = Zone::from_tzif(&eastern_european_tzif()).expect("zone");
    assert_eq!(zone.offset_at(i64::MAX), 7200);
    assert_eq!(zone.offset_at(i64::MIN), 7200);
}

#[test]
fn local_time_is_exact_at_both_ends_of_the_unix_time_range() {
    let zone = Zone::from_tzif(&eastern_european_tzif()).expect("zone");
    let latest = zone.local(i64::MAX);
    assert_eq!(
        (latest.dmy_hm(), latest.second, latest.offset),
        ("04.12.292277026596 17:30".to_owned(), 7, 7200)
    );
    let earliest = zone.local(i64::MIN);
    assert_eq!(
        (earliest.dmy_hm(), earliest.second, earliest.offset),
        ("27.01.-292277022657 10:29".to_owned(), 52, 7200)
    );
}

#[test]
fn a_zone_name_must_be_relative_and_present() {
    let dir = Scratch::new();
    write_zone(&dir.0, "Fixture/Capital", &eastern_european_tzif());
    for bad in [
        "",
        "/Fixture/Capital",
        "Fixture/../Capital",
        "Fixture//Capital",
        "Fixture/Capital ",
    ] {
        assert!(
            matches!(Zone::named(bad, &[dir.0.as_path()]), Err(Error::BadName(_))),
            "{bad:?}"
        );
    }
    assert!(matches!(
        Zone::named("Fixture/Nowhere", &[dir.0.as_path()]),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn a_named_zone_is_read_from_the_first_directory_that_holds_it() {
    let (empty, first, second) = (Scratch::new(), Scratch::new(), Scratch::new());
    write_zone(&first.0, "Test/East", &eastern_european_tzif());
    write_zone(&second.0, "Test/East", &tzif(-10_800, "-03", "<-03>3"));
    let dirs = [empty.0.as_path(), first.0.as_path(), second.0.as_path()];
    let found = Zone::named("Test/East", &dirs).expect("zone");
    assert_eq!(found.name(), Some("Test/East"));
    assert_eq!(found.offset_at(SUMMER), 10_800);
    assert_eq!(
        Zone::from_tzif(&eastern_european_tzif())
            .expect("zone")
            .name(),
        None
    );
}

#[test]
fn a_zone_switches_at_its_rule_boundaries() {
    let dir = Scratch::new();
    write_zone(&dir.0, "Fixture/East", &eastern_european_tzif());
    write_zone(&dir.0, "Fixture/South", &tzif(-10_800, "-03", "<-03>3"));
    let east = Zone::named("Fixture/East", &[dir.0.as_path()]).expect("zone");
    // 2026-03-29 01:00 and 2026-10-25 01:00 UTC.
    let (start, end) = (1_774_746_000, 1_792_890_000);
    let at = |t: i64| {
        let local = east.at(t);
        (local.offset, local.abbrev.clone())
    };
    assert_eq!(at(start - 1), (7200, "EET".to_owned()));
    assert_eq!(at(start), (10_800, "EEST".to_owned()));
    assert_eq!(at(end - 1), (10_800, "EEST".to_owned()));
    assert_eq!(at(end), (7200, "EET".to_owned()));
    let south = Zone::named("Fixture/South", &[dir.0.as_path()]).expect("zone");
    assert_eq!(south.at(SUMMER).offset, -10_800);
    assert_eq!(south.at(SUMMER).abbrev, "-03");
    fs::write(dir.0.join("Fixture/Broken"), "not a zone file").expect("write");
    assert!(matches!(
        Zone::named("Fixture/Broken", &[dir.0.as_path()]),
        Err(Error::Malformed(_))
    ));
}

#[test]
fn civil_round_trip() {
    for days in [-1, 0, 59, 365, 10_957, 20_000, 24_000] {
        let (y, m, d) = civil_from_days(days);
        assert_eq!(days_from_civil(y, i64::from(m), i64::from(d)), days);
    }
    assert_eq!(civil_from_days(0), (1970, 1, 1));
}

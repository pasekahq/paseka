//! Zone files through `Zone::from_tzif`: header counts larger than the file are refused, and a
//! daylight rule answers at both ends of the Unix time range.

use paseka_engine::zone::Zone;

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

/// A `TZif` version 2 file without transitions: UTC+2, UTC+3 from the last Sunday of March to
/// the last of October.
fn eastern_european_tzif() -> Vec<u8> {
    let header = |out: &mut Vec<u8>| {
        out.extend_from_slice(b"TZif2");
        out.extend_from_slice(&[0; 15]);
        for count in [0u32, 0, 0, 0, 1, 4] {
            out.extend_from_slice(&count.to_be_bytes());
        }
    };
    let data = |out: &mut Vec<u8>| {
        out.extend_from_slice(&7200i32.to_be_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(b"EET\0");
    };
    let mut bytes = Vec::new();
    header(&mut bytes);
    data(&mut bytes);
    header(&mut bytes);
    data(&mut bytes);
    bytes.extend_from_slice(b"\nEET-2EEST,M3.5.0/3,M10.5.0/4\n");
    bytes
}

#[test]
fn header_counts_past_the_end_of_the_file_are_refused() {
    assert_eq!(
        Zone::from_tzif(&tzif_v1(0, 0, 0))
            .expect("zone")
            .at(0)
            .offset,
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
    assert_eq!(zone.at(i64::MAX).offset, 7200);
    assert_eq!(zone.at(i64::MIN).offset, 7200);
}

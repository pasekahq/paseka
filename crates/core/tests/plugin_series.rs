//! The hive series of the plugins' schedules (ADR-0129 section 9) when the hive's CLI fails: a
//! lost answer leaves no second series and none the host does not stop, one refused schedule
//! holds up no other, and a cron line that names no time is refused when its plugin is turned on.
//! The hive is a scripted CLI that, like the real one, answers a known `--idem` by the card made
//! first. Fictional packages only.

#![allow(missing_docs, clippy::unwrap_used)]

mod common;

use std::fs;

use common::Scratch;
use common::packages::{head, settings, write_package};
use paseka_contracts::generated::c12::RefusalCode;
use paseka_core::plugins::series::HiveCli;
use paseka_core::plugins::{Host, Settings};

/// Keeps a file `cards/<id>` with the idempotency key of each series made. While `lost` is there a
/// `create` makes its card and fails; it refuses the cron line of `refused`, with exit 2.
const HIVE: &str = r#"#!/bin/sh
cd "$(dirname "$HIVE_CONFIG")" || exit 1
mkdir -p cards
printf '%s\n' "$*" >> log
case "$1" in
create)
  for a in "$@"; do case "$a" in --idem=*) idem=${a#--idem=} ;; --cron=*) cron=${a#--cron=} ;; esac; done
  [ -e refused ] && [ "$cron" = "$(cat refused)" ] && { echo 'hive: card rejected: invalid cron' >&2; exit 2; }
  card=$(grep -lxF "$idem" cards/* 2>/dev/null | head -n 1)
  if [ -z "$card" ]; then card=cards/h_$(ls cards | wc -l); echo "$idem" > "$card"; fi
  [ -e lost ] && { echo 'connection lost' >&2; exit 1; }
  printf '{"id": "%s"}\n' "${card#cards/}" ;;
stop) [ -e "cards/$2" ] || { echo "unknown card $2" >&2; exit 2; }; echo "$2" >> stopped ;;
esac
"#;

/// A host with the hive [`HIVE`] over a package for each `(name, cron)`, all turned on.
fn host(scratch: &Scratch, plugins: &[(&str, &str)]) -> Host {
    for (name, cron) in plugins {
        let schedule = format!(
            "{}\n[[schedule]]\nid = \"ask\"\ncron = \"{cron}\"\ntext_en = \"Anything new?\"\nquiet_hours = true\n",
            head(name, "product")
        );
        write_package(&scratch.0.join("plugins"), name, &schedule);
    }
    let script = scratch.0.join("hive.sh");
    fs::write(&script, HIVE).unwrap();
    let host = Host::open(Settings {
        hive: Some(HiveCli {
            argv: vec!["/bin/sh".to_owned(), script.to_str().unwrap().to_owned()],
            config: scratch.0.join("hive.toml"),
        }),
        ..settings(scratch)
    })
    .unwrap();
    for (name, _) in plugins {
        host.enable(name, "en").unwrap();
    }
    host
}

/// How many series the hive made.
fn made(scratch: &Scratch) -> usize {
    fs::read_dir(scratch.0.join("cards")).unwrap().count()
}

/// The cards the hive stopped, in order.
fn stopped(scratch: &Scratch) -> Vec<String> {
    let text = fs::read_to_string(scratch.0.join("stopped")).unwrap_or_default();
    text.lines().map(str::to_owned).collect()
}

#[test]
fn a_lost_answer_leaves_one_series_which_the_host_can_stop() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("notes", "0 9 * * *")]);
    let lost = scratch.0.join("lost");
    fs::write(&lost, "").unwrap();
    let failed = host.sync_series().unwrap_err();
    assert!(failed.contains("connection lost"), "{failed}");
    assert_eq!(made(&scratch), 1);

    fs::remove_file(&lost).unwrap();
    // The key names the second of the first try, so the retry must not make a new one.
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    assert_eq!(host.sync_series(), Ok(1));
    assert_eq!(made(&scratch), 1, "the retry found the card");
    assert_eq!(host.sync_series(), Ok(0));

    host.disable("notes", "en").unwrap();
    assert_eq!(host.sync_series(), Ok(1));
    assert_eq!(stopped(&scratch), ["h_0"]);
}

#[test]
fn a_series_whose_answer_was_lost_is_stopped_with_its_plugin() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("notes", "0 9 * * *")]);
    let lost = scratch.0.join("lost");
    fs::write(&lost, "").unwrap();
    host.sync_series().unwrap_err();
    fs::remove_file(&lost).unwrap();
    host.disable("notes", "en").unwrap();
    assert_eq!(host.sync_series(), Ok(1));
    assert_eq!(
        (made(&scratch), stopped(&scratch)),
        (1, vec!["h_0".to_owned()])
    );
    assert_eq!(host.sync_series(), Ok(0));

    // Turned on again it gets a series of its own, not the stopped one.
    host.enable("notes", "en").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1_100));
    assert_eq!(host.sync_series(), Ok(1));
    assert_eq!(made(&scratch), 2);
}

#[test]
fn a_schedule_the_hive_refuses_holds_up_no_other() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[("alpha", "0 9 31 2 *"), ("beta", "0 9 * * *")]);
    fs::write(scratch.0.join("refused"), "0 9 31 2 *").unwrap();
    let failed = host.sync_series().unwrap_err();
    assert!(failed.contains("alpha ask: "), "{failed}");
    assert!(!failed.contains("beta"), "{failed}");
    assert_eq!(made(&scratch), 1, "beta has its series");

    // Nothing was made for the refused one, so there is nothing to stop.
    host.disable("alpha", "en").unwrap();
    assert_eq!(host.sync_series(), Ok(0));
    assert_eq!(stopped(&scratch), Vec::<String>::new());
}

#[test]
fn a_plugin_with_a_cron_line_that_names_no_time_is_not_turned_on() {
    let scratch = Scratch::new();
    let host = host(&scratch, &[]);
    let schedule = format!(
        "{}\n[[schedule]]\nid = \"ask\"\ncron = \"0 25 * * *\"\nquiet_hours = true\n",
        head("notes", "product")
    );
    write_package(&scratch.0.join("plugins"), "notes", &schedule);
    let refused = host.enable("notes", "en").unwrap_err();
    assert_eq!(refused.code, RefusalCode::Invalid);
    assert!(
        refused.message.contains("25 is no hour"),
        "{}",
        refused.message
    );
    assert!(!host.enabled("notes"));
}

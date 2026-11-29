//! `paseka report ...` runs `paseka-engine` from its own directory with the arguments unchanged.

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

use common::Scratch;

const PASEKA: &str = env!("CARGO_BIN_EXE_paseka");

#[test]
fn paseka_report_execs_the_engine_sibling_with_its_arguments() {
    let scratch = Scratch::under(Path::new(env!("CARGO_TARGET_TMPDIR")));
    let bin = scratch.0.join("bin");
    fs::create_dir(&bin).expect("bin");
    // A link opens nothing for writing, so a concurrent test's fork cannot make its exec ETXTBSY.
    fs::hard_link(PASEKA, bin.join("paseka")).expect("link paseka");
    let run = || {
        Command::new(bin.join("paseka"))
            .args(["report", "export", "--out", "x.ndjson"])
            .output()
            .expect("run paseka")
    };

    let out = run();
    let expected = fs::canonicalize(&bin).expect("bin").join("paseka-engine");
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains(&format!("cannot run {}", expected.display())),
        "{out:?}"
    );
    assert_eq!(out.status.code(), Some(1));

    symlink("/bin/echo", bin.join("paseka-engine")).expect("link echo");
    let out = run();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "report export --out x.ndjson\n"
    );
}

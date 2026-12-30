//! `replay_helper FILE`: writes FILE to stdout, its first line at once and then one answer for each
//! request line it reads, closes stdout when FILE ends, then reads stdin to its end; stands in for
//! `paseka-garden-embed` so the daemon's pipe code reads exactly the bytes the fuzzer chose.
//! Keeping stdin open until the daemon closes it means the daemon's writes never meet a closed pipe
//! (a libFuzzer process does not ignore SIGPIPE as a Rust `main` does), and closing stdout after
//! the last byte makes every read after the given bytes end without waiting for a deadline.
mod replay;

use std::fs::File;
use std::io::Read;
use std::os::fd::FromRawFd;

fn main() {
    let path = std::env::args_os().nth(1).expect("FILE");
    let bytes = std::fs::read(path).unwrap_or_default();
    // SAFETY: descriptor 1 is this process's stdout, open at start; nothing else uses it after
    // this File takes it, and dropping the File closes it.
    let out = unsafe { File::from_raw_fd(1) };
    let mut stdin = std::io::stdin().lock();
    let _ = replay::replay(&bytes, &mut stdin, out);
    let mut sink = Vec::new();
    let _ = stdin.read_to_end(&mut sink);
}

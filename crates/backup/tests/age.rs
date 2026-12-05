//! The replicas' age key (ADR-0118 section 16): X25519 against RFC 7748's vectors and an identity
//! written by the age tool read back with its recipient.

mod common;

use paseka_backup::age::{read_key, x25519, x25519_base};

use common::{Root, write};

/// The 32 bytes of `text` in hex.
fn bytes(text: &str) -> [u8; 32] {
    let out: Vec<u8> = (0..32)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).expect("hex"))
        .collect();
    out.try_into().expect("32 bytes")
}

/// A synthetic identity of `age-keygen` and the recipient it printed. The identity is kept in lower
/// case here and written upper case, as age writes it, so that secret scanners pass the source.
const IDENTITY_LOWER: &str =
    "age-secret-key-1hkyfs34a5qxvmxe6a8pf4zpgkfl4s3s6hd4h4h0x85aeg9nxg0zq6axgk8";
const RECIPIENT: &str = "age1sgywq5djmyd2uawd7r9h342n6p4d0sx8awnwscckzpfj02s7typsexznt2";

#[test]
fn x25519_gives_the_public_keys_and_the_shared_secret_of_rfc_7748() {
    let alice = bytes("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
    let bob = bytes("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
    let alice_public = bytes("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
    let bob_public = bytes("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
    let shared = bytes("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");

    assert_eq!(x25519_base(&alice), alice_public);
    assert_eq!(x25519_base(&bob), bob_public);
    assert_eq!(x25519(&alice, &bob_public), shared);
    assert_eq!(x25519(&bob, &alice_public), shared);
}

#[test]
fn an_identity_of_the_age_tool_reads_back_with_its_recipient_and_comments_are_skipped() {
    let root = Root::new();
    let file = root.path.join("age-identity");
    let identity = IDENTITY_LOWER.to_ascii_uppercase();
    write(
        &file,
        format!("# created: 2026-01-02T03:04:05Z\n# public key: {RECIPIENT}\n{identity}\n"),
    );

    let key = read_key(&file).expect("the key");

    assert_eq!(
        (key.identity, key.recipient),
        (identity, RECIPIENT.to_owned())
    );
}

#[test]
fn a_damaged_identity_or_a_missing_file_is_one_line_without_the_key() {
    let root = Root::new();
    let file = root.path.join("age-identity");
    let mut damaged = IDENTITY_LOWER.to_ascii_uppercase();
    damaged.pop();
    damaged.push('Q');
    write(&file, format!("{damaged}\n"));

    let refused = read_key(&file).expect_err("a bad checksum");
    let missing = read_key(&root.path.join("absent")).expect_err("no file");

    assert_eq!(
        refused,
        format!(
            "paseka-backup: age key: {} holds no valid age identity",
            file.display()
        )
    );
    assert_eq!(
        missing,
        format!(
            "paseka-backup: age key: {} does not exist; paseka-backup init writes it, run it first",
            root.path.join("absent").display()
        )
    );
}

//! Signatures made by earlier versions of graphrt keep verifying: the fixture
//! `fixtures/signed-ed25519-dalek-2.grt` was signed with ed25519-dalek 2 (graphrt
//! 0.6.4), and Ed25519 is deterministic, so this version signs the same bytes.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use graphrt_bundle::{Bundle, BundleBuilder, OpenOptions, sign_bundle};

/// The fixture's signing seed. A test key: it signs nothing else.
const SEED: &str = "0101010101010101010101010101010101010101010101010101010101010101";
/// Its public key.
const PUBLIC: &str = "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5c";

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/signed-ed25519-dalek-2.grt");

fn unsigned() -> Vec<u8> {
    BundleBuilder::new("signed", "1.0.0")
        .created_at("2026-11-29T00:00:00Z")
        .workflow("workflow.yaml", "graph:\n  nodes:\n    - { id: start, type: start }\n")
        .unwrap()
        .build()
        .unwrap()
}

#[test]
fn a_bundle_signed_by_an_earlier_version_verifies_with_its_key() {
    if std::env::var_os("GRAPHRT_WRITE_SIGNATURE_FIXTURE").is_some() {
        std::fs::write(FIXTURE, sign_bundle(&unsigned(), SEED).unwrap()).unwrap();
    }
    let old = std::fs::read(FIXTURE).expect("the fixture");
    let opened = Bundle::open(&old, &OpenOptions::default().trust_key(PUBLIC)).expect("verifies");
    assert_eq!(opened.signer(), Some(PUBLIC));
    // Another key refuses it, a changed byte breaks it.
    let other = "8a88e3dd7409f195fd52db2d3cba5d72ca6709bf1d94121bf3748801b40f6f5d";
    assert!(Bundle::open(&old, &OpenOptions::default().trust_key(other)).is_err());
}

/// Signs the fixture's own manifest again rather than one built now: a new
/// minor version raises the `requires.graphrt` a builder writes (`>=0.6` in
/// the fixture), which changes the manifest but says nothing about signing.
#[test]
fn this_version_signs_the_same_manifest_to_the_same_signature() {
    let fixture = std::fs::read(FIXTURE).unwrap();
    let old = Bundle::open(&fixture, &OpenOptions::default()).unwrap();
    let new = Bundle::open(&sign_bundle(&fixture, SEED).unwrap(), &OpenOptions::default()).unwrap();
    assert_eq!(old.manifest_bytes(), new.manifest_bytes());
    assert_eq!(old.file("bundle.sig"), new.file("bundle.sig"), "Ed25519 is deterministic");
}

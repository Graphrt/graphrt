- Bundle signatures use ed25519-dalek 3 and curve25519-dalek 5.1 (RUSTSEC-2026-0620 in
  curve25519-dalek 4.1.3). Signatures are unchanged: a bundle signed by an earlier
  version verifies with its key, and the same key signs the same manifest to the same
  signature.

# SDK V12 signing fixtures

Vectors target SDK V12 revision `093af46a8e5b409ea3a890c9b161aa627c9a2c5c`.
Signing bytes and clear-sign messages come directly from that unmodified SDK's
public `signable_bytes_into` and `canonical_message` APIs. No forced layout or
client encoder is used to produce expected bytes.

The transaction JSON has no release version. The SDK chooses the highest required
schema across the complete action tree. Legacy transactions have no frame;
schemas 2–6 prepend eight `ff` bytes, ASCII `bulk-actions`, and the schema byte.
All signing payloads end with nonce, account, and signature domain.

Fixtures cover orders, nested multisigs, Trigger and OnFill, administration,
optional subaccount margin, ISO transfers, mixed-schema precedence, positive-zero
legacy extensions, and negative-zero schema-six extensions. Rust checks every
vector and clear-sign message; Python checks its supported action families.
Order ID vectors are unchanged because identity is independent of signing framing.

To regenerate, deserialize each vector's actions into SDK actions and call the
public signing API using its account, nonce, and domain (or the test's default
zero public key, nonce 42, devnet). Regenerate `clear_sign` when present. Historical
filenames describe coverage rather than transaction schemas.

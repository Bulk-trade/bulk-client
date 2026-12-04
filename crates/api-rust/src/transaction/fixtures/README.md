# SDK V12 signing fixtures

Vectors target SDK V12 revision `093af46a8e` and always use signing schema 6.
The transaction JSON has no release version. Signing starts with eight `ff` bytes,
ASCII `bulk-actions`, and byte `06`, followed by the fixed action layout, nonce,
account, and signature domain.

Expected bytes and clear-sign messages were regenerated from an isolated copy of
that SDK revision with its signing encoder fixed to `ActionLayout::Framed` and
`SIGNABLE_ACTIONS_V6_PREFIX`, matching this client's schema-six-only policy.
The SDK's automatic schema selection is deliberately bypassed. Order ID vectors
remain unchanged because order identity is independent of transaction framing.

Fixtures cover orders, nested multisigs, Trigger and OnFill, administration,
optional subaccount margin, and ISO transfers. Rust checks every vector; Python
checks its supported action families. Historical filenames describe coverage.

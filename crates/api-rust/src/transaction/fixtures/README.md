# SDK V13 implicit signing fixtures

Vectors are generated directly from unmodified SDK V13 revision
`22f5fa1d1f928258c9e976dedb11a1f1f0115f45`, using public
`signable_bytes_into` and `canonical_message` APIs. Expected prefixes and hashes
are produced by the SDK, rather than rewritten by the client.

Transactions have no explicit release version. SDK selection uses the highest
required schema over the complete action tree. Legacy signing has no prefix;
schemas 2–7 start with eight `ff` bytes, ASCII `bulk-actions`, and the schema byte.
Each payload ends with nonce, account, and network domain.

The fixtures cover legacy orders/faucet, slippage, builder codes, conditionals,
liquidator configurations, ISO transfers, V13 risk/account/router actions,
external reports, depth snapshots, recursive precedence, default fields under
higher schemas, and negative-zero extension values. Python checks supported action
families; liquidation configuration submission is currently Rust-only.

To regenerate, deserialize each actions array as SDK actions and call its public
signing API using the recorded account, nonce and domain. The V13 action fixtures
use the zero public key, nonce 42 and devnet when these fields are absent. Regenerate
clear-sign text where recorded. Order ID expectations remain independent of the
transaction signing schema.

`sdk-algo-vectors.json` is generated from SDK V13
revision `1fa14a6bf7` using its public signing, clear-sign and action-hash APIs.
Verified against SDK V14 `54238000db`.
It covers Sweep and TWAP with omitted and explicit slippage, builder codes,
reduce-only, isolated margin, and eight-decimal rounding boundaries. Account is
the zero public key, nonce is 42, sequence is 0, and domain is devnet.

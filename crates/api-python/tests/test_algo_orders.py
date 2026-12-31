import json
from pathlib import Path

import pytest
from bulk_api.common import Side
from bulk_api.common.signer import TransactionSigner, SignatureDomain
from bulk_api.messages.trade import SweepAlgoOrder, TWAPAlgoOrder, BuilderCode

FIXTURES = json.loads((Path(__file__).resolve().parents[2] /
    "api-rust/src/transaction/fixtures/sdk-algo-vectors.json").read_text())["vectors"]
ACCOUNT = "11111111111111111111111111111111"


@pytest.mark.parametrize("vector", FIXTURES, ids=lambda v: v["name"])
def test_algo_signing_and_order_ids_match_sdk(vector):
    assert TransactionSigner.serialize_transaction(vector["actions"], 42, ACCOUNT,
        SignatureDomain.DEVNET).hex() == vector["signable_hex"]
    name, payload = next(iter(vector["actions"][0].items()))
    cls = SweepAlgoOrder if name == "sweepAlgoOrder" else TWAPAlgoOrder
    order = cls(payload["c"], Side.BUY, float(payload["sz"]), payload["max_duration"],
        payload["periodicity"], reduce_only=True, iso=True,
        max_slippage=float(payload["max_slippage"]) if "max_slippage" in payload else None,
        builder_code=BuilderCode(**payload["builderCode"]) if "builderCode" in payload else None,
        seqno=0, nonce=42, pubkey=ACCOUNT)
    assert order.order_id() == vector["order_id"]
    assert TransactionSigner.serialize_transaction([order.to_api()], 42, ACCOUNT,
        SignatureDomain.DEVNET).hex() == vector["signable_hex"]
    order.builder_code = None
    assert order.order_id() == vector["order_id"]
    assert TransactionSigner.required_schema([{"msp": {"a": [order.to_api()]}}]) == 7


@pytest.mark.parametrize("cls", [SweepAlgoOrder, TWAPAlgoOrder])
def test_algo_validation_and_optional_slippage(cls):
    order = cls("BTC-USD", Side.BUY, 1, 120, 10, reduce_only=True)
    body = next(iter(order.to_api().values()))
    assert "max_slippage" not in body
    assert body["r"] is True
    for field, value in [("periodicity", 9), ("periodicity", 2**32),
                         ("max_duration", 60), ("max_slippage", 14.99),
                         ("size", 0), ("size", float("nan")),
                         ("max_slippage", float("inf"))]:
        original = getattr(order, field)
        setattr(order, field, value)
        with pytest.raises(ValueError):
            order.to_api()
        setattr(order, field, original)
    order.max_slippage = 15
    order.max_duration = 899 if cls is SweepAlgoOrder else 86400
    order.to_api()
    order.max_duration += 1
    with pytest.raises(ValueError):
        order.to_api()

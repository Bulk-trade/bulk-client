import hashlib
import json
import struct
import time
from dataclasses import dataclass
from typing import Any, Dict, Optional, List, Union

import base58
from bulk_api.common import OrderStatus, TimeInForce, Side
from bulk_api.messages import OrderState


# =======================================================
# Serialization related
# =======================================================

TIME_IN_FORCE_MAP = {
    TimeInForce.GTC: 0,
    TimeInForce.IOC: 1,
    TimeInForce.ALO: 2,
    TimeInForce.ALO_SLIDE: 3,
    TimeInForce.ALO_JOIN: 4,
}

SIDE_MAP = {
    Side.BUY: 1,
    Side.SELL: 0,
}

# 8 decimals
DECIMALS_MULTIPLIER = 100000000.0
DEFAULT_MARKET_SLIPPAGE_BPS = 100.0

def _write_u64(value: int) -> bytes:
    """Write a u64 in little-endian format"""
    return struct.pack("<Q", value)

def _write_string(value: str) -> bytes:
    """Write a string in little-endian format"""
    s_bytes = value.encode('utf-8')
    return _write_u64(len(s_bytes)) + s_bytes

def _write_bool(value: bool) -> bytes:
    """Write a boolean as single byte"""
    return bytes([1 if value else 0])

def _write_f64(value: float) -> bytes:
    """Write a f64 (double) in little-endian format"""
    return struct.pack("<d", value)

def _write_u32(value: int) -> bytes:
    """Write a u32 in little-endian format"""
    return struct.pack("<I", value)

def _write_u8(value: int) -> bytes:
    """Write a u8 in little-endian format"""
    return struct.pack("B", value)

def _write_pubkey(key: str) -> bytes:
    """Decode a base58 public key"""
    key_bytes = base58.b58decode(key)

    if len(key_bytes) != 32:
        raise ValueError(f"Key must be 32 bytes, got {len(key_bytes)}")
    return key_bytes

def _write_builder_code(builder_code: Optional["BuilderCode"]) -> bytes:
    if builder_code is None:
        return b''
    if builder_code.fee < 1 or builder_code.fee > 15:
        raise ValueError("builder-code fee must be 1..=15 bps")
    return bytes([1]) + _write_pubkey(builder_code.to) + _write_u8(builder_code.fee)

@dataclass
class BuilderCode:
    to: str
    fee: int

    def to_api(self) -> Dict:
        if self.fee < 1 or self.fee > 15:
            raise ValueError("builder-code fee must be 1..=15 bps")
        return {"to": self.to, "fee": self.fee}

@dataclass
class ApproveBuilderCode:
    to: str
    fee: int
    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    pubkey: Optional[str] = None

    def order_id(self) -> Optional[str]:
        return None

    def to_api(self) -> Dict:
        if self.fee < 1 or self.fee > 15:
            raise ValueError("builder-code fee must be 1..=15 bps")
        return {"abc": {"to": self.to, "fee": self.fee}}

@dataclass
class RevokeBuilderCode:
    to: str
    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    pubkey: Optional[str] = None

    def order_id(self) -> Optional[str]:
        return None

    def to_api(self) -> Dict:
        return {"rbc": {"to": self.to}}


# =======================================================
# Oracle Prices
# =======================================================

@dataclass
class OraclePrice:
    """oracle price container"""
    timestamp: int
    symbol: str
    price: float
    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    pubkey: Optional[str] = None

    def order_id(self) -> Optional[str]:
        return None

    def to_api(self) -> List[Dict]:
        """Convert to API format with compact field names"""
        return {
            "px": {
                't': self.timestamp,
                'c': self.symbol,
                'px': float(self.price)
            }
        }

    def __str__(self) -> str:
        return json.dumps(self.to_api())



# =======================================================
# Limit Order
# =======================================================


@dataclass
class LimitOrder:
    """Limit order"""
    symbol: str
    side: Side
    price: float
    size: float
    reduce_only: bool = False
    time_in_force: TimeInForce = TimeInForce.GTC
    iso: bool = False
    builder_code: Optional[BuilderCode] = None

    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    oid: Optional[str] = None
    pubkey: Optional[str] = None

    def order_id(self) -> Optional[str]:
        """
        Generate hash used as order ID
        """
        if self.oid:
            return self.oid
        if not self.nonce and not self.pubkey:
            raise ValueError(f"Neither pubkey nor nonce are set for order: {self}")
        if self.seqno is None:
            raise ValueError(f"Missing seqno for order: {self}")

        ser = b''.join([
            _write_u32(self.seqno),
            _write_u32(1),
            _write_string(self.symbol),
            _write_u8(SIDE_MAP[self.side]),
            _write_u64(round(self.price * DECIMALS_MULTIPLIER)),
            _write_u64(round(self.size * DECIMALS_MULTIPLIER)),
            _write_u32(TIME_IN_FORCE_MAP[self.time_in_force]),
            _write_bool(self.reduce_only),
            _write_bool(self.iso),             # ← NEW: matches Rust field order
            _write_pubkey(self.pubkey),
            _write_u64(int(self.nonce)),
        ])

        dec = list(ser)

        hash = hashlib.sha256(ser).digest()
        self.oid = base58.b58encode(hash).decode('utf-8')
        return self.oid

    def to_api(self) -> Dict:
        """Convert to API format with compact field names"""
        order = {
            "l": {
                'c': self.symbol,
                'b': self.side.value == Side.BUY.value,
                'px': f"{self.price}",
                'sz': f"{self.size}",
                'tif': self.time_in_force.value,
                'r': self.reduce_only,
                'i': self.iso,                             # ← NEW
            }
        }
        if self.builder_code is not None:
            order["l"]["builderCode"] = self.builder_code.to_api()
        return order

    def to_state(self, status: OrderStatus) -> OrderState:
        """Create state for this order"""
        return OrderState(
            timestamp=time.time_ns(),
            symbol=self.symbol,
            order_id=self.order_id(),
            side=self.side,
            price=self.price,
            status=status,
            vwap=0.0,
            size=self.size,
            size_done=0.0,
            size_orig=self.size,
            is_maker=True
        )

    def __str__(self) -> str:
        parts = [f"{self.side.name} {self.size:.17g} {self.symbol} @ {self.price:.17g}, tif={self.time_in_force.name}"]

        if self.reduce_only:
            parts.append("reduce_only")
        if self.oid:
            parts.append(f"oid={self.oid}")
        if self.pubkey:
            parts.append(f"account={self.pubkey}")
        if self.nonce is not None:
            parts.append(f"nonce={self.nonce}")
        if self.seqno is not None:
            parts.append(f"seqno={self.seqno}")

        return f"LimitOrder({', '.join(parts)})"



# =======================================================
# Market Order
# =======================================================

@dataclass
class MarketOrder:
    """Market Order"""
    symbol: str
    side: Side
    size: float
    reduce_only: bool = False
    iso: bool = False
    builder_code: Optional[BuilderCode] = None

    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    pubkey: Optional[str] = None
    oid: Optional[str] = None
    slippage: Optional[float] = DEFAULT_MARKET_SLIPPAGE_BPS

    def order_id(self) -> Optional[str]:
        """
        Generate hash used as order ID
        """
        if self.oid:
            return self.oid
        if not self.nonce and not self.pubkey:
            raise ValueError(f"Neither pubkey nor nonce are set for order: {self}")
        if self.seqno is None:
            raise ValueError(f"Missing seqno for order: {self}")

        ser = b''.join([
            _write_u32(self.seqno),
            _write_u32(0),
            _write_string(self.symbol),
            _write_u8(SIDE_MAP[self.side]),
            _write_u64(round(self.size * DECIMALS_MULTIPLIER)),
            _write_bool(self.reduce_only),
            _write_bool(self.iso),
            *(
                [_write_u64(round(self.slippage * DECIMALS_MULTIPLIER))]
                if self.slippage is not None
                else []
            ),
            _write_pubkey(self.pubkey),
            _write_u64(int(self.nonce)),
        ])

        hash = hashlib.sha256(ser).digest()
        self.oid = base58.b58encode(hash).decode('utf-8')
        return self.oid


    def to_api(self) -> Dict:
        """Convert to API format with compact field names"""
        order = {
            "m": {
                'c': self.symbol,
                'b': self.side.value == Side.BUY.value,
                'sz': f"{self.size}",
                'r': self.reduce_only,
                'i': self.iso,
            }
        }
        if self.builder_code is not None:
            order["m"]["builderCode"] = self.builder_code.to_api()
        if self.slippage is not None:
            order["m"]["slippage"] = f"{self.slippage}"
        return order

    def to_state(self, status: OrderStatus, price: float = 0.0) -> OrderState:
        """Create state for this order"""
        return OrderState(
            timestamp=time.time_ns(),
            symbol=self.symbol,
            order_id=self.order_id(),
            side=self.side,
            price=0.0,
            status=status,
            vwap=0.0,
            size=self.size,
            size_done=0.0,
            size_orig=self.size,
            is_maker=False
        )

    def __str__(self) -> str:
        parts = [f"{self.side.name} {self.size:.17g} {self.symbol}"]

        if self.reduce_only:
            parts.append("reduce_only")
        if self.slippage is not None:
            parts.append(f"slippage={self.slippage:.17g}bps")
        if self.oid:
            parts.append(f"oid={self.oid}")
        if self.nonce is not None:
            parts.append(f"nonce={self.nonce}")
        if self.seqno is not None:
            parts.append(f"seqno={self.seqno}")

        return f"MarketOrder({', '.join(parts)})"


# =======================================================
# Order related
# =======================================================

@dataclass
class CancelOrder:
    """Cancel order"""
    symbol: str
    oid: str
    side: Optional[Side] = None
    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    pubkey: Optional[str] = None

    def order_id(self) -> Optional[str]:
        return self.oid

    def to_api(self) -> Dict:
        """Convert to API format with compact field names"""
        return {
            "cx": {
                'c': self.symbol,
                'oid': self.oid
            }
        }


@dataclass
class CancelAll:
    """Cancel all orders for symbol or across symbols"""
    symbols: List[str]
    nonce: Optional[Union[str,int]] = None
    seqno: Optional[int] = None
    pubkey: Optional[str] = None

    def order_id(self) -> Optional[str]:
        return None

    def to_api(self) -> Dict:
        """Convert to API format with compact field names"""
        return {
            "cxa": {
                'c': self.symbols,
            }
        }

# =======================================================
# Stop Order
# =======================================================

@dataclass
class Stop:
    """Stop"""
    symbol: str
    is_above: bool
    size: float
    threshold: float
    limit: Optional[float] = None
    iso: bool = False
    builder_code: Optional[BuilderCode] = None

    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    pubkey: Optional[str] = None
    slippage: Optional[float] = None

    def to_api(self) -> Dict:
        """Convert to API format with compact field names"""
        order = {
            "st": {
                'c': self.symbol,
                'd': self.is_above,
                'sz': f"{self.size}",
                'tr': self.threshold,
                'lim': self.limit,
                'i': self.iso,
            }
        }
        if self.builder_code is not None:
            order["st"]["builderCode"] = self.builder_code.to_api()
        if self.slippage is not None:
            order["st"]["slippage"] = f"{self.slippage}"
        return order


# =======================================================
# Take Profit Order
# =======================================================

@dataclass
class TakeProfit:
    """Take Profit"""
    symbol: str
    is_above: bool
    size: float
    threshold: float
    limit: Optional[float] = None
    iso: bool = False
    builder_code: Optional[BuilderCode] = None

    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    pubkey: Optional[str] = None
    slippage: Optional[float] = None

    def to_api(self) -> Dict:
        """Convert to API format with compact field names"""
        order = {
            "tp": {
                'c': self.symbol,
                'd': self.is_above,
                'sz': f"{self.size}",
                'tr': self.threshold,
                'lim': self.limit,
                'i': self.iso,
            }
        }
        if self.builder_code is not None:
            order["tp"]["builderCode"] = self.builder_code.to_api()
        if self.slippage is not None:
            order["tp"]["slippage"] = f"{self.slippage}"
        return order


# =======================================================
# Trailing Stop Order
# =======================================================

@dataclass
class TrailingStop:
    """Trailing Stop"""
    symbol: str
    side: Side
    size: float
    trail_bps: int
    step_bps: int
    limit: Optional[float] = None
    iso: bool = False
    builder_code: Optional[BuilderCode] = None

    seqno: Optional[int] = None
    nonce: Optional[Union[str,int]] = None
    oid: Optional[str] = None
    pubkey: Optional[str] = None
    slippage: Optional[float] = None

    def to_api(self) -> Dict:
        """Convert to API format with compact field names"""
        order = {
            "trl": {
                'c': self.symbol,
                'b': self.side.value == Side.BUY.value,
                'sz': f"{self.size}",
                'trb': self.trail_bps,
                'stb': self.step_bps,
                'lim': self.limit,
                'i': self.iso,
            }
        }
        if self.builder_code is not None:
            order["trl"]["builderCode"] = self.builder_code.to_api()
        if self.slippage is not None:
            order["trl"]["slippage"] = f"{self.slippage}"
        return order


def _action_to_api(action: Any) -> Dict:
    if isinstance(action, dict):
        return action
    if hasattr(action, "to_api"):
        return action.to_api()
    raise TypeError("nested action must be an action object or API dictionary")


@dataclass
class Range:
    symbol: str
    is_buy: bool
    size: float
    collar_min: float
    collar_max: float
    limit_min: Optional[float] = None
    limit_max: Optional[float] = None
    iso: bool = False
    builder_code: Optional[BuilderCode] = None
    sl_slippage: Optional[float] = None
    tp_slippage: Optional[float] = None

    def to_api(self) -> Dict:
        order = {
            "rng": {
                "c": self.symbol,
                "d": self.is_buy,
                "sz": f"{self.size}",
                "pmin": self.collar_min,
                "pmax": self.collar_max,
                "lmin": self.limit_min,
                "lmax": self.limit_max,
                "i": self.iso,
            }
        }
        if self.builder_code is not None:
            order["rng"]["builderCode"] = self.builder_code.to_api()
        if self.sl_slippage is not None:
            order["rng"]["slSlippage"] = f"{self.sl_slippage}"
        if self.tp_slippage is not None:
            order["rng"]["tpSlippage"] = f"{self.tp_slippage}"
        return order


@dataclass
class Trigger:
    symbol: str
    is_above: bool
    threshold: float
    actions: List[Any]

    def to_api(self) -> Dict:
        return {
            "trig": {
                "c": self.symbol,
                "d": self.is_above,
                "tr": self.threshold,
                "actions": [_action_to_api(action) for action in self.actions],
            }
        }


@dataclass
class OnFill:
    trigger: Any
    actions: List[Any]

    def to_api(self) -> Dict:
        trigger = _action_to_api(self.trigger)
        if len(trigger) != 1 or next(iter(trigger)) not in ("m", "l"):
            raise ValueError("on-fill trigger must be a market or limit order")
        return {
            "of": {
                "trigger": trigger,
                "actions": [_action_to_api(action) for action in self.actions],
            }
        }




# =======================================================
# Order Responses
# =======================================================

@dataclass
class Fill:
    """Represents a trade fill"""
    symbol: str
    order_id: str
    price: float
    size: float
    side: Side
    timestamp: int
    is_maker: bool

    @classmethod
    def from_api(cls, data: Dict) -> 'Fill':
        return cls(
            symbol=data.get('symbol', data.get('coin')),
            order_id=data.get('orderId'),
            price=data.get('price'),
            size=data.get('size'),
            side=Side.BUY if data.get('isBuy') else Side.SELL,
            timestamp=data.get('timestamp'),
            is_maker=data.get('maker', False)
        )


@dataclass
class OrderResponse:
    """Represents an order post response"""
    order_id: Optional[str]
    status: OrderStatus
    message: Optional[str]
    meta: Dict

    def is_error(self) -> bool:
        """determine whether is an error"""
        match self.status:
            case OrderStatus.ERROR | OrderStatus.CANCEL_REJECT:
                return True
            case OrderStatus.REJECTED_RISKLIMIT:
                return True
            case OrderStatus.REJECTED_INVALID:
                return True
            case OrderStatus.REJECTED_DUPLICATE:
                return True
            case OrderStatus.REJECTED_CROSSING:
                return True
            case OrderStatus.TRIGGER_FAILED:
                return True
            case _:
                return False

    @classmethod
    def from_api(cls, data: Dict) -> List['OrderResponse']:
        """Decode an HTTP action result or the same result inside a WebSocket post."""
        try:
            payload = data["data"]["payload"] if "data" in data else data
            rows = payload["response"]["data"]["statuses"]
        except (TypeError, KeyError) as error:
            raise ValueError(f"Missing order results in {data!r}") from error
        if not isinstance(rows, list):
            raise ValueError(f"Expected a list of order results in {data!r}")

        if not rows:
            raise ValueError(f"Empty order results. Orders may have been executed. Check fills and open orders. Reply: {data!r}")
        responses = []
        for response in rows:
            if not isinstance(response, dict) or len(response) != 1:
                raise ValueError(f"Expected one status per order result in {data!r}")
            status_key, body = next(iter(response.items()))
            if not isinstance(body, dict):
                raise ValueError(f"Invalid order status body in {data!r}")
            match response:
                case {"error": body}:
                    # Handle error
                    responses.append(cls(order_id=None, status=OrderStatus.ERROR, message=body.get("message",None), meta=body))
                case {"transactionRejected": body}:
                    # The exchange refused the whole transaction, no order of it was processed
                    responses.append(cls(order_id=None, status=OrderStatus.ERROR, message=body.get("reason"), meta=body))
                case _:
                    status = OrderStatus.from_string(status_key)
                    oid = body.get("oid")
                    needs_id = status.is_placed() or status == OrderStatus.CANCELLED_INSUFFICIENT_BUDGET
                    if needs_id and (not isinstance(oid, str) or not oid.strip()):
                        raise ValueError(f"Missing order ID for {status_key} in {data!r}")
                    responses.append(cls(
                        order_id=oid,
                        status=status,
                        message=body.get("message") or body.get("reason") or body.get("error"),
                        meta=body
                    ))
        return responses

##
## Unit Tests
##
def _limitorder_id():
    order = LimitOrder(
        symbol="BTC-USD",
        side=Side.BUY,
        price=68000.0,
        size=0.001,
        reduce_only=False,
        time_in_force=TimeInForce.ALO,
        seqno=0,
        nonce=1772569595613073,
        pubkey="2bZfxVQtWdd8qAWJ4Xyq43cnej9zqMNyuh7HHxTNan8j"
    )
    oid = order.order_id()
    assert oid == "3FGBWAAcrstJq4VfyzTnmvwid52hCeW2esrVYCntjxuy"

if __name__ == "__main__":
    _limitorder_id()


@dataclass
class SweepAlgoOrder:
    """Periodic IOC parent. Notional and account limits are checked by the server."""
    symbol: str
    side: Side
    size: float
    max_duration: int
    periodicity: int
    reduce_only: bool = False
    iso: bool = False
    builder_code: Optional[BuilderCode] = None
    max_slippage: Optional[float] = None
    seqno: Optional[int] = None
    nonce: Optional[Union[str, int]] = None
    pubkey: Optional[str] = None

    def validate(self):
        import math
        ceiling = 86400 if isinstance(self, TWAPAlgoOrder) else 899
        if type(self.max_duration) is not int or not 60 < self.max_duration <= ceiling:
            raise ValueError(f"max_duration must be an integer in [61, {ceiling}] seconds")
        if type(self.periodicity) is not int or not 10 <= self.periodicity <= 0xffffffff:
            raise ValueError("periodicity must be a u32 integer >= 10 seconds")
        if not math.isfinite(self.size) or self.size <= 0:
            raise ValueError("size must be finite and positive")
        if self.max_slippage is not None and (not math.isfinite(self.max_slippage) or self.max_slippage < 15):
            raise ValueError("max_slippage must be finite and >= 15 bps")

    def to_api(self) -> Dict:
        self.validate()
        payload = {"c": self.symbol, "b": self.side == Side.BUY, "sz": str(self.size),
                   "r": self.reduce_only, "i": self.iso,
                   "max_duration": self.max_duration, "periodicity": self.periodicity}
        if self.builder_code is not None:
            payload["builderCode"] = self.builder_code.to_api()
        if self.max_slippage is not None:
            payload["max_slippage"] = str(self.max_slippage)
        return {"twapAlgoOrder" if isinstance(self, TWAPAlgoOrder) else "sweepAlgoOrder": payload}

    def order_id(self) -> str:
        from bulk_api.common.signer import TransactionSigner
        if self.seqno is None or self.nonce is None or self.pubkey is None:
            raise ValueError("order ID requires seqno, nonce and pubkey")
        action = self.to_api()
        next(iter(action.values())).pop("builderCode", None)
        data = (_write_u32(self.seqno) + TransactionSigner.serialize_action(action)
                + _write_pubkey(self.pubkey) + _write_u64(int(self.nonce)))
        return base58.b58encode(hashlib.sha256(data).digest()).decode("utf-8")


@dataclass
class TWAPAlgoOrder(SweepAlgoOrder):
    """TWAP parent, up to 24h; server enforces >= $1,000 per projected slice."""

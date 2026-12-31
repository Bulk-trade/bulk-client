from typing import Dict, List, Tuple, Optional, Union
from enum import IntEnum

from nacl.exceptions import BadSignatureError
from nacl.signing import SigningKey, VerifyKey
import struct
import base58
import time
import math

TIME_IN_FORCE_MAP = {
    "GTC": 0,
    "IOC": 1,
    "ALO": 2,
    "ALO_SLIDE": 3,
    "ALO_JOIN": 4,

    "gtc": 0,
    "ioc": 1,
    "alo": 2,
    "alo_slide": 3,
    "alo_join": 4,
    "postOnly": 2,
    "postOnlySlide": 3,
    "postOnlyJoin": 4,
}


SIGNABLE_ACTIONS_PREFIX = b"\xff" * 8 + b"bulk-actions"


class SignatureDomain(IntEnum):
    """Stable one-byte network registry used only in signature preimages."""

    MAINNET = 1
    TESTNET = 2
    DEVNET = 3


class TransactionSigner:
    """Handle Ed25519 transaction signing with serialization of bulk payloads"""
    
    def __init__(self, private_key: str):
        """
        Initialize signer with base58 encoded private key
        
        Args:
            private_key: Base58 encoded private key
        """
        private_key_bytes = base58.b58decode(private_key)
        if len(private_key_bytes) not in (32, 64):
            raise ValueError("private key must contain 32 seed bytes or 64 keypair bytes")
        self.signing_key = SigningKey(private_key_bytes[:32])
        if len(private_key_bytes) == 64 and private_key_bytes[32:] != bytes(self.signing_key.verify_key):
            raise ValueError("private key public suffix does not match its seed")
        self.public_key = base58.b58encode(bytes(self.signing_key.verify_key)).decode()
        self.private_key = private_key
        self.nonce = 0
        
    def sign_transaction(self, tx: Dict, signature_domain: SignatureDomain) -> str:
        """
        Sign a transaction with Ed25519

        Args:
            tx: Transaction dict containing actions and optional account and nonce

        Returns:
            Base58 encoded signature
        """
        # Extract components
        action = tx.get("actions", [])
        nonce = tx.get("nonce", int(time.time_ns() / 1000))
        account = tx.get("account", self.public_key)
        tx["nonce"] = nonce
        tx["account"] = account
        tx["signer"] = self.public_key
        
        tx.pop("version", None)
        message = self.serialize_transaction(action, nonce, account, signature_domain)
        signed = self.signing_key.sign(message)
        
        sig = base58.b58encode(signed.signature).decode()
        
        tx["signature"] = sig
        return tx

    def verify(self, tx: Dict, signature_domain: SignatureDomain) -> bool:
        """
        Verify an Ed25519 transaction signature.

        Args:
            tx: Signed transaction dict containing actions, nonce, account, signer, signature

        Returns:
            True if signature is valid, raises on failure
        """
        signature_b58 = tx.get("signature")
        if not signature_b58:
            raise ValueError("Transaction has no signature")

        actions = tx.get("actions", [])
        nonce = tx.get("nonce")
        account = tx.get("account")
        signer = tx.get("signer", account)

        message = TransactionSigner.serialize_transaction(
            actions, nonce, account, signature_domain
        )

        signer_pubkey_bytes = base58.b58decode(signer)
        signature_bytes = base58.b58decode(signature_b58)

        try:
            verify_key = VerifyKey(signer_pubkey_bytes)
            verify_key.verify(message, signature_bytes)
            return True
        except BadSignatureError:
            return False

    @staticmethod
    def generate_account() -> 'TransactionSigner':
        """
        Generate a new random Ed25519 keypair compatible with Solana (this is just used for testing
        and is not a recommended way to generate accounts).

        Returns:
            tuple: (private_key_b58, public_key_b58)
        """
        # Generate a new random signing key
        signing_key = SigningKey.generate()

        # Get the private key (32 bytes seed)
        private_key_bytes = bytes(signing_key)

        # Encode both to base58
        private_key_b58 = base58.b58encode(private_key_bytes).decode()
        return TransactionSigner(private_key_b58)
        
    @staticmethod
    def serialize_transaction(
        actions: List[Dict],
        nonce: Union[int, str],
        account: str,
        signature_domain: SignatureDomain) -> bytes:
        """
        Serialize transaction using bincode format

        Args:
            actions: action list
            nonce: nonce
            account: Base58 encoded account public key

        Returns:
            SDK V13 action-selected signing preimage, including the network domain
        """
        if not isinstance(signature_domain, SignatureDomain):
            raise ValueError("explicit SignatureDomain is required")
        schema = TransactionSigner.required_schema(actions)
        parts = [SIGNABLE_ACTIONS_PREFIX + bytes([schema])] if schema else []
        parts.append(TransactionSigner.write_u64(len(actions)))
        for action in actions:
            parts.append(TransactionSigner.serialize_action(action, schema))

        parts.append(TransactionSigner.write_u64(int(nonce)))
        parts.append(TransactionSigner.decode_and_validate_32_bytes(account))
        parts.append(TransactionSigner.write_u8(signature_domain.value))
        return b''.join(parts)

    @staticmethod
    def required_schema(actions: List[Dict]) -> int:
        """Choose the highest SDK signing layout across the complete action tree."""
        schema = 0
        for action in actions:
            kind, value = next(iter(action.items()))
            needed = 0
            if (kind in ("risk", "externalFill", "externalOrderState", "depthSnapshot", "sweepAlgoOrder", "twapAlgoOrder")
                    or kind == "userAdmin" and value.get("disabled") is not None
                    or kind == "rotate" and value.get("category") == "router"
                    or kind == "liq" and any(struct.pack("<d", float(i.get("settlement_cost", 0))) != bytes(8) for i in value.get("instruments", []))):
                needed = 7
            elif kind == "trig":
                needed = TransactionSigner.required_schema(value["actions"])
            elif kind == "of":
                needed = TransactionSigner.required_schema([value["trigger"], *value["actions"]])
            elif kind == "msp":
                needed = TransactionSigner.required_schema(value["a"])
            elif (kind == "transfer" and value.get("symbol") is not None
                  or kind == "px" and any(struct.pack("<d", float(value.get(k, 0))) != bytes(8) for k in ("bv", "sv"))
                  or kind in ("rebatePoolAllocation", "rotate")):
                needed = 6
            elif kind == "liq":
                needed = 5
            elif kind in ("st", "tp", "rng", "trl"):
                needed = 4
            elif kind in ("m", "l") and value.get("builderCode") is not None:
                needed = 3
            elif kind == "m" and value.get("slippage") is not None:
                needed = 2
            schema = max(schema, needed)
        return schema

    @staticmethod
    def serialize_action(action: dict, schema: Optional[int] = None, embedded: bool = False) -> bytes:
        if schema is None:
            schema = TransactionSigner.required_schema([action])
        match action:
            case {"sweepAlgoOrder": order} | {"twapAlgoOrder": order}:
                if schema < 7:
                    raise ValueError("algo orders require schema 7")
                return b''.join([
                    TransactionSigner.write_u32(75 if "sweepAlgoOrder" in action else 76),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_bool(order['b']),
                    TransactionSigner.write_fixedpoint(order['sz']),
                    TransactionSigner.write_bool(order['r']),
                    TransactionSigner.write_bool(order.get('i', False)),
                    TransactionSigner.write_builder_code(order.get('builderCode')) or b'\x00',
                    TransactionSigner.write_u32(order['max_duration']),
                    TransactionSigner.write_u32(order['periodicity']),
                    TransactionSigner.write_optional_fixedpoint(order.get('max_slippage')),
                ])
            case {"m": order}:
                if "commission" in order:
                    raise ValueError("use builderCode")
                if "builderCode" in order and order["builderCode"] is None:
                    raise ValueError("builderCode must be omitted or an object")
                parts = [
                    TransactionSigner.write_u32(0),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_bool(order['b']),
                    TransactionSigner.write_fixedpoint(order['sz']),
                    TransactionSigner.write_bool(order['r']),
                    TransactionSigner.write_bool(order.get('i', False)),
                    (TransactionSigner.write_builder_code(order.get('builderCode')) or b'\x00')
                    if schema >= 2 or embedded else b'',
                ]
                if schema >= 2:
                    parts.append(TransactionSigner.write_optional_fixedpoint(order.get('slippage')))
                return b''.join(parts)

            case {"l": order}:
                if "commission" in order:
                    raise ValueError("use builderCode")
                if "builderCode" in order and order["builderCode"] is None:
                    raise ValueError("builderCode must be omitted or an object")
                return b''.join([
                    TransactionSigner.write_u32(1),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_bool(order['b']),
                    TransactionSigner.write_fixedpoint(order['px']),
                    TransactionSigner.write_fixedpoint(order['sz']),
                    TransactionSigner.write_u32(TIME_IN_FORCE_MAP[order["tif"]]),
                    TransactionSigner.write_bool(order['r']),
                    TransactionSigner.write_bool(order.get('i', False)),
                    (TransactionSigner.write_builder_code(order.get('builderCode')) or b'\x00')
                    if schema >= 2 or embedded else b'',
                ])

            case {"st": order}:
                if "builderCode" in order and order["builderCode"] is None:
                    raise ValueError("builderCode must be omitted or an object")
                return b''.join([
                    TransactionSigner.write_u32(5),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_bool(order['d']),
                    TransactionSigner.write_fixedpoint(order['sz']),
                    TransactionSigner.write_fixedpoint(order['tr']),
                    TransactionSigner.write_optional_fixedpoint(order['lim']),
                    TransactionSigner.write_bool(order.get('i', False)),
                    TransactionSigner.write_builder_code(order.get('builderCode')) or b'\x00',
                    TransactionSigner.write_optional_fixedpoint(order.get('slippage')),
                ])

            case {"tp": order}:
                if "builderCode" in order and order["builderCode"] is None:
                    raise ValueError("builderCode must be omitted or an object")
                return b''.join([
                    TransactionSigner.write_u32(6),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_bool(order['d']),
                    TransactionSigner.write_fixedpoint(order['sz']),
                    TransactionSigner.write_fixedpoint(order['tr']),
                    TransactionSigner.write_optional_fixedpoint(order['lim']),
                    TransactionSigner.write_bool(order.get('i', False)),
                    TransactionSigner.write_builder_code(order.get('builderCode')) or b'\x00',
                    TransactionSigner.write_optional_fixedpoint(order.get('slippage')),
                ])

            case {"rng": order}:
                if "builderCode" in order and order["builderCode"] is None:
                    raise ValueError("builderCode must be omitted or an object")
                return b''.join([
                    TransactionSigner.write_u32(7),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_bool(order['d']),
                    TransactionSigner.write_fixedpoint(order['sz']),
                    TransactionSigner.write_fixedpoint(order['pmin']),
                    TransactionSigner.write_fixedpoint(order['pmax']),
                    TransactionSigner.write_optional_fixedpoint(order['lmin']),
                    TransactionSigner.write_optional_fixedpoint(order['lmax']),
                    TransactionSigner.write_bool(order.get('i', False)),
                    TransactionSigner.write_builder_code(order.get('builderCode')) or b'\x00',
                    TransactionSigner.write_optional_fixedpoint(order.get('slSlippage')),
                    TransactionSigner.write_optional_fixedpoint(order.get('tpSlippage')),
                ])

            case {"trig": order}:
                if 'i' in order:
                    raise ValueError("trigger does not support a top-level iso field")
                return b''.join([
                    TransactionSigner.write_u32(8),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_bool(order['d']),
                    TransactionSigner.write_fixedpoint(order['tr']),
                    TransactionSigner.write_u64(len(order['actions'])),
                    *(
                        TransactionSigner.serialize_action(action, schema, embedded)
                        for action in order['actions']
                    ),
                ])

            case {"trl": order}:
                if "builderCode" in order and order["builderCode"] is None:
                    raise ValueError("builderCode must be omitted or an object")
                return b''.join([
                    TransactionSigner.write_u32(9),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_bool(order['b']),
                    TransactionSigner.write_fixedpoint(order['sz']),
                    TransactionSigner.write_u32(order['trb']),
                    TransactionSigner.write_u32(order['stb']),
                    TransactionSigner.write_optional_fixedpoint(order['lim']),
                    TransactionSigner.write_bool(order.get('i', False)),
                    TransactionSigner.write_builder_code(order.get('builderCode')) or b'\x00',
                    TransactionSigner.write_optional_fixedpoint(order.get('slippage')),
                ])

            case {"of": order}:
                trigger = order['trigger']
                if len(trigger) != 1 or next(iter(trigger)) not in ("m", "l"):
                    raise ValueError("on-fill trigger must be a market or limit order")
                return b''.join([
                    TransactionSigner.write_u32(10),
                    TransactionSigner.serialize_action(trigger, schema, embedded),
                    TransactionSigner.write_u64(len(order['actions'])),
                    *(
                        TransactionSigner.serialize_action(action, schema, embedded)
                        for action in order['actions']
                    ),
                ])

            case {"mod": order}:
                return b''.join([
                    TransactionSigner.write_u32(2),
                    TransactionSigner.decode_and_validate_32_bytes(order['oid']),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_f64(order['sz']),
                ])

            case {"cx": order}:
                return b''.join([
                    TransactionSigner.write_u32(3),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.decode_and_validate_32_bytes(order['oid']),
                ])

            case {"cxa": order}:
                return b''.join([
                    TransactionSigner.write_u32(4),
                    TransactionSigner.write_strings(order['c']),
                ])

            case {"px": order}:
                return b''.join([
                    TransactionSigner.write_u32(11),
                    TransactionSigner.write_u64(order['t']),
                    TransactionSigner.write_string(order['c']),
                    TransactionSigner.write_f64(order['px']),
                    TransactionSigner.write_f64(order.get("bv", 0.0)) if schema >= 6 else b'',
                    TransactionSigner.write_f64(order.get("sv", 0.0)) if schema >= 6 else b'',
                ])

            case {"o": order}:
                oracles = order["oracles"]
                parts = [
                    TransactionSigner.write_u32(13),
                    TransactionSigner.write_u64(len(oracles)),
                ]
                for x in oracles:
                    parts.append(TransactionSigner.write_u64(x['t']))
                    parts.append(TransactionSigner.write_u64(x['fi']))
                    parts.append(TransactionSigner.write_u64(x['px']))
                    parts.append(TransactionSigner.write_i16(x['e']))

                return b''.join(parts)

            case {"faucet": order} | {"Faucet": order}:
                if "amount" in order:
                    return b''.join([
                        TransactionSigner.write_u32(16),
                        TransactionSigner.decode_and_validate_32_bytes(order['u']),
                        TransactionSigner.write_bool(True),
                        TransactionSigner.write_f64(order['amount']),
                    ])
                else:
                    return b''.join([
                        TransactionSigner.write_u32(16),
                        TransactionSigner.decode_and_validate_32_bytes(order['u']),
                        TransactionSigner.write_bool(False),
                    ])

            case {"agentWalletCreation": order}:
                return b''.join([
                    TransactionSigner.write_u32(17),
                    TransactionSigner.decode_and_validate_32_bytes(order['a']),
                    TransactionSigner.write_bool(order['d']),
                ])

            case {"updateUserSettings": order}:
                settings = order["m"]
                parts = [
                    TransactionSigner.write_u32(18),
                    TransactionSigner.write_u64(len(settings)),
                ]
                for key,value in settings:
                    parts.append(TransactionSigner.write_string(key))
                    parts.append(TransactionSigner.write_f64(value))

                return b''.join(parts)

            case {"whiteListFaucet": order} | {"whitelistFaucet": order}:
                return b''.join([
                    TransactionSigner.write_u32(19),
                    TransactionSigner.decode_and_validate_32_bytes(order.get('target', order.get('account'))),
                    TransactionSigner.write_bool(order['whitelist']),
                ])
            case {"abc": order}:
                fee = int(order['fee'])
                if fee < 1 or fee > 15:
                    raise ValueError("builder-code fee must be 1..=15 bps")
                return b''.join([
                    TransactionSigner.write_u32(40),
                    TransactionSigner.decode_and_validate_32_bytes(order['to']),
                    TransactionSigner.write_u8(fee),
                ])
            case {"rbc": order}:
                return b''.join([
                    TransactionSigner.write_u32(41),
                    TransactionSigner.decode_and_validate_32_bytes(order['to']),
                ])
            case {"transfer": transfer}:
                kind = {"internal": 0, "external": 1}[transfer.get("k", "internal")]
                symbol = transfer.get("symbol")
                return b''.join([
                    TransactionSigner.write_u32(29),
                    TransactionSigner.write_u32(kind),
                    TransactionSigner.decode_and_validate_32_bytes(transfer["from"]),
                    TransactionSigner.decode_and_validate_32_bytes(transfer["to"]),
                    TransactionSigner.write_f64(transfer["marginAmount"]),
                    (b'\x00' if symbol is None else b'\x01' + TransactionSigner.write_string(symbol)) if schema >= 6 else b'',
                ])
            case {"msp": proposal}:
                lifetime = proposal.get("l")
                return b''.join([
                    TransactionSigner.write_u32(31),
                    TransactionSigner.decode_and_validate_32_bytes(proposal["m"]),
                    TransactionSigner.write_u64(len(proposal["a"])),
                    *(TransactionSigner.serialize_action(child, schema, schema == 0)
                      for child in proposal["a"]),
                    b'\x00' if lifetime is None else b'\x01' + TransactionSigner.write_u64(lifetime),
                ])
            case {"depthSnapshot": depth}:
                parts = [TransactionSigner.write_u32(73),
                         TransactionSigner.write_u64(depth["stamp"]),
                         TransactionSigner.write_string(depth["symbol"])]
                for field in ["reference_price", "log_min", "log_range"]:
                    parts.append(TransactionSigner.write_depth_value(depth[field], signed=field == 'log_min', positive=field != 'log_min'))
                for field in ["bid_sizes", "ask_sizes"]:
                    sizes = depth[field]
                    parts.append(TransactionSigner.write_u64(len(sizes)))
                    parts.extend(TransactionSigner.write_depth_value(size) for size in sizes)
                return b''.join(parts)
            case {"externalFill": report} | {"externalOrderState": report}:
                is_fill = "externalFill" in action
                side = {"Buy": 0, "Sell": 1}[report["side"]]
                parts = [TransactionSigner.write_u32(71 if is_fill else 72),
                         TransactionSigner.write_u64(int(report["stamp"])),
                         TransactionSigner.decode_and_validate_32_bytes(report["account"])]
                if is_fill:
                    parts.append(TransactionSigner.write_string(report["venue"]))
                parts.extend([TransactionSigner.decode_and_validate_32_bytes(report["order_id"]),
                              TransactionSigner.write_u8(side), TransactionSigner.write_string(report["symbol"])])
                fields = ["amount", "price", "fees"] if is_fill else ["price", "vwap", "amount", "amount_done"]
                for field in fields:
                    value = float(report[field])
                    if not math.isfinite(value) or value <= 0 or value * 1e8 >= 2**64:
                        raise ValueError("SDK report values must be positive, finite, and representable")
                    fixed = TransactionSigner.round_half_away_from_zero(value * 1e8)
                    if fixed <= 0 or fixed >= 2**64 - 1:
                        raise ValueError("SDK report value rounds to invalid units")
                    parts.append(TransactionSigner.write_u64(fixed))
                if not is_fill:
                    statuses = ["pending", "placed", "resting", "working", "modified", "filled", "partiallyFilled", "cancelled", "cancelledRiskLimit", "cancelledSelfCrossing", "cancelledReduceOnly", "cancelledIOC", "rejectedInvalid", "rejectedRiskLimit", "rejectedCrossing", "rejectedDuplicate"]
                    parts.append(TransactionSigner.write_u32(statuses.index(report["status"])))
                    reason = report.get("reason")
                    parts.append(b'\x00' if reason is None else b'\x01' + TransactionSigner.write_string(reason))
                return b''.join(parts)
            case {"risk": policy}:
                if any(field in policy for field in ["max_loss", "eloss_floor", "max_pliq", "eloss_timescale"]):
                    raise ValueError("V13 risk policy uses maxdeficit and volume_scaler")
                return b''.join([TransactionSigner.write_u32(39), TransactionSigner.write_string(policy["settle_ccy"])] +
                    [TransactionSigner.write_f64(policy.get(field, default)) for field, default in
                     [("maxdeficit", None), ("volume_scaler", 1.5), ("margin_buffer", None), ("corr_discount", None), ("cascade_factor", 0.25)]])
            case {"userAdmin": report}:
                parts = [TransactionSigner.write_u32(65), TransactionSigner.decode_and_validate_32_bytes(report["pubkey"])]
                for field in ["maxorders", "globalMaxorders"]:
                    value = report.get(field)
                    parts.append(b'\x00' if value is None else b'\x01' + TransactionSigner.write_u64(value))
                disabled = report.get("disabled")
                if schema == 7:
                    parts.append(b'\x00' if disabled is None else b'\x01' + TransactionSigner.write_bool(disabled))
                return b''.join(parts)
            case {"rotate": report}:
                keys = report["keys"]
                return b''.join([TransactionSigner.write_u32(70),
                    TransactionSigner.write_u32(["pythOracle", "oracle", "liquidator", "router"].index(report["category"])),
                    TransactionSigner.write_u32(["replace", "append"].index(report["mode"])),
                    TransactionSigner.write_u64(len(keys))] + [TransactionSigner.decode_and_validate_32_bytes(key) for key in keys])
            case {"onStart": report}:
                return TransactionSigner.write_u32(67) + TransactionSigner.write_u32(["PostOnly", "All"].index(report.get("mode", "PostOnly")))
            case {"rebatePoolAllocation": report}:
                values = sorted(report["allocations"].items())
                parts = [TransactionSigner.write_u32(69), TransactionSigner.write_u64(len(values))]
                for symbol, amount in values:
                    amount = float(amount)
                    if not math.isfinite(amount) or amount < 0 or amount * 1e6 >= 2**64:
                        raise ValueError("invalid rebate allocation")
                    parts.extend([TransactionSigner.write_string(symbol), TransactionSigner.write_u64(TransactionSigner.round_half_away_from_zero(amount * 1e6))])
                return b''.join(parts)
            case _:
                raise Exception("Unknown tx type")
        

    @staticmethod
    def write_depth_value(value, signed=False, positive=False) -> bytes:
        """Encode an SDK depth field as a validated eight-decimal integer."""
        value = float(value)
        scaled = value * 1e8
        minimum, maximum = (-(2**63), 2**63) if signed else (0, 2**64)
        if not math.isfinite(scaled) or scaled < minimum or scaled >= maximum or positive and value <= 0:
            raise ValueError("invalid depth fixed-point value")
        fixed = TransactionSigner.round_half_away_from_zero(scaled)
        if fixed < minimum or fixed >= maximum or positive and fixed == 0:
            raise ValueError("invalid depth fixed-point value")
        return struct.pack('<q' if signed else '<Q', fixed)

    @staticmethod
    def round_half_away_from_zero(value: float) -> int:
        """Match Rust f64::round semantics (half-away-from-zero)."""
        if value >= 0:
            return int(math.floor(value + 0.5))
        return int(math.ceil(value - 0.5))

    @staticmethod
    def write_u64(value: int) -> bytes:
        """Write a u64 in little-endian format"""
        return struct.pack("<Q", value)

    @staticmethod
    def write_fixedpoint(value: float) -> bytes:
        """Write fixed point little-endian format"""
        value = TransactionSigner.round_half_away_from_zero(float(value) * 1e8)
        return struct.pack("<Q", value)

    @staticmethod
    def write_optional_fixedpoint(value: Optional[float]) -> bytes:
        """Write fixed point little-endian format"""
        if value is not None:
            value = TransactionSigner.round_half_away_from_zero(float(value) * 1e8)
            return b''.join([
                bytes([0x01]),
                struct.pack("<Q", value)
            ])
        else:
            return bytes([0x00])

    @staticmethod
    def write_i16(value: int) -> bytes:
        """Write a i16 in little-endian format"""
        return struct.pack("<h", value)

    @staticmethod
    def write_string(value: str) -> bytes:
        """Write a string in little-endian format"""
        s_bytes = value.encode('utf-8')
        return TransactionSigner.write_u64(len(s_bytes)) + s_bytes

    @staticmethod
    def write_strings(value: List[str]) -> bytes:
        """Write a string in little-endian format"""
        parts = [TransactionSigner.write_u64(len(value))]
        for x in value:
            parts.append(TransactionSigner.write_string(x))
        return b''.join(parts)

    @staticmethod
    def write_bool(value: bool) -> bytes:
        """Write a boolean as single byte"""
        return bytes([1 if value else 0])

    @staticmethod
    def write_f64(value: float) -> bytes:
        """Write a f64 (double) in little-endian format"""
        return struct.pack("<d", value)

    @staticmethod
    def write_u32(value: int) -> bytes:
        """Write a u32 in little-endian format"""
        return struct.pack("<I", value)

    @staticmethod
    def write_u8(value: int) -> bytes:
        """Write a u8"""
        return struct.pack("B", value)

    @staticmethod
    def write_builder_code(value: Optional[Dict]) -> bytes:
        if value is None:
            return b''
        fee = int(value['fee'])
        if fee < 1 or fee > 15:
            raise ValueError("builder-code fee must be 1..=15 bps")
        return b''.join([
            bytes([0x01]),
            TransactionSigner.decode_and_validate_32_bytes(value['to']),
            TransactionSigner.write_u8(fee),
        ])
    
    @staticmethod
    def decode_and_validate_32_bytes(key: str) -> bytes:
        """Decode a base58 32-byte value (pubkey/hash raw bytes)."""
        key_bytes = base58.b58decode(key)
        
        if len(key_bytes) != 32:
            raise ValueError(f"Key must be 32 bytes, got {len(key_bytes)}")
        return key_bytes

##
## Unit Tests
##

def _test_faucet1():
    faucet = {
        'actions': [
            {'faucet': {'u': '4zvwRjXUKGfvwnParsHAS3HuSVzV5cA4McphgmoCtajS', 'amount': 100.0}}
        ],
        'nonce': 42,
        'account': '4zvwRjXUKGfvwnParsHAS3HuSVzV5cA4McphgmoCtajS',
        'signer': '4zvwRjXUKGfvwnParsHAS3HuSVzV5cA4McphgmoCtajS'
    }
    signer = TransactionSigner("11111111111111111111111111111111")
    signed = signer.sign_transaction(faucet, SignatureDomain.DEVNET)
    print(signed)

def _test_faucet1b():
    faucet = {
        'actions': [
            {'faucet': {'u': '4WzemKSCJP8u2UmUeJzjuRYeTjrM4yqVTUP57MXwXtAA', 'amount': 1000000000.0}}
        ],
        'nonce': 1_785_657_602_556,
        'account': '4WzemKSCJP8u2UmUeJzjuRYeTjrM4yqVTUP57MXwXtAA',
        'signer': '4WzemKSCJP8u2UmUeJzjuRYeTjrM4yqVTUP57MXwXtAA'
    }
    signer = TransactionSigner("4XmiBPzjsmugYJtYFmgh8GWYKQEjt2CtT1MqfZKi8pm4tevpthqRePiACfNoUz4DWtxsxtVYHzBYD8PR7qHC21Kc")
    signed = signer.sign_transaction(faucet, SignatureDomain.TESTNET)
    print(signed)

def _test_faucet2():
    faucet = {
        'actions': [
            {'faucet': {'u': '2Gg7MCvwmEQ2xSGJomhAVs6Dauf2nLTy8rG9Xm8Lv2di', 'amount': 100000000.0}}
        ],
        'nonce': '1776369131694213039',
        'account': '2Gg7MCvwmEQ2xSGJomhAVs6Dauf2nLTy8rG9Xm8Lv2di',
        'signer': '2Gg7MCvwmEQ2xSGJomhAVs6Dauf2nLTy8rG9Xm8Lv2di'
    }
    signer = TransactionSigner("9TucdiMw5Sr5uQMhrxzXivuCAdi7qDLTLASqdSfXX6qH")
    signed = signer.sign_transaction(faucet, SignatureDomain.DEVNET)
    print(signed)

def _test_trailing():
    orders = {
        "actions": [
            {"trl": {"c": "BTC-USD", "b": True, "sz": "0.543894", "trb": 800, "stb": 1000, "lim": "50000"}},
        ],
        "nonce": 42,
        "account": "4zvwRjXUKGfvwnParsHAS3HuSVzV5cA4McphgmoCtajS",
        "signer": "4zvwRjXUKGfvwnParsHAS3HuSVzV5cA4McphgmoCtajS",
    }
    signer = TransactionSigner("11111111111111111111111111111111")

    signed = signer.sign_transaction(orders, SignatureDomain.DEVNET)
    assert signer.verify(orders, SignatureDomain.DEVNET)
    print(signed)


def _generate_keypair():
    pair = TransactionSigner.generate_account()
    print("private: {}, public: {}", pair.private_key, pair.public_key)

def _test_orders():
    orders = {
        "actions": [
            {"l": {"c": "BTC-USD", "b": True, "px": 71262.5, "sz": 2.695, "r": False, "tif": "GTC"}},
            {"l": {"c": "BTC-USD", "b": True, "px": 71262.5, "sz": 2.69500001, "r": False, "tif": "GTC"}},
            {"l": {"c": "BTC-USD", "b": True, "px": 71262.5, "sz": 2.6950000199999997, "r": False, "tif": "GTC"}},
            {"l": {"c": "BTC-USD", "b": True, "px": 71262.5, "sz": 2.6950000299999997, "r": False,"tif": "GTC"}},
            {"l": {"c": "BTC-USD", "b": True, "px": 71262.5, "sz": 2.69500004, "r": False, "tif": "GTC"}},
            {"l": {"c": "BTC-USD", "b": True, "px": 71261.5, "sz": 0.25, "r": False, "tif": "GTC"}}
        ],
        "nonce": 1772729933516666,
        "account": "7DHvrCZMMLZ2ovNfKaGpvJZXAQyydbTz6dM7w7qXtzX5",
        "signer": "2bZfxVQtWdd8qAWJ4Xyq43cnej9zqMNyuh7HHxTNan8j",
        "signature": "3XumSgC1Hq5TXvPJwsaGSQDxsPjeKpaitDWsr2Lywi4mFd8yq6AnvTcS9ZjyD4N5PCfJjPKnm5mFLbJ5wUaocfNo"
    }
    signer = TransactionSigner("5BkyJozwQDSrs261gZc176uRfrXRvr9ec4RcfQhqnavj")

    signed = signer.sign_transaction(orders, SignatureDomain.DEVNET)
    assert signer.verify(orders, SignatureDomain.DEVNET)
    print(signed)

if __name__ == '__main__':
    _test_faucet1b()
    #_test_trailing()
    #_generate_keypair()
    #_test_orders()

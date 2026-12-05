import time
from dataclasses import dataclass, field
from typing import Dict, List, Optional

from bulk_api.common import Side, OrderStatus


@dataclass
class OrderState:
    """Represents an order status update"""
    timestamp: int
    symbol: str
    order_id: str
    status: OrderStatus
    side: Side
    price: float
    vwap: float
    size: float
    size_done: float
    size_orig: float
    is_maker: bool
    error: Optional[str] = None
    order_type: Optional[str] = None
    reduce_only: bool = False
    tif: Optional[str] = None
    iso: bool = False
    iso_pubkey: Optional[str] = None

    def get_side(self) -> Side:
        """Get the order side"""
        return self.side

    def amount_remaining(self) -> float:
        """The server's size field already contains the remaining quantity."""
        return self.size

    @classmethod
    def from_api(cls, data: Dict) -> 'OrderState':
        signed_sz = data.get('sz', data.get('size', 0.0))
        return cls(
            timestamp=data.get('ts', data.get('timestamp')),
            symbol=data.get('sym', data.get('symbol')),
            order_id=data.get('oid', data.get('orderId')),
            status=OrderStatus.from_string(data.get('status')),
            side=Side.BUY if signed_sz >= 0 else Side.SELL,        # derived from sign of 'sz'
            price=data.get('px', data.get('price')),
            vwap=data.get('vwap', 0.0),
            size=abs(signed_sz),                                   # magnitude of signed 'sz'
            size_done=data.get('fillSz', data.get('filledSize', 0.0)),
            size_orig=data.get('origSz', data.get('originalSize', abs(signed_sz))),
            is_maker=data.get('mk', data.get('maker', False)),
            error=data.get('reason'),
            order_type=data.get('ot', data.get('orderType')),
            reduce_only=data.get('r', data.get('reduceOnly', False)),
            tif=data.get('tif'),
            iso=data.get('iso', False),
            iso_pubkey=data.get('isoPubkey'),
        )

@dataclass
class Margin:
    """Account-level margin information"""
    total_margin: float
    available_margin: float
    execution_impact: float
    transferable_balance: float
    margin_used: float
    margin_buffer_rate: float
    buffered_margin: float
    notional: float
    realized_pnl: float
    unrealized_pnl: float
    fees: float
    funding: float

    @classmethod
    def from_api(cls, data: Dict) -> 'Margin':
        return cls(
            total_margin=data.get('totalMargin', data.get('totalBalance', 0.0)),
            available_margin=data.get('availableMargin', data.get('availableBalance', 0.0)),
            execution_impact=data.get('executionImpact', 0.0),
            transferable_balance=data.get('transferableBalance', 0.0),
            margin_used=data.get('marginUsed', 0.0),
            margin_buffer_rate=data.get('marginBufferRate', 0.0),
            buffered_margin=data.get('bufferedMargin', 0.0),
            notional=data.get('notional', 0.0),
            realized_pnl=data.get('realizedPnl', 0.0),
            unrealized_pnl=data.get('unrealizedPnl', 0.0),
            fees=data.get('fees', 0.0),
            funding=data.get('funding', 0.0)
        )


@dataclass
class Position:
    """Position information with full risk metrics"""
    symbol: str
    size: float  # Positive for long, negative for short
    price: float  # Volume-weighted average price (entry price)
    fair_price: float  # Current fair/mark price
    notional: float  # size × fair_price
    realized_pnl: float
    unrealized_pnl: float
    leverage: float
    liquidation_price: float
    fees: float
    funding: float
    maintenance_margin: float
    lambda_: float  # Lambda value (risk parameter)
    risk_allocation: float  # C_i
    iso: bool = False
    iso_pubkey: Optional[str] = None

    @classmethod
    def from_api(cls, data: Dict) -> 'Position':
        return cls(
            symbol=data.get('symbol', ''),
            size=data.get('size', 0.0),
            price=data.get('price', 0.0),
            fair_price=data.get('fairPrice', 0.0),
            notional=data.get('notional', 0.0),
            realized_pnl=data.get('realizedPnl', 0.0),
            unrealized_pnl=data.get('unrealizedPnl', 0.0),
            leverage=data.get('leverage', 0.0),
            liquidation_price=data.get('liquidationPrice', 0.0),
            fees=data.get('fees', 0.0),
            funding=data.get('funding', 0.0),
            maintenance_margin=data.get('maintenanceMargin', 0.0),
            lambda_=data.get('lambda', 0.0),
            risk_allocation=data.get('riskAllocation', 0.0),
            iso=data.get('iso', False),
            iso_pubkey=data.get('isoPubkey'),
        )

    def is_long(self) -> bool:
        """Check if position is long"""
        return self.size > 0

    def is_short(self) -> bool:
        """Check if position is short"""
        return self.size < 0


@dataclass
class LeverageSetting:
    """Leverage setting for a symbol"""
    symbol: str
    leverage: float  # 1.0 to 50.0

    @classmethod
    def from_api(cls, data: Dict) -> 'LeverageSetting':
        return cls(
            symbol=data.get('symbol') or data.get('coin', ''),   # ← handle 'coin' alias
            leverage=data.get('leverage', 1.0)
        )

@dataclass
class CommissionApproval:
    """Approved builder-code recipient for account-routed order flow"""
    recipient: str
    max_fee: int

    @classmethod
    def from_api(cls, data: Dict) -> 'CommissionApproval':
        return cls(
            recipient=data.get('recipient', ''),
            max_fee=data.get('maxFee', data.get('max_fee', 0))
        )


@dataclass
class SubAccountRef:
    """Ordinary child account reference; its activity is queried separately."""
    pubkey: str
    name: str

    @classmethod
    def from_api(cls, data: Dict) -> 'SubAccountRef':
        return cls(pubkey=data['pubkey'], name=data.get('name', ''))


@dataclass
class IsoAccountSnapshot:
    """Isolated activity whose owner is identified by the enclosing pubkey."""
    pubkey: str
    symbol: str
    margin: Margin
    positions: List[Position]
    open_orders: List[OrderState]
    pending_on_fill: List[Dict] = field(default_factory=list)

    @classmethod
    def from_api(cls, data: Dict) -> 'IsoAccountSnapshot':
        return cls(
            pubkey=data['pubkey'],
            symbol=data.get('symbol', ''),
            margin=Margin.from_api(data.get('margin', {})),
            positions=[Position.from_api(pos) for pos in data.get('positions', [])],
            open_orders=[OrderState.from_api(order) for order in data.get('openOrders', [])],
            pending_on_fill=data.get('pendingOnFill', []),
        )


@dataclass
class AccountSnapshot:
    """Complete account state snapshot"""
    margin: Margin
    positions: List[Position]
    open_orders: List[OrderState]
    leverage_settings: List[LeverageSetting]
    commission_approvals: List[CommissionApproval] = field(default_factory=list)
    timestamp: int = field(default_factory=lambda: int(time.time() * 1000))
    kind: str = ''
    name: Optional[str] = None
    parent: Optional[str] = None
    iso_accounts: List[IsoAccountSnapshot] = field(default_factory=list)
    sub_accounts: List[SubAccountRef] = field(default_factory=list)
    pending_on_fill: List[Dict] = field(default_factory=list)

    @classmethod
    def from_api(cls, data: Dict) -> 'AccountSnapshot':
        return cls(
            margin=Margin.from_api(data.get('margin', {})),
            positions=[Position.from_api(pos) for pos in data.get('positions', [])],
            open_orders=[OrderState.from_api(order) for order in data.get('openOrders', [])],
            leverage_settings=[LeverageSetting.from_api(lev) for lev in data.get('leverageSettings', [])],
            commission_approvals=[
                CommissionApproval.from_api(approval)
                for approval in data.get('builderCodeApprovals', [])
            ],
            kind=data.get('kind', ''),
            name=data.get('name'),
            parent=data.get('parent'),
            iso_accounts=[IsoAccountSnapshot.from_api(pool) for pool in data.get('isoAccounts', [])],
            sub_accounts=[SubAccountRef.from_api(child) for child in data.get('subAccounts', [])],
            pending_on_fill=data.get('pendingOnFill', []),
        )

    def get_position(self, symbol: str) -> Optional[Position]:
        """Get position for a specific symbol"""
        for pos in self.positions:
            if pos.symbol == symbol:
                return pos
        return None

    def get_leverage_setting(self, symbol: str) -> Optional[LeverageSetting]:
        """Get leverage setting for a specific symbol"""
        for lev in self.leverage_settings:
            if lev.symbol == symbol:
                return lev
        return None


@dataclass
class MarginUpdate:
    """Real-time margin update"""
    total_margin: float
    available_margin: float
    execution_impact: float
    transferable_balance: float
    margin_used: float
    margin_buffer_rate: float
    buffered_margin: float
    notional: float
    realized_pnl: float
    unrealized_pnl: float
    fees: float
    funding: float

    @classmethod
    def from_api(cls, data: Dict) -> 'MarginUpdate':
        return cls(
            total_margin=data.get('totalMargin', data.get('totalBalance', 0.0)),
            available_margin=data.get('availableMargin', data.get('availableBalance', 0.0)),
            execution_impact=data.get('executionImpact', 0.0),
            transferable_balance=data.get('transferableBalance', 0.0),
            margin_used=data.get('marginUsed', 0.0),
            margin_buffer_rate=data.get('marginBufferRate', 0.0),
            buffered_margin=data.get('bufferedMargin', 0.0),
            notional=data.get('notional', 0.0),
            realized_pnl=data.get('realizedPnl', 0.0),
            unrealized_pnl=data.get('unrealizedPnl', 0.0),
            fees=data.get('fees', 0.0),
            funding=data.get('funding', 0.0)
        )


@dataclass
class PositionUpdate:
    """Real-time position update"""
    symbol: str
    size: float
    price: float
    realized_pnl: float
    unrealized_pnl: float
    leverage: float
    liquidation_price: float
    fair_price: float
    notional: float
    fees: float
    funding: float
    maintenance_margin: float
    lambda_: float
    risk_allocation: float
    iso: bool = False
    iso_pubkey: Optional[str] = None

    @classmethod
    def from_api(cls, data: Dict) -> 'PositionUpdate':
        return cls(
            symbol=data.get('symbol', ''),
            size=data.get('size', 0.0),
            price=data.get('price', 0.0),
            realized_pnl=data.get('realizedPnl', 0.0),
            unrealized_pnl=data.get('unrealizedPnl', 0.0),
            leverage=data.get('leverage', 0.0),
            liquidation_price=data.get('liquidationPrice', 0.0),
            fair_price=data.get('fairPrice', 0.0),
            notional=data.get('notional', 0.0),
            fees=data.get('fees', 0.0),
            funding=data.get('funding', 0.0),
            maintenance_margin=data.get('maintenanceMargin', 0.0),
            lambda_=data.get('lambda', 0.0),
            risk_allocation=data.get('riskAllocation', 0.0),
            iso=data.get('iso', False),
            iso_pubkey=data.get('isoPubkey'),
        )

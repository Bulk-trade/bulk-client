from enum import Enum

## Buy or Sell direction
class Side(Enum):
    BUY = 1
    SELL = 0

    def __str__(self):
        """Convert to string for display"""
        return self.name

    def to_bool(self) -> bool:
        """Convert to `is_buy` bool for API"""
        return self == Side.BUY


## Time in force atrribute
class TimeInForce(Enum):
    # Good till closed
    GTC = "GTC"
    # Immediate or Cancel
    IOC = "IOC"
    # Add Liquidity Only (i.e. Post-Only)
    ALO = "ALO"
    # Add Liquidity Only; slide crossing prices to the nearest non-crossing tick
    ALO_SLIDE = "ALO_SLIDE"
    # Add Liquidity Only; join the same-side best price when crossing
    ALO_JOIN = "ALO_JOIN"

    def __str__(self):
        """Convert to string for API"""
        return self.name


## Order status
class OrderStatus(Enum):
    ERROR = None
    NONE = 0
    RESTING = 1
    WORKING = 2
    FILLED = 3
    PARTIALLY_FILLED = 4
    CANCEL_PENDING = 5
    CANCELLED = 6
    CANCELLED_RISKLIMIT = 7
    CANCELLED_SELFCROSSING = 8
    CANCELLED_IOC = 9
    CANCELLED_REDUCEONLY = 10
    REJECTED_CROSSING = 11
    REJECTED_DUPLICATE = 12
    REJECTED_RISKLIMIT = 13
    REJECTED_INVALID = 14
    CANCEL_REJECT = 15
    # The account could not pay for more of the order. A part of it may have filled.
    CANCELLED_INSUFFICIENT_BUDGET = 16
    # A Sweep or TWAP order ran out of time without a fill
    EXPIRED = 17
    # The other leg of a one-cancels-the-other pair fired, so this one was cancelled
    SIBLING_CANCELLED = 18
    # A conditional order fired, but its order could not be placed
    TRIGGER_FAILED = 19
    # A conditional order fired. The order that it places sends its own updates.
    TRIGGERED = 20
    # The size of a resting order was changed. The order is still open.
    MODIFIED = 21
    # Accepted but not yet placed
    PENDING = 22

    def __str__(self):
        """Convert to string for API"""
        return self.name

    def __str__(self):
        """Convert to string for API"""
        return self.name.lower()

    def is_terminal(self) -> bool:
        """Determine if the order is terminal or not"""
        if self is OrderStatus.ERROR:
            return True
        if self in (OrderStatus.MODIFIED, OrderStatus.PENDING):
            return False
        return self.value > OrderStatus.WORKING.value

    def is_cancelled(self) -> bool:
        """Determine if the order is cancelled or not"""
        if self is OrderStatus.ERROR:
            return False
        if self in (OrderStatus.CANCELLED_INSUFFICIENT_BUDGET, OrderStatus.EXPIRED, OrderStatus.SIBLING_CANCELLED):
            return True
        return self.value >= OrderStatus.CANCELLED.value and self.value <= OrderStatus.CANCELLED_REDUCEONLY.value

    def is_placed(self) -> bool:
        """Determine if the order was placed or not"""
        if self is OrderStatus.ERROR:
            return False
        if self is OrderStatus.MODIFIED:
            return True
        return self.value > OrderStatus.NONE.value and self.value < OrderStatus.CANCEL_PENDING.value

    @classmethod
    def from_string(cls, s: str) -> 'OrderStatus':
        """Construct an OrderStatus enum from a string"""
        match s:
            case "resting":
                return OrderStatus.RESTING
            case "placed":
                return OrderStatus.RESTING
            case "working":
                return OrderStatus.WORKING
            case "filled":
                return OrderStatus.FILLED
            case "partiallyFilled":
                return OrderStatus.PARTIALLY_FILLED
            case "cancelled":
                return OrderStatus.CANCELLED
            case "cancelledRiskLimit":
                return OrderStatus.CANCELLED_RISKLIMIT
            case "cancelAllRejected":
                return OrderStatus.CANCEL_REJECT
            case "cancelOneRejected":
                return OrderStatus.CANCEL_REJECT
            case "cancelledSelfCrossing":
                return OrderStatus.CANCELLED_SELFCROSSING
            case "cancelledReduceOnly":
                return OrderStatus.CANCELLED_REDUCEONLY
            # The exchange sends the first form
            case "cancelledIoc" | "cancelledIOC":
                return OrderStatus.CANCELLED_IOC
            case "cancelledInsufficientBudget":
                return OrderStatus.CANCELLED_INSUFFICIENT_BUDGET
            case "expired":
                return OrderStatus.EXPIRED
            case "siblingCancelled":
                return OrderStatus.SIBLING_CANCELLED
            case "triggerFailed":
                return OrderStatus.TRIGGER_FAILED
            case "triggered":
                return OrderStatus.TRIGGERED
            case "modified":
                return OrderStatus.MODIFIED
            case "pending":
                return OrderStatus.PENDING
            case "rejectedCrossing":
                return OrderStatus.REJECTED_CROSSING
            case "rejectedDuplicate":
                return OrderStatus.REJECTED_DUPLICATE
            case "rejectedRiskLimit":
                return OrderStatus.REJECTED_RISKLIMIT
            case "rejectedInvalid":
                return OrderStatus.REJECTED_INVALID
            case _:
                raise ValueError(f"Unknown order status {s}")

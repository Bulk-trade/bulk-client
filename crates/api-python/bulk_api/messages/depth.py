"""SDK cumulative depth curve observations."""
from dataclasses import asdict, dataclass
from typing import List


@dataclass
class DepthSnapshot:
    """Cumulative base depth on a shared logarithmic spread grid.

    Knot zero represents zero bps. Remaining knots use log_min and log_range.
    Grid metadata and quantities use eight-decimal fixed-point signing values.
    Submission requires the same publisher authorization as Price.
    """
    stamp: int
    symbol: str
    reference_price: float
    log_min: float
    log_range: float
    bid_sizes: List[float]
    ask_sizes: List[float]

    def to_api(self):
        return {"depthSnapshot": asdict(self)}

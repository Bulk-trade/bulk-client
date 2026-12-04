"""Depth snapshots use SDK eight-decimal fixed-point signing values."""
import importlib.util
import math
from pathlib import Path
import struct
import unittest


def load_module(name, relative_path):
    spec = importlib.util.spec_from_file_location(
        name, Path(__file__).parents[1] / relative_path
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


DepthSnapshot = load_module("depth", "bulk_api/messages/depth.py").DepthSnapshot
TransactionSigner = load_module("signer", "bulk_api/common/signer.py").TransactionSigner


class DepthSnapshotTests(unittest.TestCase):
    def test_sdk_wire_and_json(self):
        depth = DepthSnapshot(123, "BTC-USD", 100_000.123456789,
                              math.log(0.5), math.log(16),
                              [0.0, 0.123456789, 2.0], [1.0, 2.0, 3.0])
        action = depth.to_api()
        self.assertEqual(set(action), {"depthSnapshot"})
        self.assertEqual(action["depthSnapshot"]["reference_price"], depth.reference_price)
        self.assertNotIn("meta", action["depthSnapshot"])
        expected = struct.pack("<IQQ7sQqQQQQQQQQQ", 73, 123, 7, b"BTC-USD",
                               round(depth.reference_price * 1e8), round(depth.log_min * 1e8), round(depth.log_range * 1e8),
                               3, *(round(v * 1e8) for v in depth.bid_sizes), 3, *(round(v * 1e8) for v in depth.ask_sizes))
        self.assertEqual(TransactionSigner.serialize_action(action), expected)
        depth.bid_sizes = []
        depth.ask_sizes = []
        expected = struct.pack("<IQQ7sQqQQQ", 73, 123, 7, b"BTC-USD",
                               round(depth.reference_price * 1e8), round(depth.log_min * 1e8), round(depth.log_range * 1e8), 0, 0)
        self.assertEqual(TransactionSigner.serialize_action(depth.to_api()), expected)


if __name__ == "__main__":
    unittest.main()

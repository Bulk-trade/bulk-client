"""Depth snapshots retain SDK native f64 wire precision."""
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
        expected = struct.pack("<IQQ7sdddQdddQddd", 73, 123, 7, b"BTC-USD",
                               depth.reference_price, depth.log_min, depth.log_range,
                               3, *depth.bid_sizes, 3, *depth.ask_sizes)
        self.assertEqual(TransactionSigner.serialize_action(action), expected)
        depth.bid_sizes = []
        depth.ask_sizes = []
        expected = struct.pack("<IQQ7sdddQQ", 73, 123, 7, b"BTC-USD",
                               depth.reference_price, depth.log_min, depth.log_range, 0, 0)
        self.assertEqual(TransactionSigner.serialize_action(depth.to_api()), expected)


if __name__ == "__main__":
    unittest.main()

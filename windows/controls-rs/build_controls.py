"""Build the Rust controls module shared by Studio and the XSOverlay panel."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from native_build import build_controls


if __name__ == "__main__":
    print(build_controls())

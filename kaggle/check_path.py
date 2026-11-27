#!/usr/bin/env python3
"""Check actual dataset path on Kaggle."""
import os
from pathlib import Path

# Check all possible paths
paths = [
    "/kaggle/input/autobees-perception/perception-train.jsonl",
    "/kaggle/input/neothesdony/autobees-perception/perception-train.jsonl",
    "/kaggle/input/autobees-perception/",
    "/kaggle/input/neothesdony/autobees-perception/",
]

print("=== Checking paths ===")
for p in paths:
    path = Path(p)
    exists = path.exists()
    if exists:
        if path.is_file():
            size = path.stat().st_size
            print(f"✓ FILE: {p} ({size} bytes)")
        elif path.is_dir():
            files = list(path.iterdir())
            print(f"✓ DIR:  {p} ({len(files)} files)")
            for f in files:
                print(f"    - {f.name}")
        else:
            print(f"✓ EXISTS: {p}")
    else:
        print(f"✗ MISSING: {p}")

# List all under /kaggle/input
print("\n=== /kaggle/input contents ===")
input_root = Path("/kaggle/input")
if input_root.exists():
    for item in input_root.iterdir():
        print(f"  {item.name}")
        if item.is_dir():
            for sub in item.iterdir():
                print(f"    {sub.name}")
                if sub.is_dir():
                    for f in sub.iterdir():
                        print(f"      {f.name}")
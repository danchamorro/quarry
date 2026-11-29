#!/usr/bin/env python3
"""Independent oracle verification for Phase 6.9 regex and --where expressions on public datasets."""

from __future__ import annotations

import argparse
import csv
import hashlib
import os
import re
import subprocess
import tempfile
import time
from typing import BinaryIO

csv.field_size_limit(64 * 1024 * 1024)


def require(condition: bool, message: str) -> None:
    """Enforce an oracle check even when Python is run with -O (optimized)."""
    if not condition:
        raise SystemExit(f"ORACLE FAILURE: {message}")


def sha256_file(path: str) -> tuple[str, int, int]:
    h = hashlib.sha256()
    size = 0
    lines = 0
    with open(path, "rb") as f:
        while chunk := f.read(1024 * 1024):
            h.update(chunk)
            size += len(chunk)
            lines += chunk.count(b"\n")
    return h.hexdigest(), size, lines


def run_quarry(quarry: str, args: list[str]) -> tuple[str, float]:
    t0 = time.perf_counter()
    proc = subprocess.run([quarry, *args], capture_output=True, text=True, check=True)
    dt = time.perf_counter() - t0
    return proc.stdout.strip(), dt


class RawRecordLineReader:
    """Line iterator over a binary CSV that preserves the exact raw bytes consumed per csv.reader record."""

    def __init__(self, binary_file: BinaryIO) -> None:
        self._f = binary_file
        self._buf = bytearray()

    def __iter__(self) -> RawRecordLineReader:
        return self

    def __next__(self) -> str:
        raw = self._f.readline()
        if not raw:
            raise StopIteration
        self._buf.extend(raw)
        return raw.decode("utf-8", errors="surrogateescape")

    def take_raw(self) -> bytes:
        out = bytes(self._buf)
        self._buf.clear()
        return out


def verify_weather(quarry: str, weather: str, threads: int, tmp: str) -> None:
    print(f"=== Oracle Verification: Weather ({weather}) ===")
    out_where_re = os.path.join(tmp, "weather_where_regex.csv")
    out_flag_re = os.path.join(tmp, "weather_flag_regex.csv")
    out_where_cmp = os.path.join(tmp, "weather_where_compound.csv")
    out_flag_cmp = os.path.join(tmp, "weather_flag_compound.csv")

    _, dt1 = run_quarry(
        quarry,
        [
            "export",
            weather,
            "--output",
            out_where_re,
            "--where",
            "StationId =~ /^C0X10[01]$/",
            "--threads",
            str(threads),
        ],
    )
    _, dt2 = run_quarry(
        quarry,
        [
            "export",
            weather,
            "--output",
            out_flag_re,
            "--column",
            "1",
            "--operator",
            "regex",
            "--value",
            "^C0X10[01]$",
            "--threads",
            str(threads),
        ],
    )
    _, dt3 = run_quarry(
        quarry,
        [
            "export",
            weather,
            "--output",
            out_where_cmp,
            "--where",
            'StationId == "C0X100" AND Tx >= 30',
            "--threads",
            str(threads),
        ],
    )
    _, dt4 = run_quarry(
        quarry,
        [
            "export",
            weather,
            "--output",
            out_flag_cmp,
            "--column",
            "1",
            "--operator",
            "equals",
            "--value",
            "C0X100",
            "--and",
            "4",
            "gte",
            "30",
            "--threads",
            str(threads),
        ],
    )

    h_wr, sz_wr, ln_wr = sha256_file(out_where_re)
    h_fr, _, _ = sha256_file(out_flag_re)
    require(h_wr == h_fr, f"Weather regex --where vs flag mismatch: {h_wr} != {h_fr}")

    h_wc, sz_wc, ln_wc = sha256_file(out_where_cmp)
    h_fc, _, _ = sha256_file(out_flag_cmp)
    require(h_wc == h_fc, f"Weather compound --where vs flag mismatch: {h_wc} != {h_fc}")

    # Independent Python byte-exact oracle (Weather CSV has no quoted newlines).
    pat = re.compile(rb"^C0X10[01]$")
    oracle_re_hash = hashlib.sha256()
    oracle_re_rows = 0
    oracle_cmp_hash = hashlib.sha256()
    oracle_cmp_rows = 0

    t0 = time.perf_counter()
    with open(weather, "rb") as f:
        header = f.readline()
        oracle_re_hash.update(header)
        oracle_cmp_hash.update(header)
        for line in f:
            c1_end = line.find(b",")
            st = line[:c1_end]
            if pat.search(st):
                oracle_re_hash.update(line)
                oracle_re_rows += 1
            if st == b"C0X100":
                parts = line.split(b",", 4)
                tx_b = parts[3]
                if tx_b:
                    try:
                        if float(tx_b) >= 30.0:
                            oracle_cmp_hash.update(line)
                            oracle_cmp_rows += 1
                    except ValueError:
                        pass
    dt_oracle = time.perf_counter() - t0

    require(
        oracle_re_hash.hexdigest() == h_wr,
        f"Weather regex Python oracle mismatch: {oracle_re_hash.hexdigest()} != {h_wr} "
        f"(rows {oracle_re_rows} vs {ln_wr - 1})",
    )
    require(
        oracle_cmp_hash.hexdigest() == h_wc,
        f"Weather compound Python oracle mismatch: {oracle_cmp_hash.hexdigest()} != {h_wc} "
        f"(rows {oracle_cmp_rows} vs {ln_wc - 1})",
    )
    print(
        f"  [PASS] Weather regex (^C0X10[01]$): {oracle_re_rows:,} rows | {sz_wr:,} B | "
        f"sha256={h_wr} (--where {dt1:.2f}s, flag {dt2:.2f}s)"
    )
    print(
        f"  [PASS] Weather compound (StationId==C0X100 AND Tx>=30): {oracle_cmp_rows:,} rows | "
        f"{sz_wc:,} B | sha256={h_wc} (--where {dt3:.2f}s, flag {dt4:.2f}s)"
    )
    print(f"  Independent Python oracle scan: {dt_oracle:.2f}s")


def verify_hn(quarry: str, hn: str, threads: int, tmp: str) -> None:
    print(f"=== Oracle Verification: Hacker News ({hn}) ===")
    out_where = os.path.join(tmp, "hn_where.csv")
    out_flag = os.path.join(tmp, "hn_flag.csv")

    _, dt1 = run_quarry(
        quarry,
        [
            "export",
            hn,
            "--output",
            out_where,
            "--where",
            'type == "story" AND score >= 500 AND title =~ /^Show HN:/',
            "--threads",
            str(threads),
        ],
    )
    _, dt2 = run_quarry(
        quarry,
        [
            "export",
            hn,
            "--output",
            out_flag,
            "--column",
            "3",
            "--operator",
            "equals",
            "--value",
            "story",
            "--and",
            "12",
            "gte",
            "500",
            "--and",
            "13",
            "regex",
            "^Show HN:",
            "--threads",
            str(threads),
        ],
    )
    h_w, sz_w, _ = sha256_file(out_where)
    h_f, _, _ = sha256_file(out_flag)
    require(h_w == h_f, f"HN --where vs flag mismatch: {h_w} != {h_f}")

    search_out, dt_search = run_quarry(
        quarry,
        [
            "search",
            hn,
            "--query",
            "^Show HN:.*Rust",
            "--regex",
            "--threads",
            str(threads),
        ],
    )

    pat_show = re.compile(r"^Show HN:")
    pat_search = re.compile(r"^Show HN:.*Rust")
    oracle_hash = hashlib.sha256()
    oracle_bytes = 0
    oracle_ids: list[str] = []
    first_search_hit: tuple[int, int, str] | None = None
    t0 = time.perf_counter()
    with open(hn, "rb") as raw_f:
        line_reader = RawRecordLineReader(raw_f)
        reader = csv.reader(line_reader)
        _header = next(reader)
        raw_header = line_reader.take_raw()
        oracle_hash.update(raw_header)
        oracle_bytes += len(raw_header)
        for row_idx, row in enumerate(reader, start=1):
            raw_record = line_reader.take_raw()
            if first_search_hit is None:
                for col_idx, field in enumerate(row, start=1):
                    if pat_search.search(field):
                        first_search_hit = (row_idx, col_idx, field[:80])
                        break
            if len(row) >= 13 and row[2] == "story" and pat_show.search(row[12]):
                try:
                    if float(row[11]) >= 500.0:
                        oracle_ids.append(row[0])
                        oracle_hash.update(raw_record)
                        oracle_bytes += len(raw_record)
                except ValueError:
                    pass
    dt_oracle = time.perf_counter() - t0

    quarry_ids: list[str] = []
    with open(out_where, "r", encoding="utf-8", errors="surrogateescape", newline="") as f:
        reader = csv.reader(f)
        _header = next(reader)
        for row in reader:
            quarry_ids.append(row[0])

    require(
        quarry_ids == oracle_ids,
        f"HN Python oracle ID list mismatch: quarry={len(quarry_ids)} vs oracle={len(oracle_ids)}",
    )
    require(
        oracle_hash.hexdigest() == h_w and oracle_bytes == sz_w,
        f"HN Python oracle SHA-256/byte mismatch: oracle=({oracle_hash.hexdigest()}, {oracle_bytes} B) "
        f"!= quarry=({h_w}, {sz_w} B)",
    )
    if first_search_hit is None:
        raise SystemExit("ORACLE FAILURE: Expected at least one regex search match in Hacker News")
    expected_match = f"Match: data row {first_search_hit[0]}, column {first_search_hit[1]},"
    require(
        expected_match in search_out,
        f"HN search --regex output did not contain {expected_match!r}:\n{search_out}",
    )

    print(
        f"  [PASS] HN compound (type==story AND score>=500 AND title=~^Show HN:): "
        f"{len(oracle_ids):,} rows | {sz_w:,} B | sha256={h_w} "
        f"(--where {dt1:.2f}s, flag {dt2:.2f}s)"
    )
    print(f"  [PASS] HN search --regex '^Show HN:.*Rust' ({dt_search:.2f}s):\n{search_out}")
    print(
        f"         Independent Python first hit: row={first_search_hit[0]} "
        f"col={first_search_hit[1]} val={first_search_hit[2]!r}"
    )
    print(f"  Independent Python csv.reader + raw-record SHA-256 oracle scan: {dt_oracle:.2f}s")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--quarry", default="./target/release/quarry", help="Path to quarry CLI binary")
    parser.add_argument("--weather", default="daily_weather_preprocessed_1896_2023.csv")
    parser.add_argument("--hn", default="hacknernews.csv")
    parser.add_argument("--threads", type=int, default=8)
    args = parser.parse_args()
    if args.threads < 1:
        raise SystemExit("--threads must be >= 1")

    with tempfile.TemporaryDirectory(prefix="quarry-phase6-oracle-") as tmp:
        verify_weather(args.quarry, args.weather, args.threads, tmp)
        verify_hn(args.quarry, args.hn, args.threads, tmp)
    print("ALL_ORACLES_PASSED")


if __name__ == "__main__":
    main()

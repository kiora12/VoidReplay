"""Verify the final VOID UUID box independently of the recorder and FFmpeg."""
import json
import math
import struct
import sys
from pathlib import Path
from typing import BinaryIO
from uuid import UUID

VOID_UUID = UUID("297b96b8-6464-4af0-bfdc-aefa3b4cceaa").bytes
MAX_JSON = 2_000_000


def _read(stream: BinaryIO, size: int) -> bytes:
    data = stream.read(size)
    if len(data) != size:
        raise ValueError("truncated MP4 box")
    return data


def _number(value: object) -> bool:
    return type(value) in (int, float) and math.isfinite(value)


def _metadata(data: bytes) -> dict:
    text = data.decode("utf-8")
    value, end = json.JSONDecoder().raw_decode(text)
    if end != len(text) or not isinstance(value, dict):
        raise ValueError("expected one JSON object with no suffix")
    for key in ("name", "date", "game"):
        if not isinstance(value.get(key), str):
            raise ValueError(f"missing or invalid {key}")
    duration = value.get("duration")
    if not _number(duration) or duration <= 0:
        raise ValueError("invalid duration")
    marks = value.get("marks")
    if not isinstance(marks, list) or not all(_number(m) and 0 <= m <= duration for m in marks):
        raise ValueError("invalid marks")
    return value


def parse_metadata(stream: BinaryIO) -> dict:
    """Walk top-level headers only. In particular, never load mdat into memory."""
    end = stream.seek(0, 2)
    offset = 0
    while offset < end:
        stream.seek(offset)
        size32, kind = struct.unpack(">I4s", _read(stream, 8))
        size = size32
        header = 8
        if size32 == 1:
            size, = struct.unpack(">Q", _read(stream, 8))
            header += 8
        elif size32 == 0:
            size = end - offset  # A zero-size ISO BMFF box extends to EOF.
        if kind == b"uuid":
            header += 16
        if not header <= size <= end - offset:
            raise ValueError(f"invalid {kind!r} box size {size} at {offset}")
        offset += size
        if kind != b"uuid" or _read(stream, 16) != VOID_UUID:
            continue
        # Reject the first non-terminal match, including duplicate VOID boxes.
        if offset != end or size32 in (0, 1):
            raise ValueError("VOID metadata must be a single final UUID box with a 32-bit size")
        if not 0 < size - header <= MAX_JSON:
            raise ValueError("invalid VOID JSON length")
        return _metadata(_read(stream, size - header))
    raise ValueError("missing final VOID UUID box")


def read_metadata(file: Path) -> dict:
    for ext in (".json", ".json.tmp"):
        sidecar = file.with_suffix(ext)
        if sidecar.exists():
            raise ValueError(f"unexpected sidecar {sidecar.name}")
    with file.open("rb") as stream:
        return parse_metadata(stream)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: mp4_metadata.py VIDEO.mp4")
    try:
        # ASCII also works over Windows PowerShell's native command pipeline.
        print(json.dumps(read_metadata(Path(sys.argv[1])), ensure_ascii=True, allow_nan=False))
    except (OSError, ValueError, OverflowError) as error:
        sys.exit(f"VOID metadata: {error}")

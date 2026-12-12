#!/usr/bin/env python3
"""Read the Rdesk service's authenticated local status v1 API."""

import argparse
import http.client
import ipaddress
import json
import os
import sys
from contextlib import closing
from pathlib import Path
from urllib.parse import urlsplit


SECTIONS = ("service", "capabilities", "sessions")
MAX_REPLY_BYTES = 8 * 1024 * 1024


def loopback_endpoint(value):
    try:
        url = urlsplit(value)
        address = ipaddress.ip_address(url.hostname)
        port = url.port if url.port is not None else 80
    except (TypeError, ValueError):
        raise argparse.ArgumentTypeError("use a literal loopback HTTP URL") from None
    if (
        url.scheme != "http"
        or not address.is_loopback
        or not port
        or url.username is not None
        or url.path not in ("", "/")
        or url.query
        or url.fragment
    ):
        raise argparse.ArgumentTypeError("use a literal loopback HTTP URL")
    return str(address), port


def read_status(connection, section, token):
    connection.request(
        "GET", f"/v1/status/{section}", headers={"Authorization": f"Bearer {token}"}
    )
    response = connection.getresponse()
    if response.status != 200:
        raise RuntimeError(f"{section} returned HTTP {response.status}")
    body = response.read(MAX_REPLY_BYTES + 1)
    if len(body) > MAX_REPLY_BYTES:
        raise RuntimeError(f"{section} response exceeded the client size limit")
    try:
        document = json.loads(body)
    except (UnicodeError, ValueError):
        raise RuntimeError(f"{section} returned invalid JSON") from None
    if (
        not isinstance(document, dict)
        or type(document.get("api_version")) is not int
        or document["api_version"] != 1
        or "data" not in document
    ):
        raise RuntimeError(f"{section} did not return a status v1 response")
    return document["data"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--url", type=loopback_endpoint, default="http://127.0.0.1:9533")
    parser.add_argument("--section", choices=SECTIONS, help="read a single section")
    parser.add_argument("--token-file", type=Path, help="read the bearer from a private local file")
    args = parser.parse_args()

    try:
        token = (
            args.token_file.read_text(encoding="ascii").rstrip("\r\n")
            if args.token_file
            else os.environ.get("MRD_STATUS_READ_TOKEN", "")
        )
        if len(token) != 43 or any(not (c.isascii() and (c.isalnum() or c in "-_")) for c in token):
            raise RuntimeError("set MRD_STATUS_READ_TOKEN or supply a valid private --token-file")
        sections = (args.section,) if args.section else SECTIONS
        with closing(http.client.HTTPConnection(*args.url, timeout=6)) as connection:
            data = {section: read_status(connection, section, token) for section in sections}
        print(json.dumps({"api_version": 1, **data}, ensure_ascii=False, indent=2))
    except (OSError, UnicodeError, RuntimeError, http.client.HTTPException) as error:
        print(f"rdesk-status: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())

"""Python client side of the offline Rust compatibility test."""

import json
import re
import sys
from importlib.metadata import version

import httpx
from orb import Orb

base = sys.argv[1]
if not re.fullmatch(r"http://127\.0\.0\.1:[1-9][0-9]{0,4}/v1", base):
    raise ValueError("Expected the loopback twin")
if version("orb-billing") != "4.109.0":
    raise ValueError("Unexpected SDK version")

trace = []
bodies = []


def guard(request: httpx.Request) -> None:
    target = str(request.url).split("?", 1)[0]
    if request.method != "GET" or target != base + "/customers" or len(trace) >= 3:
        raise ValueError("Unexpected SDK request")


def record(response: httpx.Response) -> None:
    response.read()
    bodies.append(response.json())
    trace.append([response.request.url.raw_path.decode("ascii"), response.status_code])


with httpx.Client(
    trust_env=False,
    follow_redirects=False,
    event_hooks={"request": [guard], "response": [record]},
) as transport:
    client = Orb(
        base_url=base,
        api_key="twin-synthetic-test",
        http_client=transport,
        timeout=3,
        max_retries=1,
    )
    pages = [
        {
            "ids": [customer.id for customer in page.data],
            "more": page.pagination_metadata.has_more,
            "cursor": page.pagination_metadata.next_cursor,
        }
        for page in client.customers.list().iter_pages()
    ]
    print(json.dumps({"pages": pages, "trace": trace, "bodies": bodies}))

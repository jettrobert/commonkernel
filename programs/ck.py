"""commonkernel helpers for a workload's own programs (prepare, check, evaluate).

A program tells the kernel things by printing one JSON line per message on stdout (anything
else it prints is kept as its output). Everything it fetches from the web goes through the
kernel's fetch gateway, which records the request and the bytes that came back.

    import ck
    data = ck.fetch_json("https://example.com/data.json")
    ck.result("brier", 0.18, agent="a01", item="nba-tor-was")   # evaluate
    ck.schedule("2026-10-26T23:00:00Z", "first game ends")       # evaluate: run me again then
    ck.done()                                                     # evaluate: nothing left to do
    ck.items(["nba-tor-was", ...])                               # prepare: the run's items
"""

import json
import os
import urllib.error
import urllib.request


def fetch(url):
    """GET `url` through the kernel's fetch gateway. Returns (status, body bytes)."""
    req = urllib.request.Request(
        os.environ["CK_FETCH_URL"],
        data=json.dumps({"url": url}).encode(),
        headers={"content-type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=120) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def fetch_json(url):
    """GET `url` and parse it as JSON; raises if the status isn't 200."""
    status, body = fetch(url)
    if status != 200:
        raise RuntimeError(f"{url}: HTTP {status}: {body[:200]!r}")
    return json.loads(body)


def say(message):
    print(json.dumps(message), flush=True)


def items(names):
    say({"items": list(names)})


def result(name, value, agent=None, item=None, evidence=""):
    """One result: about the run (no agent, no item), an agent, or an agent's item. `value` can
    be a number, a verdict, any text."""
    r = {"name": name, "value": value}
    if agent is not None:
        r["agent"] = agent
    if item is not None:
        r["item"] = item
    if evidence:
        r["evidence"] = evidence
    say({"result": r})


def schedule(at, note=""):
    """Ask to be run again at `at` (UTC, e.g. 2026-10-26T23:00:00Z)."""
    say({"schedule": {"at": at, "note": note}})


def done():
    """Nothing more to evaluate for this run."""
    say({"done": True})

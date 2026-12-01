#!/usr/bin/env python3
"""The workday's `day` report: the operator's day per client and project, with what he did,
what landed, what's open, and his marks (communicated, check-on, notes).

Run by the kernel: `day.py <facts> <out>` (see src/report.rs for the facts files). This
program owns the shape; the kernel owns the facts and the marks' mechanics.

Board keys this report reads and declares (all on `board@project`):
  digest/<day>/<client>/<project>        the coordinator's entry (context, actions, conclusions)
  digest/<day>/<client>/communicated     the operator's: who was told, where, when          (mark, replace)
  digest/<day>/<client>/check-on         the operator's: what he said he'd check on          (mark, append)
  digest/<day>/<client>/<project>/you    the operator's notes on that project (also messaged) (mark, append)
  work/<client>/<project>/<task>…        the work tree; entries not `done` are open
"""
import json
import os
import sys
from collections import OrderedDict
from datetime import datetime, timedelta, timezone


def jsonl(path):
    if not os.path.exists(path):
        return []
    with open(path) as f:
        return [json.loads(l) for l in f if l.strip()]


def field(text, name):
    for l in text.splitlines():
        if l.startswith(name + ":"):
            return l[len(name) + 1:].strip()
    return ""


def items(text):
    out = []
    for l in text.splitlines():
        l = l.lstrip("[0123456789]").strip()
        if l:
            out.append(l)
    return out


def clip(s, n):
    s = (s or "").splitlines()[0].strip() if s else ""
    return s if len(s) <= n else s[:n] + "…"


def main(facts, out):
    meta = json.load(open(os.path.join(facts, "meta.json")))
    at = meta["at"]
    tz = timezone(timedelta(seconds=meta["tz_offset_seconds"]))

    def local_day(ns):
        return datetime.fromtimestamp(ns / 1e9, tz).strftime("%Y-%m-%d")

    def clock(ns):
        return datetime.fromtimestamp(ns / 1e9, tz).strftime("%H:%M")

    day_label = datetime.strptime(at, "%Y-%m-%d").strftime("%a %-d %b %Y")
    connections = json.load(open(os.path.join(facts, "connections.json")))
    client_of = {n: (c.get("tags", {}).get("client") or "").lower() for n, c in connections.items()}

    clients = OrderedDict()

    def client(name):
        name = name.strip().lower()
        if name not in clients:
            clients[name] = {"communicated": None, "check_on": [], "flag": False,
                             "projects": OrderedDict(), "acts": [], "landed": []}
        return clients[name]

    def project(c, name):
        if name not in c["projects"]:
            c["projects"][name] = {"entry": None, "by": "", "notes": [], "open": []}
        return c["projects"][name]

    # The board.
    for row in jsonl(os.path.join(facts, "surfaces", "board.jsonl")):
        key, by, text = row["key"], row["by"], row["text"]
        yours = by.startswith("you ")
        if key.startswith("digest/"):
            parts = key.split("/")
            if len(parts) < 4 or parts[1] != at:
                continue
            c = client(parts[2])
            rest = "/".join(parts[3:])
            if rest in ("communicated", "check-on"):
                if not yours:
                    c["flag"] = True
                elif rest == "communicated":
                    c["communicated"] = text
                else:
                    c["check_on"] = items(text)
            elif rest.endswith("/you"):
                if not yours:
                    c["flag"] = True
                else:
                    project(c, rest[:-4])["notes"] = items(text)
            else:
                p = project(c, rest)
                p["entry"], p["by"] = text, by
        elif key.startswith("work/"):
            parts = key.split("/")
            if len(parts) < 3:
                continue
            status = field(text, "status")
            if not status or status == "done":
                continue
            project(client(parts[1]), parts[2])["open"].append({
                "status": status, "what": field(text, "what"), "linear": field(text, "linear"),
                "blocker": field(text, "blocker"), "decision": field(text, "decision")})

    # The log: the operator's acts, phrased; landed writes.
    def phrase(a):
        k = a["kind"]
        if k == "answered":
            return f'{clip(a.get("their_reason"), 70)} → {clip(a.get("text"), 80)}'
        if k == "declined":
            return f'{clip(a.get("their_reason"), 70)} ({clip(a.get("text"), 60)})'
        if k == "granted" and a.get("tool") == "access":
            return f'{clip(a.get("text"), 40)}: {clip(a.get("their_reason"), 70)}'
        if k == "approved":
            return f'{a.get("service")} {a.get("tool")} ({a.get("agent")}) — {clip(a.get("their_reason"), 80)}'
        if k == "rejected":
            return f'{a.get("service")} {a.get("tool")} ({a.get("agent")}): {clip(a.get("text"), 80)}'
        if k == "asked":
            return f'{a.get("to")} about {a.get("action")}: {clip(a.get("text"), 90)}'
        if k == "note":
            return f'{a.get("to")}: {clip(a.get("text"), 90)}'
        if k == "mark":
            return f'{a.get("key", "").split("/")[-1]}: {clip(a.get("text"), 90)}'
        if k == "closed":
            return f'the day ({a.get("run_id")})'
        return clip(a.get("text"), 90)

    def act_client(a):
        for k in a.get("keys") or []:
            if k.startswith("work/"):
                return k.split("/")[1].lower()
        if a.get("kind") == "mark":
            parts = a.get("key", "").split("/")
            if len(parts) >= 3 and parts[0] == "digest":
                return parts[2]
        return client_of.get(a.get("service") or "", "") or None

    you = []
    for a in jsonl(os.path.join(facts, "acts.jsonl")):
        if local_day(a["wall_ns"]) != at:
            continue
        line = {"t": clock(a["wall_ns"]), "kind": a["kind"], "what": phrase(a), "client": act_client(a), "n": 1}
        if you and you[-1]["kind"] == line["kind"] and you[-1]["what"] == line["what"]:
            you[-1]["n"] += 1
        else:
            you.append(line)
    for a in you:
        if a["client"]:
            client(a["client"])["acts"].append(a)

    landed = []
    for l in jsonl(os.path.join(facts, "landed.jsonl")):
        if local_day(l["wall_ns"]) != at:
            continue
        row = {"t": clock(l["wall_ns"]), "agent": l["agent"], "service": l["service"], "tool": l["tool"],
               "ok": l["ok"], "reason": clip(l["reason"], 110), "n": 1}
        if landed and all(landed[-1][k] == row[k] for k in ("agent", "service", "tool", "reason", "ok")):
            landed[-1]["n"] += 1
        else:
            landed.append(row)
    for l in landed:
        client(client_of.get(l["service"]) or "example-org")["landed"].append(l)

    def shown(a):
        return (f'×{a["n"]} ' if a["n"] > 1 else "") + a["what"]

    # Pages.
    pages, marks = [], []
    os.makedirs(out, exist_ok=True)

    def page(name, title, lines):
        fn = name.replace("/", "__").replace(" ", "_") + ".md"
        with open(os.path.join(out, fn), "w") as f:
            f.write("\n".join(lines) + "\n")
        pages.append({"name": name, "title": title, "file": fn})

    lines = [f"# you · {day_label}", ""]
    if not you:
        lines.append("_nothing of yours recorded this day_")
    for a in you:
        tag = f"  `[{a['client']}]`" if a["client"] else ""
        lines.append(f"- `{a['t']}` **{a['kind']}** {shown(a)}{tag}")
    page("you", f"you today · {len(you)}", lines)

    for name, c in clients.items():
        lines = [f"# {name} · {day_label}", ""]
        comm = f"✓ {c['communicated']}" if c["communicated"] else "✗ not yet"
        lines.append(f"**communicated to client**  {comm}")
        if c["flag"]:
            lines.append("")
            lines.append("**!** an agent wrote to a key that is the operator's alone; ignored")
        lines += ["", "**you said you'd check on**"]
        lines += [f"- {n}" for n in c["check_on"]] or ["- _(nothing noted)_"]
        for pname, p in c["projects"].items():
            lines += ["", f"## {name} › {pname}", ""]
            if p["entry"]:
                lines.append(f"_the coordinator's entry, by {p['by']}_")
                lines.append("")
                lines += p["entry"].splitlines()
            else:
                lines.append("_no digest entry from the coordinator yet for this day_")
            for n in p["notes"]:
                lines.append(f"- **your note** {n}")
            if p["open"]:
                lines += ["", "**open now (the work tree)**"]
                for o in p["open"]:
                    extra = ""
                    if o["linear"] and o["linear"] != "none":
                        extra += f"  `{o['linear']}`"
                    if o["blocker"] and o["blocker"] != "none":
                        extra += f"  · blocker: {o['blocker']}"
                    lines.append(f"- **[{o['status']}]** {o['what']}{extra}")
        if c["landed"]:
            lines += ["", "**landed: writes that ran on this client's connections**"]
            for l in c["landed"]:
                n = f"×{l['n']} " if l["n"] > 1 else ""
                st = "landed" if l["ok"] else "**FAILED**"
                lines.append(f"- `{l['t']}` {st} {n}{l['service']} {l['tool']} ({l['agent']}) — {l['reason']}")
        if c["acts"]:
            lines += ["", "**you, on this client**"]
            for a in c["acts"]:
                lines.append(f"- `{a['t']}` **{a['kind']}** {shown(a)}")
        page(name, f"{name} {'✓' if c['communicated'] else '✗'}", lines)
        marks.append({"name": "communicated", "key": "c", "page": name,
                      "prompt": f"{name} was told (who, where, when): ",
                      "surface": "board", "surface_key": f"digest/{at}/{name}/communicated", "mode": "replace"})
        marks.append({"name": "check-on", "key": "n", "page": name,
                      "prompt": f"you'll check on, for {name}: ",
                      "surface": "board", "surface_key": f"digest/{at}/{name}/check-on", "mode": "append"})
        for pname, p in c["projects"].items():
            pg = f"{name} › {pname}"
            plines = [f"# {pg} · {day_label}", ""]
            if p["entry"]:
                plines.append(f"_the coordinator's entry, by {p['by']}_")
                plines.append("")
                plines += p["entry"].splitlines()
            else:
                plines.append("_no digest entry from the coordinator yet for this day_")
            for n in p["notes"]:
                plines.append(f"- **your note** {n}")
            if p["open"]:
                plines += ["", "**open now (the work tree)**"]
                for o in p["open"]:
                    extra = ""
                    if o["linear"] and o["linear"] != "none":
                        extra += f"  `{o['linear']}`"
                    if o["blocker"] and o["blocker"] != "none":
                        extra += f"  · blocker: {o['blocker']}"
                    plines.append(f"- **[{o['status']}]** {o['what']}{extra}")
            page(pg, f"  › {pname}", plines)
            marks.append({"name": "note", "key": "t", "page": pg,
                          "prompt": f"your note on {pg}: ",
                          "surface": "board", "surface_key": f"digest/{at}/{name}/{pname}/you",
                          "mode": "append", "tell": "coordinator"})

    with open(os.path.join(out, "index.json"), "w") as f:
        json.dump({"title": f"{meta['project']} › digest · {day_label}", "pages": pages, "marks": marks}, f)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])

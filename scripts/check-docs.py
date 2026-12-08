#!/usr/bin/env python3
"""Offline documentation checks; prose accuracy remains a review responsibility."""
import argparse
import fnmatch
import json
import re
import subprocess
from pathlib import Path
from urllib.parse import unquote, urlsplit


def changed_files(root, base):
    result = subprocess.run(
        ["git", "diff", "--name-only", "-z", base, "HEAD", "--"],
        cwd=root, check=True, capture_output=True,
    )
    return set(result.stdout.decode().rstrip("\0").split("\0")) - {""}


def check(root, base=None):
    root = root.resolve()
    config = json.loads((root / "docs/workflow.json").read_text())
    errors = []
    pages = sorted({p for pattern in config["pages"] for p in root.glob(pattern)})
    allowed_external = {(root / p).resolve() for p in config.get("allow_external_local", [])}
    if not pages:
        errors.append("no documentation pages found")

    def local_file(path, origin, allow_external=False):
        target = (origin / unquote(path)).resolve()
        if not target.is_relative_to(root) and not (allow_external and target in allowed_external):
            errors.append(f"path leaves documentation repository: {path}")
            return None
        if not target.is_file():
            errors.append(f"missing file: {path}")
            return None
        return target

    for page in pages:
        text = page.read_text()
        if text.count("```") % 2:
            errors.append(f"{page.relative_to(root)}: unclosed code fence")
        # Ignore fenced code when looking for Markdown links.
        prose = re.sub(r"```[^\n]*\n.*?```", "", text, flags=re.S)
        for url in re.findall(r"!?\[[^\]]*\]\(([^)\s]+)(?:\s+\"[^\"]*\")?\)", prose):
            parts = urlsplit(url)
            if parts.scheme or parts.netloc or not parts.path:
                continue
            local_file(parts.path, page.parent, allow_external=True)
        for fixture, code in re.findall(
            r"<!-- fixture: ([^\n]+) -->\s*```(?:gila|glia)\n(.*?)```", text, flags=re.S
        ):
            target = local_file(fixture.strip(), root)
            if target and target.read_text().strip() != code.strip():
                errors.append(f"{page.relative_to(root)}: example differs from {fixture}")
        if config.get("public"):
            for pattern in [r"/(?:Users|home)/[^\s]+", r"-----BEGIN [A-Z ]*PRIVATE KEY-----", r"gh[pousr]_[A-Za-z0-9]{20,}"]:
                if re.search(pattern, text):
                    errors.append(f"{page.relative_to(root)}: possible private material; review required")

    if config.get("navigation"):
        nav = local_file(config["navigation"], root)
        if nav:
            targets = {((nav.parent / urlsplit(p).path).resolve()) for p in re.findall(r"\]\(([^)]+)\)", nav.read_text()) if not urlsplit(p).scheme}
            for page in pages:
                if page != nav and page.resolve() not in targets:
                    errors.append(f"{page.relative_to(root)}: missing from navigation")

    implementation = {p.relative_to(root).as_posix() for pattern in config["implementation"] for p in root.glob(pattern) if p.is_file()}
    if "coverage" in config:
        covered = set()
        for entry in config["coverage"]:
            for path in entry["docs"]:
                local_file(path, root)
            covered.update(entry["files"])
        for path in sorted(implementation - covered):
            errors.append(f"{path}: missing implementation documentation mapping")

    if base:
        changed = changed_files(root, base)
        behavior = {p for p in changed if any(fnmatch.fnmatchcase(p, pattern) for pattern in config["implementation"])}
        covered = set()
        for path in sorted(changed):
            if not (path.startswith("docs/changes/") and path.endswith(".json") and (root / path).is_file()):
                continue
            record = json.loads((root / path).read_text())
            for key in ["behavior", "files", "docs", "verification"]:
                if not record.get(key):
                    errors.append(f"{path}: missing {key}")
            valid_docs = [local_file(p, root) for p in record.get("docs", [])]
            if not any(p in changed for p in record.get("docs", [])) and not record.get("existing_docs_reason"):
                errors.append(f"{path}: update documentation or explain existing coverage")
            if valid_docs and all(valid_docs):
                covered.update(record.get("files", []))
        for path in sorted(behavior - covered):
            errors.append(f"{path}: changed implementation needs a documentation change record")
    return errors, len(pages)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    parser.add_argument("--base", help="Git base revision for checking documented changes against HEAD")
    args = parser.parse_args()
    try:
        errors, count = check(args.root, args.base)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as exc:
        print(f"Documentation check failed: {exc}")
        return 1
    if errors:
        print("\n".join(errors))
        return 1
    print(f"Documentation checks passed ({count} pages). Prose accuracy still requires review.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())

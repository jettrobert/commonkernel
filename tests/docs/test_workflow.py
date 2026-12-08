import importlib.util
import json
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("check_docs", ROOT / "scripts/check-docs.py")
checker = importlib.util.module_from_spec(spec)
spec.loader.exec_module(checker)


class DocumentationChecks(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.write("docs/workflow.json", json.dumps({"pages": ["docs/*.md"], "implementation": ["src/*.rs"], "public": True}))
        self.write("docs/README.md", "# Guide\n\nDocumented behavior.\n")

    def write(self, path, content):
        p = self.root / path
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(content)

    def git(self, *args):
        return subprocess.check_output(["git", *args], cwd=self.root, stderr=subprocess.DEVNULL).decode().strip()

    def commit(self):
        self.git("add", ".")
        self.git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "commit.gpgsign=false", "commit", "-m", "fixture")

    def test_missing_links_and_escaping_links_fail(self):
        self.write("docs/README.md", "[missing](absent.md) [outside](../../outside.md)\n")
        errors, _ = checker.check(self.root)
        self.assertTrue(any("missing file" in e for e in errors))
        self.assertTrue(any("leaves documentation" in e for e in errors))

    def test_stale_fixture_examples_fail(self):
        self.write("example.glia", "fn main() -> Int { 1 }\n")
        self.write("docs/README.md", "<!-- fixture: example.glia -->\n```glia\nfn main() -> Int { 2 }\n```\n")
        self.assertTrue(any("example differs" in e for e in checker.check(self.root)[0]))

    def test_public_pages_reject_machine_paths(self):
        self.write("docs/README.md", "Local evidence: /Users/fixture/private/result.json\n")
        self.assertTrue(any("private material" in e for e in checker.check(self.root)[0]))

    def test_changed_implementation_requires_changed_documentation_record(self):
        self.git("init", "-q")
        self.write("src/lib.rs", "// initial\n")
        self.commit()
        base = self.git("rev-parse", "HEAD")
        self.write("src/lib.rs", "// changed\n")
        self.commit()
        self.assertTrue(any("needs a documentation" in e for e in checker.check(self.root, base)[0]))
        self.write("docs/changes/example.json", json.dumps({"behavior": "Changed example", "files": ["src/lib.rs"], "docs": ["docs/README.md"], "verification": "Synthetic check", "existing_docs_reason": "The correction restores the already documented behavior."}))
        self.commit()
        self.assertEqual(checker.check(self.root, base)[0], [])
        newer = self.git("rev-parse", "HEAD")
        self.write("src/lib.rs", "// another change\n")
        self.commit()
        self.assertTrue(checker.check(self.root, newer)[0], "an old record cannot cover a new change")

    def test_record_without_updated_docs_or_existing_coverage_reason_fails(self):
        self.git("init", "-q")
        self.write("src/lib.rs", "// initial\n")
        self.commit()
        base = self.git("rev-parse", "HEAD")
        self.write("src/lib.rs", "// changed\n")
        self.write("docs/changes/example.json", json.dumps({"behavior": "Changed", "files": ["src/lib.rs"], "docs": ["docs/README.md"], "verification": "Synthetic check"}))
        self.commit()
        self.assertTrue(any("update documentation" in e for e in checker.check(self.root, base)[0]))


if __name__ == "__main__":
    unittest.main()

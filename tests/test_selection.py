"""Exercise context-menu hit testing on a local, isolated page."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


class SelectionTest(unittest.TestCase):
    def test_selection_hit_testing(self):
        script = (Path(__file__).resolve().parents[1] / "src/selected_text.js").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as work:
            page = Path(work) / "selection.html"
            page.write_text("""<!doctype html><meta charset=utf-8>
                <body style="margin: 100px 0 0 200px">
                <p id="sample">Sample text</p><p id="other">Outside</p><p contenteditable id="edit">Private</p>
                <script>
                const extract = (""" + script + """);
                const selection = document.getSelection();
                function select(id) {
                    const range = document.createRange();
                    range.selectNodeContents(document.getElementById(id));
                    selection.removeAllRanges();
                    selection.addRange(range);
                    const r = range.getClientRects()[0];
                    return [r.left + 2, r.top + 2];
                }
                const pos = select("sample");
                const outside = document.getElementById("other").getBoundingClientRect();
                const results = [extract(...pos), extract(outside.left+2,outside.top+2)];
                selection.removeAllRanges();
                results.push(extract(...pos), extract(...select("edit")));
                document.body.textContent = JSON.stringify(results);
                </script>""", encoding="utf-8")
            result = subprocess.run(
                [os.environ.get("CHROMIUM", "chromium"), "--headless", "--disable-gpu",
                 "--disable-background-networking", "--no-first-run", "--force-device-scale-factor=1.5",
                 f"--user-data-dir={work}/profile", "--dump-dom", page.as_uri()],
                check=True, text=True, capture_output=True, timeout=30)
            self.assertIn('["Sample text","","",""]', result.stdout)


if __name__ == "__main__":
    unittest.main()

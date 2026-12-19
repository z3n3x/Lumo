"""Smoke-test the DOM extractor against a local synthetic fixture using Chromium."""
import re
from pathlib import Path
import os
import subprocess
import tempfile
import unittest

PROJECT = Path(__file__).resolve().parents[1]

class PageExcerptTest(unittest.TestCase):
    def test_visibility_and_limits(self):
        extractor = (PROJECT / "src/page_excerpt.js").read_text(encoding="utf-8")
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "fixture.html"
            path.write_text(f"""<!doctype html><meta charset=utf-8><body>
<p>Visible article</p><div hidden>secret-a</div>
<div style="display:none"><p>secret-b</p></div>
<div style="visibility:hidden">secret-c</div>
<div style="opacity:0"><p>secret-d</p></div>
<form><label>secret-e<input value="secret-f"></label></form>
<div contenteditable><strong>secret-g</strong></div>
<iframe srcdoc="<b>secret-h</b>"></iframe>
<div aria-hidden="true">secret-i</div>
<p>{'x' * 16000}</p><p>oversized-tail</p>
<script>
  document.body.replaceChildren(Object.assign(document.createElement('pre'), {{
    id: 'extracted', textContent: {extractor}
  }}));
</script>
""", encoding="utf-8")
            chromium = os.environ.get("CHROMIUM", "chromium")
            # Only the synthetic file above is loaded; use an isolated, temporary profile.
            args = [chromium, "--headless", "--disable-gpu", "--disable-background-networking",
                    "--no-first-run", f"--user-data-dir={work}/profile"]
            if os.environ.get("CHROMIUM_TEST_NO_SANDBOX") == "1":
                args.append("--no-sandbox")
            result = subprocess.run(args + ["--dump-dom", path.as_uri()], check=True,
                                    text=True, capture_output=True, timeout=30)
            excerpt = re.search(r'<pre id="extracted">(.*?)</pre>', result.stdout, re.S)[1]
            self.assertTrue(excerpt.startswith("Visible article"))
            self.assertNotIn("secret-", excerpt)
            self.assertNotIn("oversized-tail", excerpt)
            self.assertLessEqual(len(excerpt), 14000)

if __name__ == "__main__":
    unittest.main()

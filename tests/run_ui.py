"""Run the offline WaDesk DOM tests in an isolated headless browser."""
from pathlib import Path
import os
import re
import shutil
import subprocess
import tempfile


def run():
    chrome = (
        os.environ.get("CHROME_BIN")
        or shutil.which("google-chrome")
        or shutil.which("chromium")
        or shutil.which("chrome")
        or r"C:\Program Files\Google\Chrome\Application\chrome.exe"
    )
    page = Path(__file__).with_name("ui.html").resolve().as_uri()
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
        result = subprocess.run(
            [
                chrome, "--headless", "--disable-gpu", "--disable-background-networking",
                "--no-first-run", f"--user-data-dir={folder}", "--window-size=390,540",
                "--virtual-time-budget=120000", "--dump-dom", page,
            ],
            capture_output=True, timeout=150, encoding="utf-8", errors="replace",
        )
        report = re.search(r'<pre id="results".*?</pre>', result.stdout, re.S)
        if report:
            print(report.group())
        if result.returncode or not report or 'data-failures="0"' not in report.group():
            raise SystemExit(result.stderr or "UI tests failed or did not finish")


if __name__ == "__main__":
    run()

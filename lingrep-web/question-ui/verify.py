#!/usr/bin/env python3
"""Capture desktop and mobile question results and optionally verify CLI parity."""

import argparse
import base64
import contextlib
import json
import re
import shutil
import subprocess
import tempfile
import time
from itertools import zip_longest
from pathlib import Path
from urllib.parse import parse_qsl, urlencode, urlsplit
from urllib.request import ProxyHandler, Request, build_opener


def match_records(stream, analysis):
    run = json.loads(next(stream, b"null"))
    if not run or run["type"] != "run" or run["data"]["analysis_identity"] != analysis:
        raise RuntimeError("Export has a different analysis identity or no run record")
    for line in stream:
        record = json.loads(line)
        if record["type"] == "match":
            match = record["data"]
            if record["schema"] == "lingrep.question-results/v2":
                restore_context_tokens(match)
            yield match
        elif record["type"] == "complete":
            return
    raise RuntimeError("Export ended without a completion record")


def restore_context_tokens(match):
    span = match["span"]
    for tokens, start in (
        (match["left_context"], span["start"] - len(match["left_context"])),
        (match["right_context"], span["end"]),
    ):
        for index, token in enumerate(tokens, start):
            token.setdefault("index", index)
            attributes = token["attributes"]
            if "surface" in attributes:
                attributes.setdefault("text", attributes["surface"])


def verify_parity(ling, corpus, run, run_url, http, output):
    query = output / "parity.lx"
    query.write_text(run["source"], encoding="utf-8")
    command = [
        ling,
        "--json",
        "matches",
        "--corpus",
        corpus,
        "--patterns",
        query,
        "--context",
        "24",
        "--publish-attribute",
        "surface",
    ]
    for key in ("title", "author", "identifier", "release", "url", "doi"):
        command.extend(["--source-metadata", f"@document.{key}"])
    if run["where"]:
        command.extend(["--where", run["where"]])
    if overlaps := run["contract_run"].get("overlaps"):
        command.extend(["--overlaps", overlaps])

    cli_export = output / "cli-matches.jsonl"
    with cli_export.open("wb") as stream:
        subprocess.run(command, stdout=stream, check=True, timeout=300)
    with (
        http.open(run_url + "/export", timeout=60) as browser,
        cli_export.open("rb") as cli,
    ):
        analysis = run["contract_run"]["analysis_identity"]
        count = 0
        for count, (browser_match, cli_match) in enumerate(
            zip_longest(match_records(browser, analysis), match_records(cli, analysis)),
            1,
        ):
            if browser_match is not None:
                # The browser includes source spacing for display.
                for field in ("tokens", "left_context", "right_context"):
                    for token in browser_match[field]:
                        token.pop("space_before", None)
            if browser_match != cli_match:
                raise RuntimeError(
                    f"Browser export differs from the CLI at match {count}"
                )
    if count != run["received"]:
        raise RuntimeError(
            f"Browser export contains {count} of {run['received']} matches"
        )


def capture_results(url, output, http, chromium):
    with (output / "browser-driver.log").open("w") as log:
        driver = subprocess.Popen(
            ["chromedriver", "--port=0"],
            stdout=subprocess.PIPE,
            stderr=log,
            text=True,
        )
        session = None
        try:
            for line in driver.stdout:
                if match := re.search(r"started successfully on port (\d+)", line):
                    driver_url = "http://127.0.0.1:" + match[1]
                    break
            else:
                raise RuntimeError("ChromeDriver did not start")

            def request(path, body=None, method=None):
                data = None if body is None else json.dumps(body).encode()
                with http.open(
                    Request(
                        driver_url + path,
                        data=data,
                        headers={"Content-Type": "application/json"},
                        method=method,
                    ),
                    timeout=30,
                ) as response:
                    return json.load(response)["value"]

            session = request(
                "/session",
                {
                    "capabilities": {
                        "alwaysMatch": {
                            "browserName": "chrome",
                            "goog:chromeOptions": {
                                "binary": chromium,
                                "args": [
                                    "--headless",
                                    "--no-sandbox",
                                    "--disable-dev-shm-usage",
                                ],
                            },
                        }
                    }
                },
            )["sessionId"]
            prefix = "/session/" + session

            def js(source):
                return request(prefix + "/execute/sync", {"script": source, "args": []})

            def wait(source):
                deadline = time.monotonic() + 120
                while not (value := js(source)):
                    if time.monotonic() >= deadline:
                        status = js(
                            "return document.querySelector('#status')?.textContent"
                        )
                        raise RuntimeError(
                            f"Question page did not reach the expected state: {status}"
                        )
                    time.sleep(0.1)
                return value

            request(prefix + "/url", {"url": url})
            wait("return !!document.querySelector('#corpus')?.value")
            js("document.querySelector('#query-form').requestSubmit()")
            phase = wait(
                "const status=document.querySelector('#status-dot').classList;"
                "return ['complete','failed','cancelled'].find(phase=>status.contains(phase));"
            )
            if phase != "complete":
                raise RuntimeError(
                    js("return document.querySelector('#error').textContent")
                )
            run_url = wait(
                "const panel=document.querySelector('.result-panel[data-run]');"
                "if (panel && !panel.querySelector('.kwic-list[aria-busy=true]')) "
                "return new URL('api/questions/runs/'+panel.dataset.run,document.baseURI).href;"
            )

            for name, width, height in [("desktop", 1440, 1100), ("mobile", 390, 844)]:
                request(
                    prefix + "/goog/cdp/execute",
                    {
                        "cmd": "Emulation.setDeviceMetricsOverride",
                        "params": {
                            "width": width,
                            "height": height,
                            "deviceScaleFactor": 1,
                            "mobile": False,
                        },
                    },
                )
                request(
                    prefix + "/execute/async",
                    {
                        "script": "const done=arguments[0];requestAnimationFrame(()=>requestAnimationFrame(done));",
                        "args": [],
                    },
                )
                (output / f"{name}.png").write_bytes(
                    base64.b64decode(request(prefix + "/screenshot"))
                )
            return run_url
        finally:
            if session:
                with contextlib.suppress(OSError):
                    request("/session/" + session, method="DELETE")
            if driver.poll() is None:
                driver.terminate()
                try:
                    driver.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    driver.kill()
                    driver.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "url", help="Question page URL, optionally with a query in the fragment"
    )
    parser.add_argument("--output", type=Path)
    parser.add_argument("--ling", type=Path)
    parser.add_argument(
        "--corpus", type=Path, help="Prepared artifact used by the selected dataset"
    )
    parser.add_argument(
        "--author-dataset", help="Dataset key. The page supplies the default."
    )
    parser.add_argument("--expected-matches", type=int)
    args = parser.parse_args()
    if bool(args.ling) != bool(args.corpus):
        parser.error("--ling and --corpus must be supplied together")
    chromium = shutil.which("chromium")
    if chromium is None:
        parser.error("chromium is required")

    url = urlsplit(args.url)
    params = dict(parse_qsl(url.fragment))
    if args.ling and (params.get("pattern") or params.get("document")):
        parser.error("CLI parity requires a URL without a pattern or document limit")
    for key in (
        "evidence",
        "attempt",
        "completed",
        "sections",
        "occurrence",
        "entry",
        "view",
    ):
        params.pop(key, None)
    params.update({"fresh": "1", "run": "0"})
    if args.author_dataset:
        params["corpus"] = args.author_dataset
    output = args.output or Path(tempfile.mkdtemp(prefix="ling-ui-check-"))
    output.mkdir(parents=True, exist_ok=True)
    http = build_opener(ProxyHandler({}))

    run_url = capture_results(
        url._replace(fragment=urlencode(params)).geturl(), output, http, chromium
    )
    with http.open(run_url, timeout=60) as response:
        run = json.load(response)
    if args.expected_matches is not None and run["received"] != args.expected_matches:
        raise RuntimeError(
            f"Expected {args.expected_matches} matches, got {run['received']}"
        )
    if args.ling:
        verify_parity(args.ling, args.corpus, run, run_url, http, output)
    print(f"{run['received']} matches. Screenshots in {output}")


if __name__ == "__main__":
    main()

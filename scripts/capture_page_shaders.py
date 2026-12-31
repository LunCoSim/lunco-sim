#!/usr/bin/env python3
"""Write the shader texts of a web build, which its page links ahead of time.

    scripts/capture_page_shaders.py dist/luncosim

Opens the page's first scene in Chrome and writes `shaders.json` beside the
page: every program that the page linked until the scene was drawn. A browser
keeps linked programs, so `linkShaders` in `lunco-boot.js` hands it these while
the application downloads. `scripts/build_web.sh` runs this for a release build.

Python, because it drives a browser from outside the application.
"""
import functools
import http.server
import json
import sys
import tempfile
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "api"))
from test_network_browser_client import Browser, Page  # noqa: E402
from test_network_session import execute, wait_until  # noqa: E402

RECORD = """window.linkedPrograms = [];
{
    const link = WebGL2RenderingContext.prototype.linkProgram;
    WebGL2RenderingContext.prototype.linkProgram = function (program) {
        window.linkedPrograms.push(this.getAttachedShaders(program).map(
            (shader) => [this.getShaderParameter(shader, this.SHADER_TYPE), this.getShaderSource(shader)]));
        return link.call(this, program);
    };
}"""


def main() -> None:
    dist = Path(sys.argv[1]).resolve()
    scenes = json.loads((dist / "scenes.json").read_text(encoding="utf-8"))
    Page.start = json.dumps({key: scenes[key] for key in ("default", "interface") if key in scenes}).encode()
    pages = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Page, directory=str(dist)))
    # Closing the browser cuts off what it still fetches.
    pages.handle_error = lambda *_request: None
    threading.Thread(target=pages.serve_forever, daemon=True).start()
    with tempfile.TemporaryDirectory(prefix="lunco-shaders-") as work:
        browser = Browser("about:blank", Path(work) / "chrome", Path(work) / "chrome.log")
        with browser as page:
            page.call("Page.addScriptToEvaluateOnNewDocument", source=RECORD)
            page.call("Page.navigate", url=f"http://127.0.0.1:{pages.server_port}/")
            wait_until("the page to show its scene",
                       lambda: page.evaluate("!!document.querySelector('#lc-loading.hidden')"), 300, 0.5)
            ready = execute(page, "GetReadiness")
            if not ready["ready"]:
                raise RuntimeError(f"the page did not draw its scene: {ready}")
            linked = page.evaluate("window.linkedPrograms")
    pages.shutdown()
    texts: list[list] = []
    programs = []
    for program in linked:
        for shader in program:
            if shader not in texts:
                texts.append(shader)
        numbers = [texts.index(shader) for shader in program]
        if numbers not in programs:
            programs.append(numbers)
    if not programs:
        raise RuntimeError("the page linked no program")
    out = dist / "shaders.json"
    out.write_text(json.dumps({"shaders": texts, "programs": programs}), encoding="utf-8")
    print(f"{len(programs)} program(s) of {len(texts)} shader(s) → {out}")


if __name__ == "__main__":
    main()

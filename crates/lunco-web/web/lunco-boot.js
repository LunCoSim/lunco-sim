// Shared LunCoSim wasm boot loader, see crates/lunco-web/src/lib.rs.
//
// A per-app index.html is reduced to a config call:
//
//   import init, * as wasm from './lunica.js';
//   import { boot } from './lunco-boot.js';
//   boot({ init, bundleUrl: './lunica.js', wasmUrl: './lunica_bg.wasm', title: 'Lunica' });
//
// `boot` shows the loading screen, streams the wasm with its progress and runs
// `init()`. Bevy's WebReadyPlugin calls `window.__lc_app_ready()` when the
// application answers; then the `start` hook opens the first scene, and the
// screen goes away when that is done.

import { Journal } from './lunco-journal.js';

/**
 * Mount a trusted HTML fragment as a browser-side Rhai tool.
 *
 * The fragment is presentation only. A button may use `data-rhai="..."`, or
 * the fragment may contain an explicit `<script type="application/rhai"
 * data-target="..." data-event="click">...</script>`. Both forms execute
 * through the wasm `lunco_rhai` export, so the page never gains a second
 * command path or a JavaScript evaluator for engine state.
 *
 * @param {object} cfg
 * @param {string} cfg.htmlUrl       URL of an HTML fragment
 * @param {string} [cfg.cssUrl]      URL of the tool stylesheet
 * @param {Element|string} [cfg.root] mount element or selector (defaults to body)
 * @returns {Promise<{element:Element, dispose:()=>void}>}
 */
export async function mountRhaiTool({ htmlUrl, cssUrl, root = document.body } = {}) {
    if (!htmlUrl) throw new TypeError('mountRhaiTool requires htmlUrl');
    if (typeof window.lunco_rhai !== 'function') {
        throw new Error('lunco_rhai is not available; wait until the wasm app is ready');
    }

    const mount = typeof root === 'string' ? document.querySelector(root) : root;
    if (!mount) throw new Error(`Rhai tool root was not found: ${String(root)}`);

    const htmlResponse = await fetch(htmlUrl, { cache: 'no-cache' });
    if (!htmlResponse.ok) {
        throw new Error(`Unable to load Rhai tool HTML: HTTP ${htmlResponse.status}`);
    }
    const template = document.createElement('template');
    template.innerHTML = await htmlResponse.text();

    const rhaiScripts = [...template.content.querySelectorAll('script[type="application/rhai"]')];
    const scriptBindings = rhaiScripts.map((script) => {
        const selector = script.dataset.target;
        if (!selector) {
            throw new Error('application/rhai scripts require data-target');
        }
        const code = script.textContent || '';
        const event = script.dataset.event || 'click';
        script.remove();
        return { selector, code, event };
    });

    const panel = document.createElement('section');
    panel.className = 'lc-rhai-tool';
    panel.dataset.rhaiToolSource = htmlUrl;
    panel.appendChild(template.content);

    let stylesheet;
    if (cssUrl) {
        stylesheet = document.createElement('link');
        stylesheet.rel = 'stylesheet';
        stylesheet.href = cssUrl;
        stylesheet.dataset.rhaiToolSource = htmlUrl;
    }

    const listeners = [];
    const statusFor = (element) => element.closest('.lc-rhai-tool')?.querySelector('[data-rhai-status]');
    const run = async (element, code) => {
        const status = statusFor(element);
        try {
            const result = await window.lunco_rhai(code);
            if (status) status.textContent = result == null ? '' : String(result);
        } catch (error) {
            if (status) status.textContent = `Rhai error: ${String(error?.message || error)}`;
            console.error('[rhai-tool]', error);
        }
    };
    const bind = (element, event, code) => {
        const listener = () => run(element, code);
        element.addEventListener(event, listener);
        listeners.push(() => element.removeEventListener(event, listener));
    };

    for (const element of panel.querySelectorAll('[data-rhai]')) {
        bind(element, 'click', element.dataset.rhai || '');
    }
    for (const { selector, code, event } of scriptBindings) {
        const targets = panel.querySelectorAll(selector);
        if (targets.length === 0) {
            throw new Error(`Rhai tool target was not found: ${selector}`);
        }
        for (const element of targets) bind(element, event, code);
    }

    mount.appendChild(panel);
    if (stylesheet) document.head.appendChild(stylesheet);

    return {
        element: panel,
        dispose() {
            for (const remove of listeners) remove();
            panel.remove();
            stylesheet?.remove();
        },
    };
}

// Where each step ends on the progress line, in percent, and how many seconds
// the line takes to get there when the step cannot measure itself.
const STEPS = {
    download: { end: 55 },
    start: { end: 65, seconds: 8 },
    connect: { end: 70, seconds: 4 },
    scene: { end: 82, seconds: 12 },
    prepare: { end: 95 },
    draw: { end: 99, seconds: 6 },
};

// How long the last visit took from the end of the download to the scene, in
// seconds, and the time to expect on a first visit.
const OPENING_TIME = 'lc-opening-seconds';
const FIRST_OPENING_S = 20;

// When this tab last lost its graphics, in milliseconds since 1970.
const GRAPHICS_LOST = 'lc-graphics-lost';
// A second loss within this time is not answered with another start.
const GRAPHICS_REST_MS = 120_000;

/** The loading screen: one step at a time, or the reason why there is none. */
class LoadingScreen {
    /** `report(reason)` gives the details of a failure as text. */
    constructor(title, report, picture) {
        this.report = report;
        // Seconds from the end of the download to the scene, and when it ended.
        this.opening = Number(localStorage.getItem(OPENING_TIME)) || FIRST_OPENING_S;
        this.arrived = undefined;
        this.root = document.createElement('div');
        this.root.id = 'lc-loading';
        this.root.setAttribute('role', 'status');
        this.root.innerHTML =
            '<div class="screen">' +
            '<div class="title"></div>' +
            '<div class="bar"><div class="fill"></div></div>' +
            '<div class="line"><div class="phase"></div>' +
            '<div class="numbers"><span class="detail"></span><span class="time"></span></div></div>' +
            '<div class="actions"></div>' +
            '<details class="details"><summary>Details</summary><pre></pre></details>' +
            '</div>';
        const part = (name) => this.root.querySelector(`.${name}`);
        this.phase = part('phase');
        this.detail = part('detail');
        this.time = part('time');
        this.fill = part('fill');
        this.actions = part('actions');
        this.details = this.root.querySelector('pre');
        part('title').textContent = title;
        this.reached = 0;
        if (picture) this.showPicture(picture);
        document.body.appendChild(this.root);
        this.clock = setInterval(() => this.showTime(), 1000);
    }

    /** Put a picture of the scene behind the steps once it is there. */
    showPicture(url) {
        const image = new Image();
        image.className = 'picture';
        image.alt = '';
        image.addEventListener('load', () => image.classList.add('shown'));
        image.src = url;
        this.root.prepend(image);
    }

    /** The download is there: from now on the time counts down to the scene. */
    downloaded() {
        this.arrived = performance.now();
        this.step('start', 'Starting');
    }

    /** Show the time left until the scene, when it is known. */
    showTime(download) {
        if (this.failed) return;
        const left = this.arrived === undefined
            ? download + this.opening
            : this.opening - (performance.now() - this.arrived) / 1000;
        if (left > 0) this.time.textContent = formatTime(left);
        else if (this.arrived !== undefined) this.time.textContent = '';
    }

    get failed() {
        return this.root.classList.contains('error');
    }

    /**
     * Show a step. The line never goes back.
     * @param {string} name    key of STEPS
     * @param {string} text    what happens now
     * @param {string} [detail]
     * @param {number} [share] how much of the step is done, 0 to 1, when known
     */
    step(name, text, detail = '', share) {
        if (this.failed) return;
        this.phase.textContent = text;
        this.detail.textContent = detail;
        const names = Object.keys(STEPS);
        const { end, seconds = 0.3 } = STEPS[name];
        const start = STEPS[names[names.indexOf(name) - 1]]?.end ?? 0;
        const target = share === undefined ? end : start + (end - start) * Math.min(1, share);
        if (target <= this.reached) return;
        this.reached = target;
        this.fill.style.transitionDuration = `${share === undefined ? seconds : 0.3}s`;
        this.fill.style.width = `${target.toFixed(1)}%`;
    }

    /**
     * Show why the page stopped, and what the user can do.
     * @param {string} title
     * @param {string} reason
     * @param {Object<string, () => void>} [actions] button text to its action
     */
    fail(title, reason, actions = { Reload: () => location.reload() }) {
        // The first reason is the cause; the later ones follow from it.
        if (this.failed) return;
        this.root.classList.add('error');
        this.root.classList.remove('hidden');
        this.phase.textContent = title;
        this.detail.textContent = reason;
        this.time.textContent = '';
        const report = this.report(`${title}. ${reason}`);
        this.details.textContent = report;
        const button = (text, run) => {
            const element = document.createElement('button');
            element.textContent = text;
            element.addEventListener('click', () => run(element));
            return element;
        };
        this.actions.replaceChildren(
            ...Object.entries(actions).map(([text, run]) => button(text, run)),
            button('Copy details', async (copy) => {
                try {
                    await navigator.clipboard.writeText(report);
                    copy.textContent = 'Copied';
                } catch {
                    // Without the right to the clipboard, the user copies the text.
                    this.root.querySelector('details').open = true;
                    getSelection().selectAllChildren(this.details);
                }
            }),
        );
    }

    /** Cover the page again: it is about to start from the beginning. */
    restart(text, detail) {
        this.reached = 0;
        this.fill.style.width = '0';
        this.phase.textContent = text;
        this.detail.textContent = detail;
        this.root.classList.remove('hidden');
    }

    /** Leave a failure behind and show steps again. */
    resume() {
        this.root.classList.remove('error');
        this.actions.replaceChildren();
    }

    hide() {
        if (this.failed) return;
        this.root.classList.add('hidden');
        clearInterval(this.clock);
    }

    /** The scene is on the screen: the next visit takes about as long. */
    opened() {
        if (this.failed || this.arrived === undefined) return;
        const seconds = (performance.now() - this.arrived) / 1000;
        localStorage.setItem(OPENING_TIME, seconds.toFixed(1));
    }
}

const formatBytes = (bytes) => `${(bytes / 1048576).toFixed(1)} MB`;

const formatTime = (seconds) => {
    if (!Number.isFinite(seconds) || seconds <= 0) return '';
    if (seconds < 60) return `${Math.ceil(seconds)} s left`;
    return `${Math.ceil(seconds / 60)} min left`;
};

/**
 * Link the programs that the scene will draw with, while the application
 * downloads. The browser keeps them, and its graphics process works beside the
 * page; the application would wait for one after the other. A program that this
 * graphics card refuses, or that is not in the list, is linked when it is drawn.
 */
async function linkShaders(url) {
    const response = await fetch(url);
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const { shaders, programs } = await response.json();
    // The options of the application's own context, so that both use one graphics card.
    const graphics = document.createElement('canvas').getContext('webgl2', { antialias: false });
    const parallel = graphics.getExtension('KHR_parallel_shader_compile');
    // Without it, the page itself would wait for each program.
    if (!parallel) return;
    const compiled = shaders.map(([kind, text]) => {
        const shader = graphics.createShader(kind);
        graphics.shaderSource(shader, text);
        graphics.compileShader(shader);
        return shader;
    });
    let open = programs.map((parts) => {
        const program = graphics.createProgram();
        parts.forEach((part) => graphics.attachShader(program, compiled[part]));
        graphics.linkProgram(program);
        return program;
    });
    // The browser keeps a program after someone asked for its result, and
    // asking for one that is not finished would wait for it.
    while (open.length > 0) {
        await new Promise((resolve) => setTimeout(resolve, 50));
        open = open.filter((program) => !graphics.getProgramParameter(program, parallel.COMPLETION_STATUS_KHR)
            || (graphics.getProgramParameter(program, graphics.LINK_STATUS), false));
    }
    graphics.getExtension('WEBGL_lose_context')?.loseContext();
}

/**
 * Fetch the wasm and show its progress. The browser compiles the chunks as
 * they arrive.
 */
async function streamWasm(url, unpackedSize, screen) {
    screen.step('download', 'Downloading', '', 0);
    const response = await fetch(url);
    if (!response.ok) throw new Error(`HTTP ${response.status} ${response.statusText}`);
    // The browser unpacks the download before the page sees it, and tells the
    // size of the packed download in Content-Length. The share of the unpacked
    // bytes that arrived gives the progress, and with the packed size the
    // megabytes of the download itself.
    const download = parseInt(response.headers.get('Content-Length') || '0', 10);
    const packed = response.headers.has('Content-Encoding');
    const total = unpackedSize > 0 ? unpackedSize : (packed ? 0 : download);
    const packing = !packed ? 1 : (total > 0 ? download / total : 0);
    const start = performance.now();
    let received = 0;
    let shown = 0;
    const counter = new TransformStream({
        transform(chunk, controller) {
            received += chunk.byteLength;
            controller.enqueue(chunk);
            const now = performance.now();
            if (now - shown < 100) return;
            shown = now;
            const elapsed = (now - start) / 1000;
            const done = packing > 0 ? formatBytes(received * packing) : '';
            screen.step('download', 'Downloading',
                done && total > 0 ? `${done} of ${formatBytes(total * packing)}` : done,
                total > 0 ? received / total : 0);
            if (elapsed > 1 && total > 0) screen.showTime((total - received) * elapsed / received);
        },
        flush() {
            screen.downloaded();
        },
    });
    // Some servers omit `Content-Type: application/wasm`; without it
    // wasm-bindgen compiles only after the whole download.
    const headers = new Headers(response.headers);
    headers.set('Content-Type', 'application/wasm');
    return new Response(response.body.pipeThrough(counter), {
        status: response.status,
        statusText: response.statusText,
        headers,
    });
}

/**
 * @param {object} cfg
 * @param {(opts:{module_or_path:Response})=>Promise<any>} cfg.init  wasm-bindgen init
 * @param {string} cfg.bundleUrl   origin-relative URL of the bundle's JavaScript, for its threads
 * @param {string} cfg.wasmUrl     origin-relative URL of the `*_bg.wasm`
 * @param {number} [cfg.wasmSize]  unpacked wasm bytes, for the progress of a packed download
 * @param {string[]} [cfg.early] files the application asks for when it starts;
 *     the browser's cache gets them during the download of the wasm
 * @param {string} [cfg.shadersUrl] texts of the programs that the scene draws with
 * @param {string} [cfg.workerWasmUrl] wasm that the application's workers load
 *     later; the browser's cache gets it when the scene is on the screen
 * @param {string} [cfg.picture]   picture of the scene, shown while it loads
 * @param {string} [cfg.title]     name on the loading screen
 * @param {string} [cfg.build]     version, for the details of a failure
 * @param {string} [cfg.accent]    CSS colour override for --lc-accent
 * @param {(screen:LoadingScreen)=>Promise<void>} [cfg.start]  opens the first
 *     scene once the application answers; the screen stays until it returns
 */
export async function boot({ init, bundleUrl, wasmUrl, wasmSize = 0, early = [], shadersUrl, workerWasmUrl, picture, title = 'LunCoSim', build = 'unknown', accent, start } = {}) {
    if (accent) document.documentElement.style.setProperty('--lc-accent', accent);
    const journal = new Journal(build);
    // `lunco-wasm-thread` hands this mark to the threads of the page.
    window.__lc_journal_page = journal.page;
    let memory;
    const screen = new LoadingScreen(title, (reason) => journal.report(reason, canvas, memory), picture);

    // Bevy's WindowPlugin targets canvas:"#bevy" and fits it to its parent.
    const canvas = document.getElementById('bevy') ?? document.createElement('canvas');
    canvas.id = 'bevy';
    document.body.appendChild(canvas);

    // Each thread of the application imports the bundle again.
    window.__lc_bundle_url = new URL(bundleUrl, location.href).href;

    const cannotStart = (reason) => screen.fail(`${title} cannot start`, reason);
    // Called by the wasm side when it cannot start.
    window.__lc_app_failed = cannotStart;

    // A panic of the application ends as a trap of its module.
    const stopped = (error) => {
        if (!(error instanceof WebAssembly.RuntimeError)) return;
        screen.fail(`${title} stopped`, 'An error ended the program. The details say what happened.');
    };
    window.addEventListener('error', (event) => stopped(event.error));
    window.addEventListener('unhandledrejection', (event) => stopped(event.reason));

    // The browser takes the graphics away when its graphics process or the
    // driver restarts. The simulator cannot rebuild what it had on the card,
    // so the page starts again, which brings it back to the running
    // simulation of its server. Graphics that keep failing are left alone.
    const lastLoss = Number(sessionStorage.getItem(GRAPHICS_LOST) ?? -Infinity);
    canvas.addEventListener('webglcontextlost', () => {
        console.error('[boot] the browser lost the graphics context');
        if (screen.failed) return;
        journal.keep(journal.report('The browser took the graphics away', canvas, memory));
        sessionStorage.setItem(GRAPHICS_LOST, String(Date.now()));
        if (Date.now() - lastLoss < GRAPHICS_REST_MS) {
            screen.fail('The graphics stopped again',
                'The browser took the graphics away twice in a short time. Closing other tabs can help.');
            return;
        }
        screen.restart('The graphics stopped', 'Opening the scene again');
        setTimeout(() => location.reload(), 1500);
    }, { once: true });

    // Bevy's `fit_canvas_to_parent` owns the size of the canvas; a handler here
    // would fight it on every resize.

    // The browser's cache answers when the application asks for the file.
    const keepInCache = (url) => fetch(url)
        .then((response) => response.arrayBuffer())
        .catch((error) => console.warn(`[boot] ${url} is not cached`, error));

    if (shadersUrl) linkShaders(shadersUrl).catch((error) => {
        console.warn('[boot] the shaders are not linked ahead', error);
    });

    // Called by WebReadyPlugin (Rust) when the application answers.
    window.__lc_app_ready = async () => {
        try {
            await start?.(screen);
        } catch (error) {
            console.error('[boot] the first scene cannot be opened', error);
            screen.fail('The scene cannot be opened', String(error?.message || error), {
                Reload: () => location.reload(),
                'Continue without it': () => {
                    screen.resume();
                    screen.hide();
                },
            });
        }
        screen.opened();
        screen.hide();
        journal.noteGraphics(canvas);
        if (workerWasmUrl) keepInCache(workerWasmUrl);
        // From here on the wasm side fits the resolution to the frame rate.
        window.__lc_graphics = Number.isFinite(lastLoss) ? 'fragile' : 'fresh';
    };

    if (!document.createElement('canvas').getContext('webgl2')) {
        cannotStart('This browser offers no WebGL 2. Turn on hardware acceleration in its settings, or use another browser.');
        return;
    }
    early.forEach(keepInCache);
    try {
        ({ memory } = await init({ module_or_path: await streamWasm(wasmUrl, wasmSize, screen) }));
        // The screen stays until the wasm side calls __lc_app_ready().
    } catch (error) {
        console.error(error);
        const reason = String(error?.message || error);
        // The threads of the application share the memory of the page, which a
        // browser allows only to an isolated page.
        cannotStart(!window.crossOriginIsolated && reason.includes('SharedArrayBuffer')
            ? 'This page needs HTTPS (or localhost) and the headers'
                + ' Cross-Origin-Opener-Policy: same-origin and'
                + ' Cross-Origin-Embedder-Policy: require-corp.'
            : reason);
    }
}

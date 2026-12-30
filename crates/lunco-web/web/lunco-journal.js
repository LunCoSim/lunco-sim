// What the page did lately, for the details of its error screen: the messages
// that it and its threads wrote to their consoles, and figures about the
// browser, the graphics, the memory and the frame rate. Nothing leaves the page.

const KEPT_EVENTS = 200;
const CHANNEL = 'lc-journal';
// The report of the failure before the last start of this tab.
const EARLIER = 'lc-earlier-report';
const LEVELS = ['info', 'log', 'warn', 'error'];

/** The text of one console call, without its `%c` styles. */
function messageText(args) {
    if (typeof args[0] !== 'string') return args.map(String).join(' ');
    const styles = args[0].split('%c').length - 1;
    return [args[0].replaceAll('%c', ''), ...args.slice(1 + styles).map((arg) => arg?.stack ?? String(arg))]
        .join(' ').replace(/\s+/g, ' ').trim();
}

/** Pass each console message of this thread on to `receive(level, text)`. */
function listen(receive) {
    for (const level of LEVELS) {
        const write = console[level].bind(console);
        console[level] = (...args) => {
            write(...args);
            receive(level, messageText(args));
        };
    }
}

/** Send the console messages of a thread to the journal of its page. */
export function reportToPage(thread) {
    const channel = new BroadcastChannel(CHANNEL);
    listen((level, text) => channel.postMessage({ page: thread.page, level, text }));
}

const megabytes = (bytes) => `${Math.round(bytes / 1048576)} MB`;

const clock = (milliseconds) => {
    const seconds = Math.floor(milliseconds / 1000);
    return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
};

export class Journal {
    constructor(build) {
        this.build = build;
        this.events = [];
        this.frames = 0;
        this.rates = [];
        this.graphics = 'unknown';
        // Pages of one site share the channel; the mark tells them apart.
        this.page = crypto.randomUUID();
        listen((level, text) => this.add(level, text));
        new BroadcastChannel(CHANNEL).addEventListener('message', ({ data }) => {
            if (data.page === this.page) this.add(data.level, data.text);
        });
        window.addEventListener('error', (event) => this.add('error', event.error?.stack ?? event.message));
        window.addEventListener('unhandledrejection', (event) =>
            this.add('error', event.reason?.stack ?? String(event.reason)));
        document.addEventListener('visibilitychange', () => this.add('page', `the tab is ${document.visibilityState}`));
        const count = () => {
            this.frames++;
            requestAnimationFrame(count);
        };
        requestAnimationFrame(count);
        setInterval(() => {
            this.rates.push(Math.round(this.frames / 10));
            this.rates.splice(0, this.rates.length - 12);
            this.frames = 0;
        }, 10_000);
    }

    add(level, text) {
        const last = this.events.at(-1);
        if (last?.text === text && last.level === level) {
            last.times++;
            return;
        }
        this.events.push({ at: performance.now(), level, text: text.slice(0, 600), times: 1 });
        this.events.splice(0, this.events.length - KEPT_EVENTS);
    }

    /** Read the graphics card while the context of the picture still works. */
    noteGraphics(canvas) {
        const gl = canvas.getContext('webgl2');
        if (!gl || gl.isContextLost()) return;
        const info = gl.getExtension('WEBGL_debug_renderer_info');
        this.graphics = `${gl.getParameter(info ? info.UNMASKED_RENDERER_WEBGL : gl.RENDERER)}`
            + `, textures up to ${gl.getParameter(gl.MAX_TEXTURE_SIZE)}`;
    }

    /** Everything as text; `reason` is the failure it explains. */
    report(reason, canvas, memory) {
        const heap = performance.memory?.usedJSHeapSize;
        const lines = [
            `Failure: ${reason}`,
            `Version: ${this.build}`,
            `Time: ${new Date().toISOString()}, ${clock(performance.now())} after the start of the page`,
            `Browser: ${navigator.userAgent}`,
            `Processor threads: ${navigator.hardwareConcurrency ?? 'unknown'}`,
            `Graphics: ${this.graphics}`,
            `Picture: ${canvas.width} x ${canvas.height}, screen density ${window.devicePixelRatio}`,
            `Memory: program ${memory ? megabytes(memory.buffer.byteLength) : 'not started'}`
                + (heap ? `, page ${megabytes(heap)}` : '')
                + (navigator.deviceMemory ? `, computer at least ${navigator.deviceMemory} GB` : ''),
            `Frames per second, every 10 s: ${this.rates.join(', ') || 'none yet'}`,
            '',
            'Recent events:',
            ...this.events.map(({ at, level, text, times }) =>
                `${clock(at)} ${level} ${text}${times > 1 ? ` (${times} times)` : ''}`),
        ];
        const earlier = sessionStorage.getItem(EARLIER);
        if (earlier) lines.push('', '--- Before the last start of the page ---', earlier);
        return lines.join('\n');
    }

    /** Keep a report over the next start of the page. */
    keep(report) {
        try {
            sessionStorage.setItem(EARLIER, report.split('\n--- Before')[0]);
        } catch (error) {
            console.warn('[boot] the report is not kept', error);
        }
    }
}

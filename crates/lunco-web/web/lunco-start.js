// Opens the first scene of a page and shows its steps on the loading screen.

const pause = (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds));

async function request(command, params = {}) {
    const answer = await window.lunco_api(JSON.stringify({ type: 'ExecuteCommand', command, params }));
    const value = typeof answer === 'string' ? JSON.parse(answer) : answer;
    if (value?.error) throw new Error(value.error);
    return value?.data ?? {};
}

// The clock of the simulation waits for the first scene of the page.
const runWithoutStartScene = () => request('RunWithoutStartScene');

/** Wait until the user presses one of the buttons, and return its text. */
function ask(screen, title, reason, choices) {
    return new Promise((resolve) => {
        screen.fail(title, reason, Object.fromEntries(choices.map((choice) => [choice, () => {
            screen.resume();
            resolve(choice);
        }])));
    });
}

/**
 * Follow a scene until its first complete picture. A scene that the page has
 * just asked for can take a moment to begin.
 */
async function followScene(screen, admitted) {
    const asked = performance.now();
    let begun = false;
    let models = 0;
    for (;;) {
        const state = await request('GetReadiness');
        if (state.faulted) {
            await ask(screen, 'The scene has a problem', state.fault?.detail ?? '', ['Open it anyway']);
            return;
        }
        const pending = state.pending ?? [];
        const loading = pending.some((item) => item.kind === 'scene_load') || !await admitted();
        const waiting = pending.filter((item) => item.kind !== 'scene_load').length;
        begun ||= !state.ready;
        if (!loading && state.ready && !state.world_hold && (begun || performance.now() - asked > 3000)) return;
        models = Math.max(models, waiting);
        if (waiting > 0) {
            const done = models - waiting;
            screen.step('prepare', 'Preparing the models', `${done} of ${models}`, done / models);
        } else if (loading || models === 0) {
            screen.step('scene', 'Loading the scene');
        } else {
            screen.step('draw', 'Drawing the scene');
        }
        await pause(250);
    }
}

/**
 * Wait for the connection to a server. A browser gives a server four seconds
 * to answer its first packet, so a poor connection can lose an attempt.
 */
async function connected(join) {
    for (let attempt = 1; attempt <= 6; attempt++) {
        await join(attempt);
        let status;
        do {
            await pause(250);
            status = await request('NetworkStatus');
            if (status.connected) return true;
        } while (!status.last_error);
        console.warn('[start] the server did not answer', status.last_error);
        await pause(1000);
    }
    return false;
}

async function followServer(screen, join) {
    screen.step('connect', 'Connecting');
    await runWithoutStartScene();                         // the server brings the scene
    while (!await connected(join)) {
        const choice = await ask(screen, 'The server does not answer',
            'It may be restarting, or the network blocks the connection.',
            ['Try again', 'Continue without it']);
        if (choice !== 'Try again') return;
        screen.step('connect', 'Connecting');
    }
    await followScene(screen, async () => (await request('NetworkStatus')).scene_admitted);
}

/** The picture of the page's own start, unless the link opens something else. */
export function startPicture(picture) {
    const query = new URL(location.href).searchParams;
    return ['scene', 'connect', 'workspace', 'open'].some((key) => query.has(key)) ? undefined : picture ?? undefined;
}

/**
 * Join the deploy's server, or load its default scene.
 *
 * `scenes.json` is a plain file next to the wasm, written by
 * scripts/build_web.sh and editable after a deploy. A page with `connect` gets
 * its scene and files from that server; `default` is for one without. A deploy
 * without the file opens nothing. `"interface": "simple"` offers
 * a new user only the scene, until they ask for all tools. Shape:
 *   { "connect": ":5888",
 *     "digest": "the SHA-256 of a self-signed certificate; none for one of an authority",
 *     "interface": "simple",
 *     "default": "lunco://twins/moonbase/moonbase_scene.usda",
 *     "scenes": [ { "name": "Moonbase",
 *                   "path": "lunco://twins/moonbase/moonbase_scene.usda" } ] }
 */
export async function openStart(screen) {
    try {
        await openFirstScene(screen);
    } finally {
        // Without a scene, also after a failure, the empty world runs.
        await runWithoutStartScene();
    }
}

async function openFirstScene(screen) {
    // What the link asks for wins over the deploy's start, so shared links keep
    // pointing where they aim. The app itself joins ?connect=.
    const query = new URL(location.href).searchParams;
    const load = async (path) => {
        screen.step('scene', 'Loading the scene');
        await request('LoadScene', { path });
        await followScene(screen, async () => true);
    };
    const join = (address, digest = '') => followServer(screen, () => request('JoinServer', { address, digest }));
    const scene = query.get('scene');
    if (scene === 'none') return;
    if (query.has('connect')) {
        const address = query.get('connect');
        return followServer(screen, (attempt) => attempt > 1 && request('JoinServer', { address }));
    }
    if (scene) return load(scene);
    const response = await fetch('./scenes.json', { cache: 'no-cache' });
    if (!response.ok) return;                             // no config for this deploy
    const config = await response.json();
    if (config.interface === 'simple') await request('OfferSimpleInterface');
    if (config.connect) {
        // ":5888" is a port on the host that serves this page.
        return join(config.connect.startsWith(':') ? location.hostname + config.connect : config.connect, config.digest);
    }
    if (config.default) return load(config.default);
}

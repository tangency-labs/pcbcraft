#!/usr/bin/env node
// Measure the browser 3D viewer with 2, 4 and 8 STEP imports in flight (#1796).
//
// The script serves a packaged web build, starts the given Chrome through the DevTools
// protocol, opens a saved board in the real editor and reads the viewer's own probe
// (`globalThis.pcbcraftBoardProbe`, see crates/app/src/render_workspace/browser.mjs).
// It needs Node 22 or later and no packages. Process memory is read from /proc, so it is
// recorded on Linux only. docs/testing/performance-testing.md has the full procedure.
import {spawn} from 'node:child_process';
import {createHash, randomBytes} from 'node:crypto';
import {createServer} from 'node:http';
import {access, constants, lstat, mkdtemp, mkdir, open, readFile, readdir, readlink, realpath, rename, rm, stat, writeFile} from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';
import {pathToFileURL} from 'node:url';

export const SCHEMA = 'pcbcraft-step-imports/1';
const VIEWPORT = {width: 1280, height: 800};
const TYPES = {'.html': 'text/html', '.js': 'text/javascript', '.mjs': 'text/javascript', '.wasm': 'application/wasm',
    '.css': 'text/css', '.png': 'image/png', '.svg': 'image/svg+xml', '.json': 'application/json'};
// Where the editor draws its controls in a 1280 x 800 page: the Open Project card of the
// start page, the ribbon's workspace tile, how many rows below the first the workspace
// list shows 3D render, the eye of the top copper layer in the 3D Layers card, and a point
// of the 3D view to drag. `--clicks FILE` replaces any of them after a layout change; the
// run stops with a screenshot when a step has no effect.
export const CLICKS = {open: [1035, 220], workspace: [52, 110], render_row: 6, layer: [1245, 403], orbit: [640, 480]};

// Distinct STEP models each board recipe embeds (crates/app/src/performance/render3d.rs). A
// cold load must import this many and a warm load must find this many in the cache; the
// count a run observes is recorded beside it and never replaces it.
const MODELS = {'distinct-3d-v1': 12, 'populated-3d-v1': 2, 'populated-3d-small-v1': 2};

/// The number of distinct STEP models a board recipe embeds. Fails for a recipe without a
/// known count, so a run cannot check imports against what it happened to observe.
export function expectedModels(recipe) {
    if (!Object.hasOwn(MODELS, recipe)) fail(`${recipe} has no known STEP model count`);
    return MODELS[recipe];
}

const USAGE = `usage: step_imports.mjs --chrome PATH --dist DIR --board NAME=ARTIFACT.json [--board ...]
    --machine LABEL --out REPORT.json [--imports 2,4,8] [--trials 5] [--markdown FILE]
    [--screenshots DIR] [--clicks FILE.json] [--timeout-ms 120000] [--chrome-arg=ARG ...]`;

/// Read the command line. Every trial count and import limit is checked here, so a long run
/// cannot fail late on a typing mistake.
export function parseArgs(argv) {
    const options = {boards: [], imports: [2, 4, 8], trials: 5, chromeArgs: [], timeoutMs: 120000};
    for (let i = 0; i < argv.length; i++) {
        const [flag, inline] = argv[i].split(/=(.*)/s, 2);
        const value = () => inline ?? argv[++i] ?? fail(`${flag} needs a value`);
        if (flag === '--chrome') options.chrome = value();
        else if (flag === '--dist') options.dist = value();
        else if (flag === '--machine') options.machine = value();
        else if (flag === '--out') options.out = value();
        else if (flag === '--markdown') options.markdown = value();
        else if (flag === '--screenshots') options.screenshots = value();
        else if (flag === '--clicks') options.clicks = value();
        else if (flag === '--chrome-arg') options.chromeArgs.push(value());
        else if (flag === '--timeout-ms') options.timeoutMs = Number(value());
        else if (flag === '--trials') options.trials = Number(value());
        else if (flag === '--imports') options.imports = value().split(',').map(Number);
        else if (flag === '--board') {
            const [name, file] = value().split(/=(.*)/s, 2);
            if (!name || !file) fail('--board takes NAME=ARTIFACT.json');
            // The name becomes a file name in the temporary and screenshot folders and keys the
            // report entry: it must stay inside them and must not alias another board.
            if (!/^[a-z0-9][a-z0-9_-]*$/i.test(name)) fail(`${name}: board names use letters, digits, - and _`);
            if (options.boards.some(board => board.name.toLowerCase() === name.toLowerCase())) fail(`board name ${name} is given twice`);
            options.boards.push({name, file});
        } else fail(`unknown argument ${flag}`);
    }
    for (const key of ['chrome', 'dist', 'machine', 'out']) if (!options[key]?.trim()) fail(`--${key} is required`);
    if (!options.boards.length) fail('at least one --board is required');
    if (options.chromeArgs.some(arg => PROFILE_SWITCH.test(arg))) fail('--chrome-arg cannot set --user-data-dir: each run uses its own empty profile');
    if (!Number.isInteger(options.trials) || options.trials < 1 || options.trials > 50) fail('--trials must be 1 to 50');
    if (!options.imports.length || options.imports.some(n => !Number.isInteger(n) || n < 1 || n > 8)) fail('--imports takes limits from 1 to 8');
    // Node runs a timer longer than 2147483647 ms after 1 ms.
    if (!(options.timeoutMs >= 1000 && options.timeoutMs <= 2147483647)) fail('--timeout-ms must be 1000 to 2147483647');
    return options;
}

function fail(message) {
    throw new Error(message);
}

/// Nearest-rank summary of raw samples, which stay in the report beside it.
export function summarize(samples) {
    const sorted = samples.filter(Number.isFinite).sort((a, b) => a - b);
    if (!sorted.length) return null;
    const rank = q => sorted[Math.min(sorted.length - 1, Math.ceil(q * sorted.length) - 1)];
    return {n: sorted.length, min: sorted[0], median: rank(0.5), p95: rank(0.95), max: sorted.at(-1)};
}

/// The times between animation frames that fall inside one preview build.
export function frameIntervals(frames, from, to) {
    const inside = frames.filter(at => at >= from && at <= to);
    return inside.slice(1).map((at, i) => at - inside[i]);
}

/// What every configuration must agree on before its timings mean anything: the same packed
/// scene, nothing skipped at the triangle budget, no import still running, and the import
/// counts each phase expects. Returns one sentence for each violation.
export function check(trials, models) {
    const problems = [];
    const scenes = new Map();
    for (const trial of trials) {
        for (const [phase, load] of Object.entries(trial.phases)) {
            const where = `${trial.board}, limit ${trial.imports}, trial ${trial.trial}, ${phase}`;
            if (load.steps?.active !== 0) problems.push(`${where}: ${load.steps?.active} imports still running`);
            if (load.skipped) problems.push(`${where}: placements skipped at the triangle budget`);
            if (load.imports !== trial.imports) problems.push(`${where}: viewer ran with limit ${load.imports}`);
            const count = models[trial.board];
            const expected = {cold: [0, count], warm: [count, 0]}[phase] ?? [0, 0];
            if (load.steps && (load.steps.cached !== expected[0] || load.steps.started !== expected[1])) {
                problems.push(`${where}: ${load.steps.cached} cached and ${load.steps.started} imported, expected ${expected.join(' and ')}`);
            }
            if (phase === 'cold' && load.steps?.peak > trial.imports) problems.push(`${where}: peak ${load.steps.peak} exceeds the limit`);
            const key = `${trial.board} ${phase === 'layer_off' ? 'layer_off' : 'full'}`;
            const scene = `${load.scene_bytes}:${load.scene_hash}`;
            if (!scenes.has(key)) scenes.set(key, {scene, where});
            else if (scenes.get(key).scene !== scene) problems.push(`${where}: scene ${scene} differs from ${scenes.get(key).scene} (${scenes.get(key).where})`);
        }
    }
    return problems;
}

const METRICS = ['click_to_request_ms', 'packing_ms', 'first_ms', 'populated_ms', 'frame_p95_ms', 'frame_max_ms', 'peak_pss_mb', 'added_pss_mb'];

/// Group the raw trials by board, import limit and phase.
export function summary(trials) {
    const rows = [];
    const groups = Map.groupBy(trials.flatMap(trial => Object.entries(trial.phases).map(([phase, load]) => ({trial, phase, load}))),
        ({trial, phase}) => `${trial.board}|${trial.imports}|${phase}`);
    for (const [key, group] of groups) {
        const [board, imports, phase] = key.split('|');
        const row = {board, imports: Number(imports), phase, peak_imports: Math.max(...group.map(({load}) => load.steps?.peak ?? 0))};
        for (const metric of METRICS) row[metric] = summarize(group.map(({load}) => load[metric]));
        rows.push(row);
    }
    return rows;
}

const MEMORY_NOTE = 'Memory is read every 100 ms from the processes listed at each reading, so it can miss a browser process that starts and exits between two readings: the peak can be too low, and added memory (peak minus baseline) can be too low or too high.';

/// The summary as a Markdown table: median, with the range in brackets, and what the memory
/// columns can miss below it.
export function markdown(report) {
    const cell = s => s ? `${s.median.toFixed(1)} (${s.min.toFixed(1)}-${s.max.toFixed(1)})` : 'n/a';
    const lines = ['| Board | Limit | Phase | Peak imports | Request (ms) | Packing (ms) | First board (ms) | Populated (ms) | Frame p95 (ms) | Frame max (ms) | Peak PSS (MiB) | Added PSS (MiB) |',
        '| --- | ---: | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |'];
    for (const row of report.summary) {
        lines.push(`| ${row.board} | ${row.imports} | ${row.phase} | ${row.peak_imports} | ${METRICS.map(metric => cell(row[metric])).join(' | ')} |`);
    }
    return lines.join('\n') + `\n\n${MEMORY_NOTE}\n`;
}

const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const sha256 = bytes => createHash('sha256').update(bytes).digest('hex');

/// The file a request names, after links are followed. Throws for a malformed path and for
/// any file that is not inside `root` (itself a resolved real path).
async function servedFile(root, url) {
    const name = decodeURIComponent(new URL(url, 'http://localhost').pathname);
    const file = await realpath(path.join(root, name.endsWith('/') ? name + 'index.html' : name));
    if (!file.startsWith(root + path.sep)) throw new Error('outside the build');
    return file;
}

/// Serve the packaged build from memory-free disk reads on a loopback port chosen by the system.
/// Every failure, a malformed or outside path included, answers 404. A failure to listen
/// rejects. `close` drops open connections, so no client can hold back the cleanup.
export async function serve(dist, host = '127.0.0.1') {
    const root = await realpath(dist);
    const server = createServer(async (request, response) => {
        try {
            const file = await servedFile(root, request.url);
            const body = await readFile(file);
            response.writeHead(200, {'Content-Type': TYPES[path.extname(file)] ?? 'application/octet-stream', 'Cache-Control': 'max-age=3600'});
            response.end(body);
        } catch {
            response.writeHead(404).end();
        }
    });
    await new Promise((resolve, reject) => server.once('error', reject).listen(0, host, resolve));
    return {url: `http://${host}:${server.address().port}/`, close: () => new Promise(resolve => {
        server.close(resolve);
        server.closeAllConnections();
    })};
}

/// One DevTools connection with flat sessions: `send` resolves with the reply or rejects with
/// the browser's error, and `once` waits for an event of a session. A connection that does not
/// open within `timeoutMs`, or a command without a reply within it, rejects, and after the
/// connection closes every command, pending or new, rejects.
export class Devtools {
    #socket; #next = 1; #pending = new Map(); #listeners = []; #closed = false; #timeoutMs;
    static async connect(url, Socket = WebSocket, timeoutMs = 120000) {
        const devtools = new Devtools();
        devtools.#timeoutMs = timeoutMs;
        devtools.#socket = new Socket(url);
        await new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
                devtools.#socket.close();
                reject(new Error(`could not connect to Chrome in ${timeoutMs} ms`));
            }, timeoutMs);
            devtools.#socket.onopen = () => { clearTimeout(timer); resolve(); };
            devtools.#socket.onerror = () => { clearTimeout(timer); reject(new Error('could not connect to Chrome')); };
        });
        devtools.#socket.onmessage = ({data}) => {
            const message = JSON.parse(data);
            const waiting = devtools.#pending.get(message.id);
            if (waiting) {
                clearTimeout(waiting.timer);
                devtools.#pending.delete(message.id);
                if (message.error) waiting.reject(new Error(`${waiting.method}: ${message.error.message}`));
                else waiting.resolve(message.result);
            } else for (const listener of devtools.#listeners) {
                if (listener.method === message.method && listener.session === message.sessionId) listener.handle(message.params);
            }
        };
        devtools.#socket.onclose = () => {
            devtools.#closed = true;
            for (const waiting of devtools.#pending.values()) {
                clearTimeout(waiting.timer);
                waiting.reject(new Error('Chrome closed the connection'));
            }
            devtools.#pending.clear();
        };
        return devtools;
    }
    /// Send one command; rejects at once when the connection has closed, since a closed
    /// socket drops the message and no reply would ever settle it.
    send(method, params = {}, sessionId) {
        if (this.#closed) return Promise.reject(new Error(`${method}: Chrome closed the connection`));
        const id = this.#next++;
        return new Promise((resolve, reject) => {
            const timer = setTimeout(() => {
                this.#pending.delete(id);
                reject(new Error(`${method}: no reply from Chrome in ${this.#timeoutMs} ms`));
            }, this.#timeoutMs);
            this.#pending.set(id, {resolve, reject, method, timer});
            this.#socket.send(JSON.stringify({id, method, params, sessionId}));
        });
    }
    /// Resolve with the next `method` event of a session.
    once(method, session) {
        return new Promise(resolve => {
            const listener = {method, session, handle: params => {
                this.#listeners.splice(this.#listeners.indexOf(listener), 1);
                resolve(params);
            }};
            this.#listeners.push(listener);
        });
    }
    close() {
        this.#socket.close();
    }
}

const STOP_GRACE_MS = 5000;

/// Start Chrome with its own empty profile and return the DevTools address it prints, with
/// `stop`, which ends Chrome and resolves once it has exited, even if it already had. A Chrome
/// that ignores SIGTERM for `STOP_GRACE_MS` gets SIGKILL; if it still runs after another
/// grace period, `stop` says so and returns, so the cleanup goes on. When
/// Chrome exits or stays silent for `timeoutMs` before it prints the address, it is stopped
/// and the promise rejects.
/// `signal` aborts the launch and stops Chrome at any time.
export async function launch(chrome, extra, profile, timeoutMs = 30000, signal = undefined) {
    const args = ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--no-default-browser-check',
        `--window-size=${VIEWPORT.width},${VIEWPORT.height}`, '--force-device-scale-factor=1', ...extra];
    const child = spawn(chrome, args, {stdio: ['ignore', 'ignore', 'pipe'], signal});
    // Made at spawn, so a later wait cannot miss an exit that has already happened. An error
    // ends the wait only when no process was started (an abort still waits for the exit).
    const exited = new Promise(resolve => {
        child.once('exit', resolve);
        child.once('error', () => { if (child.pid === undefined) resolve(); });
    });
    const within = ms => new Promise(resolve => {
        const timer = setTimeout(resolve, ms, false);
        exited.then(() => { clearTimeout(timer); resolve(true); });
    });
    const stop = async () => {
        if (child.exitCode === null && child.signalCode === null) child.kill();
        if (await within(STOP_GRACE_MS)) return;
        child.kill('SIGKILL');
        if (await within(STOP_GRACE_MS)) return;
        console.error(`Chrome (process ${child.pid}) did not exit after SIGKILL; stop it by hand.`);
        // Let the run exit without it.
        child.stderr.destroy();
        child.unref();
    };
    let timer;
    try {
        const address = await new Promise((resolve, reject) => {
            let log = '';
            timer = setTimeout(() => reject(new Error(`Chrome did not start: ${log.slice(-400)}`)), timeoutMs);
            child.stderr.on('data', chunk => {
                log += chunk;
                // A chunk can end inside the address: wait for the end of its line.
                const found = log.match(/DevTools listening on (ws:\/\/\S+)\s/);
                if (found) resolve(found[1]);
            });
            // A crash has no exit code: name the signal instead.
            child.once('exit', (code, signal) => reject(new Error(`Chrome exited with ${code ?? signal}: ${log.slice(-400)}`)));
            child.once('error', error => reject(new Error(`Chrome did not start: ${error.message}`)));
        });
        return {child, address, args, stop};
    } catch (error) {
        await stop();
        throw error;
    } finally {
        clearTimeout(timer);
    }
}

/// Sum the proportional resident memory of Chrome and every process below it, in MiB.
/// Returns null where /proc is unavailable, and when a process that is not confirmed gone or
/// exited gives no figure: a total without it would look like a measurement.
export async function treePssMb(root, proc = '/proc') {
    // The two errors a read gives for a process that has exited. Any other error is unknown.
    const gone = error => {
        if (error.code === 'ENOENT' || error.code === 'ESRCH') return null;
        throw error;
    };
    try {
        const parents = new Map();
        for (const entry of await readdir(proc)) {
            if (!/^\d+$/.test(entry)) continue;
            // Only a process that has exited may be left out: any other may belong to the tree.
            const stat = await readFile(`${proc}/${entry}/stat`, 'utf8').catch(gone);
            if (stat) parents.set(Number(entry), Number(stat.slice(stat.lastIndexOf(')') + 2).split(' ')[1]));
        }
        const tree = [root];
        for (const pid of tree) for (const [child, parent] of parents) if (parent === pid) tree.push(child);
        let kb = 0;
        for (const pid of tree) {
            const rollup = await readFile(`${proc}/${pid}/smaps_rollup`, 'utf8').catch(gone);
            const pss = rollup?.match(/^Pss:\s+(\d+) kB/m)?.[1];
            if (pss !== undefined) {
                kb += Number(pss);
                continue;
            }
            // No figure: the process adds nothing only when it is confirmed gone (no entry any
            // more) or exited (state Z or X). One that is still there has memory we did not read.
            const stat = await readFile(`${proc}/${pid}/stat`, 'utf8').catch(gone);
            if (stat && !/^[ZX]/.test(stat.slice(stat.lastIndexOf(')') + 2))) throw new Error('unread process');
        }
        return kb / 1024;
    } catch {
        return null;
    }
}

// Installed before the page's own scripts. Reading `imports` is how the viewer starts a
// build, so the getter records when each request begins.
export const PAGE_PROBE = limit => `(() => {
    const state = globalThis.__stepImports = {requests: [], reports: [], failures: [], frames: []};
    globalThis.pcbcraftBoardProbe = {
        get imports() { state.requests.push(performance.now()); return ${limit}; },
        report(report) { state.reports.push({...report, at: performance.now()}); },
        failed(reason) { state.failures.push(String(reason)); },
    };
    const frame = at => { state.frames.push(at); if (state.frames.length > 100000) state.frames.shift(); requestAnimationFrame(frame); };
    requestAnimationFrame(frame);
})();`;

// True once the viewer's mesh cache holds at least `count` committed entries. Opening the
// database never creates it: an upgrade is aborted, so the viewer still sets it up itself.
export const CACHED_AT_LEAST = count => `new Promise(resolve => {
    const request = indexedDB.open('pcbcraft-step-10um-v1');
    request.onupgradeneeded = () => request.transaction.abort();
    request.onerror = request.onblocked = () => resolve(false);
    request.onsuccess = () => {
        const db = request.result;
        const counted = db.transaction('sizes').objectStore('sizes').count();
        counted.onsuccess = () => { db.close(); resolve(counted.result >= ${count}); };
        counted.onerror = () => { db.close(); resolve(false); };
    };
})`;

/// One page of the editor in its own browser context, driven with real input events.
export class Editor {
    constructor(devtools, session, options, clicks) {
        Object.assign(this, {devtools, session, options, clicks, memory: treePssMb});
    }
    send(method, params) {
        return this.devtools.send(method, params, this.session);
    }
    async evaluate(expression) {
        const {result, exceptionDetails} = await this.send('Runtime.evaluate', {expression, returnByValue: true, awaitPromise: true});
        if (exceptionDetails) throw new Error(`page script failed: ${exceptionDetails.text}`);
        return result.value;
    }
    /// Poll the page until `expression` is truthy, or stop the run with `what`.
    async until(expression, what, timeout = this.options.timeoutMs) {
        const deadline = Date.now() + timeout;
        for (;;) {
            const value = await this.evaluate(expression);
            if (value) return value;
            if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
            await sleep(25);
        }
    }
    async mouse(type, [x, y], buttons = 0) {
        await this.send('Input.dispatchMouseEvent', {type, x, y, button: buttons || type !== 'mouseMoved' ? 'left' : 'none', buttons, clickCount: type === 'mouseMoved' ? 0 : 1});
    }
    /// Click with a pause after each event: the editor reads input once per frame, and a
    /// press that arrives with the move can be taken for a hover.
    async click(point) {
        await this.mouse('mouseMoved', [point[0] - 20, point[1]]);
        await sleep(150);
        await this.mouse('mouseMoved', point);
        await sleep(150);
        await this.mouse('mousePressed', point, 1);
        await sleep(150);
        await this.mouse('mouseReleased', point);
    }
    /// Click `point` until `done` reports its effect, at most five times: a busy editor can
    /// miss a click. Stops the run with `what` when no click has an effect.
    async clickUntil(point, done, what) {
        for (let attempt = 0; attempt < 5; attempt++) {
            await this.click(point);
            for (const deadline = Date.now() + 4000; Date.now() < deadline; await sleep(25)) {
                if (await done()) return;
            }
        }
        throw new Error(`${what}; check --clicks`);
    }
    /// Click the top copper layer's eye until the viewer asks for a new board. Returns null:
    /// there is no key press to time the request from.
    async toggleLayer() {
        const before = await this.evaluate('__stepImports.requests.length');
        await this.clickUntil(this.clicks.layer, async () => await this.evaluate('__stepImports.requests.length') > before, 'the layer did not change');
        return null;
    }
    async key(key, code, virtual, modifiers = 0) {
        const event = {key, code, windowsVirtualKeyCode: virtual, nativeVirtualKeyCode: virtual, modifiers};
        await this.send('Input.dispatchKeyEvent', {type: 'rawKeyDown', ...event});
        await this.send('Input.dispatchKeyEvent', {type: 'keyUp', ...event});
    }
    async load(url, limit) {
        await this.send('Page.addScriptToEvaluateOnNewDocument', {source: PAGE_PROBE(limit)});
        await this.send('Page.navigate', {url});
        await this.until(`document.readyState === 'complete' && !document.getElementById('pcbcraft_loading')`, 'the editor to start');
        await sleep(500);
    }
    /// The pixels around the workspace tile, which the start page draws differently.
    async tile() {
        const [x, y] = this.clicks.workspace;
        const clip = {x: x - 40, y: y - 60, width: 80, height: 100, scale: 1};
        return (await this.send('Page.captureScreenshot', {format: 'png', clip})).data;
    }
    /// Choose the board on the start page's Open Project card: the page's file input is
    /// answered with `file`. Returns once the editor shows the project and has settled.
    async open(file) {
        const start = await this.tile();
        let chooser;
        this.devtools.once('Page.fileChooserOpened', this.session).then(opened => { chooser = opened; });
        await this.clickUntil(this.clicks.open, () => chooser, 'the Open Project card did not show a file chooser');
        await this.send('DOM.setFileInputFiles', {files: [file], backendNodeId: chooser.backendNodeId});
        const deadline = Date.now() + this.options.timeoutMs;
        for (let last = start, same = 0; same < 3;) {
            if (Date.now() > deadline) throw new Error('the project did not open');
            await sleep(250);
            const now = await this.tile();
            same = now !== start && now === last ? same + 1 : 0;
            last = now;
        }
    }
    /// Choose 3D render in the workspace list with the keyboard, again if the list did not
    /// open. Returns the page time of the key press that starts the pane, once the viewer has
    /// asked its worker for the board.
    async render() {
        const before = await this.evaluate('__stepImports.requests.length');
        for (let attempt = 0; attempt < 5; attempt++) {
            await sleep(1000);
            await this.click(this.clicks.workspace);
            await sleep(600);
            for (let row = 0; row < this.clicks.render_row; row++) {
                await this.key('ArrowDown', 'ArrowDown', 40);
                await sleep(80);
            }
            const pressed = await this.evaluate('performance.now()');
            await this.key('Enter', 'Enter', 13);
            for (const deadline = Date.now() + 5000; Date.now() < deadline; await sleep(25)) {
                if (await this.evaluate('__stepImports.requests.length') > before) return pressed;
            }
            await this.key('Escape', 'Escape', 27);
        }
        throw new Error('the 3D render pane did not start; check --clicks');
    }
    /// Sample process memory from before `action` (the step that makes the viewer ask for a
    /// board; it returns the page time to measure the request from, or null) until report
    /// number `index` arrives, dragging the view in circles meanwhile when `orbit` is set.
    /// The baseline is the lowest sample taken up to the page's request for the board (both
    /// clocks are wall time): memory from the previous step can still be freed while the
    /// action runs. With no reading up to the request it stays null. The sampler stops on every
    /// path. Returns the report with frame and memory figures.
    async build(index, chromePid, action, {orbit = false} = {}) {
        const now = () => performance.timeOrigin + performance.now();
        // A sample is stamped when its read ends: a read still running at the request can
        // already see memory the build allocated or freed.
        const sample = async () => {
            const pss = await this.memory(chromePid);
            return {at: now(), pss};
        };
        const samples = [await sample()];
        let sampling = true, pressed = null;
        const sampler = (async () => {
            while (sampling) {
                samples.push(await sample());
                await sleep(100);
            }
        })();
        let clicked;
        try {
            clicked = await action();
            const deadline = Date.now() + this.options.timeoutMs;
            if (orbit) {
                const [x, y] = this.clicks.orbit;
                pressed = [x, y];
                await this.mouse('mousePressed', pressed, 1);
            }
            for (let step = 0; ; step++) {
                // The viewer can keep a bare board and give up on the populated one: no report follows.
                const state = await this.evaluate(`__stepImports.failures[0] ?? __stepImports.reports.length > ${index}`);
                if (state === true) break;
                if (typeof state === 'string') throw new Error(`the viewer stopped the preview: ${state}`);
                if (Date.now() > deadline) throw new Error('timed out waiting for the populated board');
                if (pressed) await this.mouse('mouseMoved', [pressed[0] + 120 * Math.sin(step / 10), pressed[1] + 40 * Math.cos(step / 10)], 1);
                await sleep(16);
            }
        } finally {
            sampling = false;
            try {
                if (pressed) await this.mouse('mouseReleased', pressed);
            } finally {
                await sampler;
            }
        }
        const state = await this.evaluate(`({report: __stepImports.reports[${index}], request: __stepImports.requests[${index}],
            request_epoch: performance.timeOrigin + __stepImports.requests[${index}],
            report_epoch: performance.timeOrigin + __stepImports.reports[${index}].at, frames: __stepImports.frames})`);
        const {report, request} = state;
        const known = samples.filter(sample => sample.pss !== null);
        const before = samples.filter((sample, i) => (i === 0 || sample.at <= state.request_epoch) && sample.pss !== null).map(sample => sample.pss);
        const baseline = before.length ? Math.min(...before) : null;
        // The driver learns of the report a little late: readings that ended after it are not the build's.
        const during = known.filter(sample => sample.at <= state.report_epoch).map(sample => sample.pss);
        const peak = during.length ? Math.max(...during) : null;
        const frames = summarize(frameIntervals(state.frames, request, report.at));
        return {...report, at: undefined, click_to_request_ms: clicked == null ? null : request - clicked, orbit,
            frames: frames?.n ?? 0, frame_p95_ms: frames?.p95 ?? null, frame_max_ms: frames?.max ?? null,
            baseline_pss_mb: baseline, peak_pss_mb: peak, added_pss_mb: peak === null || baseline === null ? null : peak - baseline,
            pss_samples: samples.length, unknown_pss_samples: samples.length - known.length};
    }
}

/// The file names of the pictures a run can write: three for the first trial of each board
/// and limit, and one for each trial that fails.
const picture = (board, limit, name) => `${board}-limit${limit}-${name}.png`;
const pictures = options => options.boards.flatMap(board => (options.imports ?? []).flatMap(limit => [
    ...['cold', 'layer-off', 'warm'].map(name => picture(board.name, limit, name)),
    ...Array.from({length: options.trials ?? 0}, (_, index) => picture(`failed-${board.name}`, limit, `trial${index + 1}`))]));

/// Chrome's switch for the profile folder, in every spelling it reads.
const PROFILE_SWITCH = /^--?user-data-dir(=|$)/i;

/// The Chrome arguments a report shows: all but the run's own profile folder.
export const recorded = args => args.filter(arg => !PROFILE_SWITCH.test(arg));

/// Run `work`, then `cleanup`. A cleanup that fails is the error only when the work
/// succeeded: after failed work it is printed as `what`, and the work's own error stays.
export async function cleaned(work, cleanup, what) {
    let result;
    try {
        result = await work();
    } catch (error) {
        await cleanup().catch(missed => console.error(`${what}: ${missed?.message ?? missed}`));
        throw error;
    }
    await cleanup();
    return result;
}

/// Run one trial in a new browser context: a cold load with an empty mesh cache, the top
/// copper layer switched off and on again, then a reload that finds the cached meshes.
export async function trial(devtools, browser, options, clicks, base, board, limit, number) {
    const {browserContextId} = await devtools.send('Target.createBrowserContext');
    return cleaned(async () => {
        const {targetId} = await devtools.send('Target.createTarget', {url: 'about:blank', browserContextId});
        const {sessionId} = await devtools.send('Target.attachToTarget', {targetId, flatten: true});
        const editor = new Editor(devtools, sessionId, options, clicks);
        for (const domain of ['Page', 'Runtime', 'DOM']) await editor.send(`${domain}.enable`);
        await editor.send('Emulation.setDeviceMetricsOverride', {...VIEWPORT, deviceScaleFactor: 1, mobile: false});
        await editor.send('Page.setInterceptFileChooserDialog', {enabled: true});
        const phases = {};
        const pid = browser.child.pid;
        const shot = async name => {
            if (!options.screenshots || number !== 1) return;
            const {data} = await editor.send('Page.captureScreenshot', {format: 'png'});
            await publish(path.join(options.screenshots, picture(board.name, limit, name)), Buffer.from(data, 'base64'));
        };
        try {
            await editor.load(base, limit);
            await editor.open(board.pc);
            phases.cold = await editor.build(0, pid, () => editor.render(), {orbit: true});
            await sleep(500);
            await shot('cold');
            phases.layer_off = await editor.build(1, pid, () => editor.toggleLayer());
            await sleep(500);
            await shot('layer-off');
            phases.layer_on = await editor.build(2, pid, () => editor.toggleLayer());
            // A finished preview does not wait for its cache writes: the reload must find
            // every model committed, or the warm phase would measure imports.
            await editor.until(CACHED_AT_LEAST(board.models), 'the mesh cache to hold every model');
            await editor.send('Page.reload');
            await editor.until(`document.readyState === 'complete' && globalThis.__stepImports?.reports.length === 0 && !document.getElementById('pcbcraft_loading')`,
                'the editor to restart');
            await sleep(500);
            await editor.open(board.pc);
            phases.warm = await editor.build(0, pid, () => editor.render(), {orbit: true});
            await sleep(500);
            await shot('warm');
        } catch (error) {
            // The picture is a help for the reader. Its own failure must not replace the cause.
            if (options.screenshots) {
                try {
                    const {data} = await editor.send('Page.captureScreenshot', {format: 'png'});
                    await publish(path.join(options.screenshots, picture(`failed-${board.name}`, limit, `trial${number}`)), Buffer.from(data, 'base64'));
                } catch (missed) {
                    console.error(`The failure picture was not saved: ${missed?.message ?? missed}`);
                }
            }
            throw error;
        }
        const page = await editor.evaluate(`(() => {
            const gl = document.createElement('canvas').getContext('webgl2');
            const info = gl?.getExtension('WEBGL_debug_renderer_info');
            return {threads: navigator.hardwareConcurrency, memory_gb: navigator.deviceMemory ?? null, webgpu: 'gpu' in navigator,
                renderer: info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : null};
        })()`);
        return {board: board.name, imports: limit, trial: number, load_average: os.loadavg()[0], page, phases};
    }, () => devtools.send('Target.disposeBrowserContext', {browserContextId}), 'The browser context was not removed');
}

/// Write each artifact's embedded project as the `.pc` archive the editor opens, and take
/// the model count each board must import from its recipe.
export async function boards(options, scratch) {
    const result = [];
    for (const {name, file} of options.boards) {
        const text = await readFile(file, 'utf8');
        const artifact = JSON.parse(text);
        if (artifact.schema !== 'pcbcraft-performance-fixture/1' || !Array.isArray(artifact.project)) fail(`${file} is not a performance fixture`);
        const models = expectedModels(artifact.recipe);
        const pc = path.join(scratch, `${name}.pc`);
        await writeFile(pc, Buffer.from(artifact.project));
        result.push({name, pc, models, recipe: artifact.recipe, generator_revision: artifact.generator_revision, artifact_sha256: sha256(text), project_sha256: artifact.project_sha256});
    }
    return result;
}

/// The permission bits for a report that replaces `earlier` (its lstat, or null): the owner's
/// read and write bits, less any of the two an earlier regular file had taken away. Group
/// and other access is never passed on. The earlier bits are read once, before staging: a
/// change of mode made while the report is written is not synchronized with it.
export function replacementMode(earlier) {
    return earlier?.isFile() ? earlier.mode & 0o600 : 0o600;
}

/// Where the file system puts `file`: links are followed as each name is reached, and `..`
/// leaves the folder a link led to, not the folder the link is in. Names that do not exist yet
/// are kept as written. With `entry`, the last name is not followed: it is the directory entry
/// a report replaces. Anything that cannot be examined rejects.
async function place(file, entry = false) {
    const absolute = path.isAbsolute(file) ? file : `${process.cwd()}${path.sep}${file}`;
    const names = absolute.slice(path.parse(absolute).root.length).split(path.sep === '/' ? '/' : /[\\/]/);
    const last = entry ? names.pop() : null;
    if (entry && (!last || last === '.' || last === '..')) fail(`${file} does not name a file`);
    let at = path.parse(absolute).root;
    for (const name of names) {
        if (!name || name === '.') continue;
        if (name === '..') {
            // The file system allows `..` only from a folder that exists.
            if (!(await stat(at)).isDirectory()) throw Object.assign(new Error(`ENOTDIR: not a directory, ${at}`), {code: 'ENOTDIR'});
            at = path.dirname(at);
            continue;
        }
        const next = path.join(at, name);
        const real = await realpath(next).catch(error => {
            if (error.code !== 'ENOENT') throw error;
            return null;
        });
        // Nothing there is fine. A link to nothing is not: what is made through it lands elsewhere.
        if (!real && await lstat(next).then(() => true, error => {
            if (error.code !== 'ENOENT') throw error;
            return false;
        })) fail(`${next} is a link to nothing`);
        at = real ?? next;
    }
    if (!entry) return at;
    // The entry may be missing. Its folder must be one where an entry can be examined.
    await lstat(path.join(at, last)).catch(error => {
        if (error.code !== 'ENOENT') throw error;
    });
    return path.join(at, last);
}

/// Every entry the file system reads to reach `file`, which `place` accepted: each link on
/// the way, a link at a folder's name included, and the place they lead to. An output at any
/// of them changes what `file` names on the next run.
async function reached(file) {
    const absolute = path.isAbsolute(file) ? file : `${process.cwd()}${path.sep}${file}`;
    const split = text => text.slice(path.parse(text).root.length).split(path.sep === '/' ? '/' : /[\\/]/);
    const entries = [], pending = split(absolute);
    let at = path.parse(absolute).root;
    while (pending.length) {
        const name = pending.shift();
        if (!name || name === '.') continue;
        if (name === '..') {
            at = path.dirname(at);
            continue;
        }
        const next = path.join(at, name);
        const target = await readlink(next).catch(error => {
            if (error.code !== 'EINVAL' && error.code !== 'ENOENT') throw error;
            return null;
        });
        if (target === null) {
            at = next;
            continue;
        }
        // `place` followed these links to an end, so they do not loop.
        entries.push(next);
        if (path.isAbsolute(target)) at = path.parse(target).root;
        pending.unshift(...split(target));
    }
    return [...entries, at];
}

/// The program a bare `name` starts: the first file of that name that can be run in the
/// folders of `lookup`, as the system looks it up. An empty folder name, or an empty
/// `lookup`, is the current folder; no `lookup` at all is the system's default folders.
/// shortcut: no Windows extension list, add it when the benchmark runs there.
async function onPath(name, lookup) {
    // Node starts a program with this default when the environment has no PATH.
    for (const folder of (lookup ?? '/usr/bin:/bin').split(path.delimiter)) {
        // Not joined: that would apply `..` before the file system follows a link.
        const file = `${folder || '.'}${path.sep}${name}`;
        if (await access(file, constants.X_OK).then(() => stat(file)).then(info => info.isFile(), () => false)) return file;
    }
    fail(`--chrome ${name} is not on PATH`);
}

/// What makes two names one entry: the name without its letter case and Unicode form, which
/// some file systems ignore, and the entry on disk when there is one (a hard link is one too).
/// shortcut: names that differ only in case are refused on every file system, upgrade when a
/// run needs two such names on a case-sensitive one.
async function entry(file) {
    const info = await lstat(file, {bigint: true}).catch(error => {
        if (error.code !== 'ENOENT') throw error;
        return null;
    });
    return {name: file.normalize('NFC').toLowerCase(), disk: info && `${info.dev}:${info.ino}`};
}
const same = (a, b) => a.name === b.name || (a.disk !== null && a.disk === b.disk);

/// The options with every path replaced by the place the file system will use, so what is
/// checked here is what the run reads and writes. Refused: a fixture or an output inside the
/// served folder, which the loopback server gives to any local client whatever the file's
/// permissions; the two reports at one place; a report or a picture at the place of an
/// input (a fixture, the `--clicks` file, the browser, the two folders), which is the name it is given by,
/// each link on the way and the file they lead to; a report at the place of a picture; and
/// any path that cannot be examined. Two names are one place as `entry` defines it. A report and a picture
/// are checked as the entry they replace, the screenshot folder as what its path leads to.
export async function locate(options, env = process.env) {
    const dist = await realpath(options.dist);
    const inside = file => file === dist || file.startsWith(dist + path.sep);
    const refuse = (flag, given, file) => {
        if (inside(file)) fail(`${flag} ${given} is inside --dist, which the benchmark serves to local clients`);
        return file;
    };
    // A refusal names the option. A file system error keeps its code.
    const placed = (flag, file, entry) => place(file, entry).catch(error => {
        if (error.code) throw error;
        fail(`${flag}: ${error.message}`);
    });
    // The names must survive too: they are what the next run with these arguments reads.
    const inputs = [];
    const reserve = async (flag, given, what) => {
        await placed(flag, given);
        for (const file of await reached(given)) inputs.push({...await entry(file), given: `${flag} ${given}`, what});
    };
    const boards = [];
    for (const board of options.boards) {
        boards.push({...board, file: refuse('--board', board.file, await placed('--board', board.file))});
        refuse('--board', board.file, await placed('--board', board.file, true));
        await reserve('--board', board.file, 'a --board artifact');
    }
    if (options.clicks) await reserve('--clicks', options.clicks, 'the --clicks file');
    // A bare name is looked up once, here: the program that is reserved is the one that starts.
    const chrome = options.chrome && !(path.sep === '/' ? options.chrome.includes('/') : /[\\/]/.test(options.chrome)) ? await onPath(options.chrome, env.PATH) : options.chrome;
    if (chrome) await reserve('--chrome', chrome, 'the --chrome program');
    // A report at a link that stands for a folder leaves a file where the next run needs the folder.
    await reserve('--dist', options.dist, 'the --dist folder');
    if (options.screenshots) await reserve('--screenshots', options.screenshots, 'the --screenshots folder');
    const located = {...options, dist, boards, chrome, out: refuse('--out', options.out, await placed('--out', options.out, true))};
    if (options.markdown) located.markdown = refuse('--markdown', options.markdown, await placed('--markdown', options.markdown, true));
    if (options.screenshots) located.screenshots = refuse('--screenshots', options.screenshots, await placed('--screenshots', options.screenshots));
    const reports = {};
    for (const flag of ['out', 'markdown']) if (located[flag]) reports[flag] = await entry(located[flag]);
    if (reports.markdown && same(reports.out, reports.markdown)) fail('--out and --markdown name the same file');
    const written = [];
    if (located.screenshots) for (const name of pictures(options)) written.push(await entry(path.join(located.screenshots, name)));
    for (const [flag, report] of Object.entries(reports)) {
        const input = inputs.find(input => same(input, report));
        if (input) fail(`--${flag} ${options[flag]} is also ${input.what}`);
        if (written.some(picture => same(picture, report))) fail(`--${flag} ${options[flag]} is also a picture this run writes`);
    }
    for (const input of inputs) {
        if (written.some(picture => same(picture, input))) fail(`${input.given} is also a picture this run writes`);
    }
    return located;
}

/// Put `text` (or bytes) at `file` in one step, so a run that is stopped while it writes leaves the
/// earlier file or the whole new one. The text is staged beside `file`, on the same file
/// system, in a file this call creates itself and only its owner can read: a file or link
/// already at a staging name is never written through or removed. The permissions never
/// become wider than `replacementMode` allows. A destination that cannot be examined, and
/// any later failure, rejects; a failure after staging removes the staged file. A run that
/// is stopped in between leaves its staged file. No call removes a staged file it did not
/// create: its name and age cannot show that its writer has stopped.
/// `name` gives the staging names (for tests).
export async function publish(file, text, name = () => randomBytes(8).toString('hex')) {
    const earlier = await lstat(file).catch(error => {
        if (error.code !== 'ENOENT') throw error;
        return null;
    });
    let partial, staged;
    for (let attempt = 1; !staged; attempt++) {
        partial = `${file}.${name()}.partial`;
        staged = await open(partial, 'wx', 0o600).catch(error => {
            if (error.code !== 'EEXIST' || attempt === 5) throw error;
        });
    }
    try {
        try {
            await staged.writeFile(text);
            await staged.chmod(replacementMode(earlier));
        } finally {
            await staged.close();
        }
        await rename(partial, file);
    } catch (error) {
        await rm(partial, {force: true});
        throw error;
    }
}

async function main() {
    let options;
    try {
        options = parseArgs(process.argv.slice(2));
    } catch (error) {
        console.error(`${error.message}\n${USAGE}`);
        process.exitCode = 2;
        return;
    }
    const clicks = {...CLICKS, ...(options.clicks ? JSON.parse(await readFile(options.clicks, 'utf8')) : {})};
    const scratch = await mkdtemp(path.join(os.tmpdir(), 'pcbcraft-step-imports-'));
    const trials = [];
    let fixtures, server, browser, launching, devtools, version, failure;
    // A signal stops Chrome, even while it starts, removes the temporary folder and ends the
    // command without a report.
    const abort = new AbortController();
    const interrupt = async signal => {
        abort.abort();
        await launching?.then(started => started.stop(), () => {});
        await rm(scratch, {recursive: true, force: true, maxRetries: 5});
        console.error(`RUN STOPPED: ${signal}`);
        process.exit(128 + os.constants.signals[signal]);
    };
    process.once('SIGINT', interrupt);
    process.once('SIGTERM', interrupt);
    // A failure while setting up stops the command (exit 2) after the cleanup below; a
    // failure during the trials is recorded in the report.
    try {
        options = await locate(options);
        // The pictures show the board: a folder made here is for its owner only.
        if (options.screenshots) await mkdir(options.screenshots, {recursive: true, mode: 0o700});
        fixtures = await boards(options, scratch);
        server = await serve(options.dist);
        launching = launch(options.chrome, options.chromeArgs, path.join(scratch, 'profile'), options.timeoutMs, abort.signal);
        browser = await launching;
        try {
            devtools = await Devtools.connect(browser.address, WebSocket, options.timeoutMs);
            version = await devtools.send('Browser.getVersion');
            // Interleave the limits inside each repetition so drift in a shared machine's load
            // spreads over every configuration.
            for (const board of fixtures) {
                for (let number = 1; number <= options.trials; number++) {
                    for (const limit of options.imports) {
                        console.error(`${board.name}: limit ${limit}, trial ${number} of ${options.trials}`);
                        trials.push(await trial(devtools, browser, options, clicks, server.url, board, limit, number));
                    }
                }
            }
        } catch (error) {
            failure = String(error?.message ?? error);
        }
    } finally {
        devtools?.close();
        // Chrome still writes its profile while it stops: wait for it before removing the folder.
        await browser?.stop();
        await server?.close();
        await rm(scratch, {recursive: true, force: true, maxRetries: 5});
        process.off('SIGINT', interrupt);
        process.off('SIGTERM', interrupt);
    }
    const build = {};
    for (const name of (await readdir(options.dist)).filter(name => /\.(wasm|js)$/.test(name)).sort()) {
        build[name] = sha256(await readFile(path.join(options.dist, name)));
    }
    const models = Object.fromEntries(fixtures.map(board => [board.name, board.models]));
    const report = {
        schema: SCHEMA,
        machine: options.machine,
        host: {cpu: os.cpus()[0]?.model, threads: os.cpus().length, memory_gb: Math.round(os.totalmem() / 2 ** 30), os: `${os.type()} ${os.release()} ${os.arch()}`, node: process.version},
        chrome: {product: version?.product, revision: version?.revision, user_agent: version?.userAgent, arguments: recorded(browser.args)},
        viewport: VIEWPORT,
        build,
        boards: fixtures.map(({pc, ...board}) => ({...board,
            observed_models: trials.find(t => t.board === board.name)?.phases.cold?.steps?.started ?? null})),
        requested: {imports: options.imports, trials: options.trials},
        failure: failure ?? null,
        problems: check(trials, models),
        summary: summary(trials),
        trials,
    };
    await publish(options.out, JSON.stringify(report, null, 1) + '\n');
    if (options.markdown) await publish(options.markdown, markdown(report));
    process.stdout.write(markdown(report));
    for (const problem of report.problems) console.error(`FAILED CHECK: ${problem}`);
    if (failure) console.error(`RUN STOPPED: ${failure}`);
    process.exitCode = failure || report.problems.length ? 1 : 0;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
    main().catch(error => {
        console.error(error.message);
        process.exitCode = 2;
    });
}

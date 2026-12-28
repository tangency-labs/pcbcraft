// The browser run itself needs Chrome and a packaged build. These tests cover what the
// benchmark concludes from its samples, so a wrong report cannot look like a clean one.
import assert from 'node:assert/strict';
import {spawn} from 'node:child_process';
import {chmod, link, mkdir, mkdtemp, readdir, readFile, readlink, realpath, rm, stat, symlink, utimes, writeFile} from 'node:fs/promises';
import {connect, createServer} from 'node:net';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import vm from 'node:vm';
import {fileURLToPath} from 'node:url';
import {CLICKS, Devtools, Editor, PAGE_PROBE, boards, check, cleaned, expectedModels, frameIntervals, launch, locate, markdown, parseArgs, publish, recorded, replacementMode, serve, summarize, summary, treePssMb, trial as runTrial}
    from '../tools/performance/step_imports.mjs';

const SCRIPT = fileURLToPath(new URL('../tools/performance/step_imports.mjs', import.meta.url));
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const scratch = async t => {
    const top = await mkdtemp(path.join(os.tmpdir(), 'step-imports-test-'));
    t.after(() => rm(top, {recursive: true, force: true}));
    return top;
};
const fixture = (top, recipe = 'distinct-3d-v1') => {
    const file = path.join(top, `${recipe}.json`);
    return writeFile(file, JSON.stringify({schema: 'pcbcraft-performance-fixture/1', recipe, project: [1, 2]})).then(() => file);
};

const load = (imports, extra = {}) => ({imports, populated_ms: 100, first_ms: 10, packing_ms: 1, click_to_request_ms: 5, frame_p95_ms: 20,
    frame_max_ms: 30, peak_pss_mb: 500, added_pss_mb: 50, scene_bytes: 64, scene_hash: 7, skipped: false,
    steps: {cached: 0, started: 0, peak: 0, active: 0}, ...extra});
const trial = (imports, number, phases = {}) => ({board: 'distinct', imports, trial: number, phases: {
    cold: load(imports, {steps: {cached: 0, started: 12, peak: imports, active: 0}}),
    layer_off: load(imports, {scene_hash: 8}),
    layer_on: load(imports),
    warm: load(imports, {steps: {cached: 12, started: 0, peak: 0, active: 0}}),
    ...phases,
}});

test('arguments are checked before a run starts', () => {
    const base = ['--chrome', 'chrome', '--dist', 'dist/web', '--machine', 'desk', '--out', 'r.json', '--board', 'distinct=a.json'];
    const options = parseArgs([...base, '--imports=2,8', '--trials', '3', '--chrome-arg=--use-angle=swiftshader']);
    // The profile is the run's own empty folder: the report could not show another one.
    for (const profile of ['--user-data-dir=/home/me/profile', '--user-data-dir', '-user-data-dir=/home/me/profile', '--USER-DATA-DIR=x']) {
        assert.throws(() => parseArgs([...base, `--chrome-arg=${profile}`]), /--chrome-arg cannot set --user-data-dir/);
    }
    assert.deepEqual(parseArgs([...base, '--chrome-arg=--user-data-directory-like=x']).chromeArgs, ['--user-data-directory-like=x']);
    // The report leaves out the profile folder and nothing else.
    assert.deepEqual(recorded(['--headless=new', '--user-data-dir=/tmp/scratch/profile', '--user-data-directory-like=x']), ['--headless=new', '--user-data-directory-like=x']);
    assert.deepEqual([options.imports, options.trials, options.chromeArgs], [[2, 8], 3, ['--use-angle=swiftshader']]);
    assert.deepEqual(options.boards, [{name: 'distinct', file: 'a.json'}]);
    assert.deepEqual(parseArgs(base).imports, [2, 4, 8]);
    assert.throws(() => parseArgs(base.slice(2)), /--chrome is required/);
    assert.throws(() => parseArgs(base.slice(0, 8)), /--board/);
    assert.throws(() => parseArgs([...base, '--imports', '2,9']), /1 to 8/);
    assert.throws(() => parseArgs([...base, '--trials', '0']), /--trials/);
    assert.throws(() => parseArgs([...base, '--board', 'nofile']), /NAME=ARTIFACT/);
    assert.throws(() => parseArgs([...base, '--board', 'distinct=b.json']), /board name distinct is given twice/);
    assert.throws(() => parseArgs([...base, '--board', 'Distinct=b.json']), /board name Distinct is given twice/);
    for (const name of ['../up', 'a/b', '.hidden', 'a b']) {
        assert.throws(() => parseArgs([...base, '--board', `${name}=b.json`]), /board names use letters, digits/, name);
    }
    assert.deepEqual(parseArgs([...base, '--board', 'repeated-small_2=b.json']).boards.at(-1).name, 'repeated-small_2');
    assert.throws(() => parseArgs([...base, '--fast']), /unknown argument/);
    // Node runs a timer longer than 2147483647 ms after 1 ms, so such a limit would end the run at once.
    for (const limit of ['999', 'Infinity', '2147483648', '1e12', 'soon']) {
        assert.throws(() => parseArgs([...base, '--timeout-ms', limit]), /--timeout-ms must be 1000 to 2147483647/, limit);
    }
    assert.deepEqual(['1000', '2147483647'].map(limit => parseArgs([...base, '--timeout-ms', limit]).timeoutMs), [1000, 2147483647]);
});

test('samples are summarized by nearest rank and frames are cut to one build', () => {
    assert.deepEqual(summarize([30, 10, 20, NaN, null]), {n: 3, min: 10, median: 20, p95: 30, max: 30});
    assert.equal(summarize([]), null);
    assert.deepEqual(frameIntervals([0, 16, 40, 50, 90, 120], 16, 90), [24, 10, 40]);
    assert.deepEqual(frameIntervals([0, 16], 100, 200), []);
});

test('matching runs pass and are grouped by board, limit and phase', () => {
    const trials = [trial(2, 1), trial(4, 1), trial(2, 2)];
    assert.deepEqual(check(trials, {distinct: 12}), []);
    const rows = summary(trials);
    assert.equal(rows.length, 8);
    const cold = rows.find(row => row.imports === 2 && row.phase === 'cold');
    assert.deepEqual([cold.peak_imports, cold.populated_ms.n, cold.populated_ms.median], [2, 2, 100]);
    assert.match(markdown({summary: rows}), /\| distinct \| 4 \| warm \| 0 \| 5\.0 \(5\.0-5\.0\) \|/);
});

test('a run that shows other components, leaves an import running or misses the cache fails', () => {
    const problems = (phases, imports = 4) => check([trial(2, 1), trial(imports, 1, phases)], {distinct: 12});
    assert.match(problems({cold: load(4, {scene_hash: 9, steps: {cached: 0, started: 12, peak: 4, active: 0}})})[0], /scene 64:9 differs/);
    assert.match(problems({cold: load(4, {steps: {cached: 0, started: 12, peak: 4, active: 1}})})[0], /1 imports still running/);
    assert.match(problems({cold: load(4, {steps: {cached: 0, started: 12, peak: 5, active: 0}})})[0], /peak 5 exceeds the limit/);
    assert.match(problems({warm: load(4, {steps: {cached: 11, started: 1, peak: 1, active: 0}})})[0], /11 cached and 1 imported, expected 12 and 0/);
    assert.match(problems({layer_on: load(4, {skipped: true})})[0], /skipped at the triangle budget/);
    assert.match(problems({layer_on: load(2)})[0], /viewer ran with limit 2/);
});

test('model counts come from the recipe, not from what a run imported', async t => {
    assert.deepEqual(['distinct-3d-v1', 'populated-3d-v1', 'populated-3d-small-v1'].map(expectedModels), [12, 2, 2]);
    assert.throws(() => expectedModels('dense-v1'), /dense-v1 has no known STEP model count/);
    const top = await scratch(t);
    const options = {boards: [{name: 'distinct', file: await fixture(top)}]};
    const [board] = await boards(options, top);
    assert.equal(board.models, 12);
    assert.deepEqual([...await readFile(board.pc)], [1, 2]);
    options.boards = [{name: 'dense', file: await fixture(top, 'dense-v1')}];
    await assert.rejects(boards(options, top), /no known STEP model count/);
    // A run that imports 11 of the 12 models every time fails although it is consistent.
    const short = load(2, {steps: {cached: 0, started: 11, peak: 2, active: 0}});
    assert.match(check([{board: 'distinct', imports: 2, trial: 1, phases: {cold: short}}], {distinct: board.models})[0],
        /0 cached and 11 imported, expected 0 and 12/);
});

test('the server sends only files inside the build and survives a malformed request', async t => {
    const top = await scratch(t);
    const dist = path.join(top, 'web');
    await mkdir(path.join(top, 'web-old'), {recursive: true});
    await mkdir(dist);
    await writeFile(path.join(dist, 'index.html'), 'page');
    await writeFile(path.join(top, 'web-old', 'secret.txt'), 'sibling');
    await writeFile(path.join(top, 'outside.txt'), 'outside');
    await symlink(path.join(top, 'outside.txt'), path.join(dist, 'link.txt'));
    const server = await serve(dist);
    t.after(server.close);
    const get = async name => {
        const response = await fetch(server.url + name);
        return [response.status, await response.text()];
    };
    assert.deepEqual(await get(''), [200, 'page']);
    assert.deepEqual(await get('..%2fweb-old/secret.txt'), [404, '']);
    assert.deepEqual(await get('link.txt'), [404, '']);
    assert.deepEqual(await get('%E0%A4%A'), [404, '']);
    assert.deepEqual(await get('index.html%00'), [404, '']);
    assert.deepEqual(await get('index.html'), [200, 'page']);
});

test('a server that cannot listen rejects, and closing it does not wait for an unfinished response', async t => {
    const top = await scratch(t);
    const dist = path.join(top, 'web');
    await mkdir(dist);
    // 192.0.2.1 is a documentation address that no machine owns, so binding to it fails.
    await assert.rejects(serve(dist, '192.0.2.1'), /EADDRNOTAVAIL|EINVAL/);

    // A request whose body never finishes keeps its connection busy after the answer is sent.
    await writeFile(path.join(dist, 'index.html'), 'page');
    const server = await serve(dist);
    // Closed here too, so a failure before the close below leaves nothing listening.
    t.after(() => server.close());
    const client = connect(Number(new URL(server.url).port), '127.0.0.1');
    t.after(() => client.destroy());
    client.write('POST /index.html HTTP/1.1\r\nHost: localhost\r\nContent-Length: 1000\r\n\r\nx');
    await new Promise(resolve => client.once('data', resolve));
    const started = Date.now();
    await server.close();
    assert.ok(Date.now() - started < 2000, `close took ${Date.now() - started} ms`);
});

test('a DevTools connection that never opens fails at the deadline and closes its socket', async () => {
    let closed = 0;
    class Socket {
        send() {}
        close() { closed++; }
    }
    const started = Date.now();
    await assert.rejects(Devtools.connect('ws://devtools.invalid/', Socket, 50), /could not connect to Chrome in 50 ms/);
    assert.ok(Date.now() - started < 2000);
    assert.equal(closed, 1);
});

test('a closed DevTools connection rejects pending and later commands at once', async () => {
    let socket;
    const sent = [];
    class Socket {
        constructor() { socket = this; queueMicrotask(() => this.onopen()); }
        send(text) { sent.push(JSON.parse(text).method); }
        close() {}
    }
    const devtools = await Devtools.connect('ws://devtools.invalid/', Socket);
    const pending = devtools.send('Browser.getVersion');
    socket.onclose();
    await assert.rejects(pending, /Chrome closed the connection/);
    await assert.rejects(devtools.send('Target.disposeBrowserContext'), /Chrome closed the connection/);
    assert.deepEqual(sent, ['Browser.getVersion']);
});

test('a DevTools command without a reply fails at its deadline', async () => {
    class Socket {
        constructor() { queueMicrotask(() => this.onopen()); }
        send() {}
        close() {}
    }
    const devtools = await Devtools.connect('ws://devtools.invalid/', Socket, 50);
    const started = Date.now();
    await assert.rejects(devtools.send('Runtime.evaluate'), /Runtime.evaluate: no reply from Chrome in 50 ms/);
    assert.ok(Date.now() - started < 2000);
});

test('memory sampling covers the action that starts a build and always stops', async () => {
    const editor = new Editor(null, 'session', {timeoutMs: 5000}, {...CLICKS});
    const events = [];
    let reports = 0, pss = 100, requested = 0;
    editor.memory = async () => { events.push('sample'); return pss; };
    editor.mouse = async type => { events.push(type); };
    editor.evaluate = async expression => {
        if (expression.includes('reports.length >')) return reports > 0;
        return {report: {at: 50, populated_ms: 30}, request: 10, request_epoch: requested, report_epoch: performance.timeOrigin + performance.now(), frames: [0, 16, 32, 48]};
    };
    // Memory left over from opening the project is freed while the action runs; the baseline is
    // the lowest value until the page asks for the board. A dip after that request, while the
    // action still polls for it, does not lower the baseline.
    const action = async () => {
        events.push('action');
        pss = 80;
        await sleep(250);
        pss = 300;
        requested = performance.timeOrigin + performance.now();
        await sleep(250);
        pss = 50;
        await sleep(250);
        pss = 300;
        reports = 1;
        return 4;
    };
    const result = await editor.build(0, 1, action, {orbit: true});
    assert.equal(events[0], 'sample');
    assert.ok(events.indexOf('action') > 0, events.join());
    assert.deepEqual([result.baseline_pss_mb, result.peak_pss_mb, result.added_pss_mb, result.click_to_request_ms], [80, 300, 220, 6]);
    assert.ok(result.pss_samples >= 3 && result.unknown_pss_samples === 0, JSON.stringify(result));
    assert.deepEqual([result.populated_ms, result.frames, result.orbit], [30, 2, true]);
    const stopped = async () => {
        const count = events.filter(event => event === 'sample').length;
        await sleep(300);
        assert.equal(events.filter(event => event === 'sample').length, count, 'the sampler kept running');
    };
    await stopped();

    // An orbit point that cannot be read, or a release the page refuses, still stops the sampler.
    reports = 0;
    editor.clicks = {...CLICKS, orbit: null};
    await assert.rejects(editor.build(0, 1, async () => null, {orbit: true}), TypeError);
    await stopped();
    editor.clicks = {...CLICKS};
    editor.mouse = async type => { if (type === 'mouseReleased') throw new Error('release refused'); };
    reports = 1;
    await assert.rejects(editor.build(0, 1, async () => null, {orbit: true}), /release refused/);
    await stopped();
});

test('a preview the viewer gives up on ends the phase at once with the viewer\'s reason', async () => {
    // The page's probe keeps what the viewer reports.
    const page = {performance, requestAnimationFrame() {}};
    vm.runInNewContext(PAGE_PROBE(4), page);
    assert.equal(page.pcbcraftBoardProbe.imports, 4);
    page.pcbcraftBoardProbe.failed('Board preview timed out.');
    assert.deepEqual([page.__stepImports.requests.length, [...page.__stepImports.failures], page.__stepImports.reports.length], [1, ['Board preview timed out.'], 0]);

    const editor = new Editor(null, 'session', {timeoutMs: 5000}, {...CLICKS});
    const events = [];
    editor.memory = async () => 100;
    editor.mouse = async type => { events.push(type); };
    let polls = 0;
    editor.evaluate = async expression => {
        assert.match(expression, /failures\[0\]/);
        return ++polls > 3 ? vm.runInNewContext(expression.replaceAll('__stepImports', 'state'), {state: page.__stepImports}) : false;
    };
    const started = Date.now();
    await assert.rejects(editor.build(0, 1, async () => 4, {orbit: true}), /^Error: the viewer stopped the preview: Board preview timed out\.$/);
    assert.ok(Date.now() - started < 2500, 'the phase must not wait for its own timeout');
    assert.equal(events.at(-1), 'mouseReleased');
    // A report still ends the phase when no failure was recorded.
    assert.equal(vm.runInNewContext('state.failures[0] ?? state.reports.length > 0', {state: {failures: [], reports: [{}]}}), true);
});

test('memory read only after the request gives a peak but no baseline', async () => {
    const editor = new Editor(null, 'session', {timeoutMs: 5000}, {...CLICKS});
    let reports = 0, pss = null, requested = 0;
    editor.memory = async () => pss;
    editor.mouse = async () => {};
    editor.evaluate = async expression => {
        if (expression.includes('reports.length >')) return reports > 0;
        return {report: {at: 50, populated_ms: 30}, request: 10, request_epoch: requested, report_epoch: performance.timeOrigin + performance.now(), frames: [0, 16]};
    };
    const result = await editor.build(0, 1, async () => {
        await sleep(100);
        requested = performance.timeOrigin + performance.now();
        await sleep(100);
        pss = 120;
        await sleep(250);
        reports = 1;
        return 4;
    }, {orbit: true});
    assert.deepEqual([result.baseline_pss_mb, result.peak_pss_mb, result.added_pss_mb], [null, 120, null]);
    // The unknown readings are counted, so a peak that may miss some is not taken for a complete one.
    assert.ok(result.unknown_pss_samples >= 2 && result.unknown_pss_samples < result.pss_samples, JSON.stringify(result));
});

test('a memory read still running at the request is not part of the baseline', async () => {
    const editor = new Editor(null, 'session', {timeoutMs: 5000}, {...CLICKS});
    let reports = 0, pss = 80, requested = 0, slow = false;
    // A slow read returns what the memory is when it ends.
    editor.memory = async () => { if (slow) await sleep(300); return pss; };
    editor.mouse = async () => {};
    editor.evaluate = async expression => {
        if (expression.includes('reports.length >')) return reports > 0;
        return {report: {at: 50, populated_ms: 30}, request: 10, request_epoch: requested, report_epoch: performance.timeOrigin + performance.now(), frames: [0, 16]};
    };
    const result = await editor.build(0, 1, async () => {
        await sleep(250);
        slow = true;
        // A read starts at about 300 ms and ends at about 600 ms: the request falls inside it.
        await sleep(200);
        requested = performance.timeOrigin + performance.now();
        pss = 20;
        await sleep(700);
        pss = 300;
        await sleep(800);
        reports = 1;
        return 4;
    });
    assert.deepEqual([result.baseline_pss_mb, result.peak_pss_mb, result.added_pss_mb], [80, 300, 220]);
});

test('a memory read after the report is not part of the peak', async () => {
    const editor = new Editor(null, 'session', {timeoutMs: 5000}, {...CLICKS});
    const now = () => performance.timeOrigin + performance.now();
    let reports = 0, pss = 100, requested = 0, reported = 0;
    editor.memory = async () => pss;
    editor.mouse = async () => {};
    editor.evaluate = async expression => {
        if (expression.includes('reports.length >')) {
            // The page has reported, and the driver learns it late: memory moves meanwhile.
            if (reports) await sleep(400);
            return reports > 0;
        }
        return {report: {at: 50, populated_ms: 30}, request: 10, request_epoch: requested, report_epoch: reported, frames: [0, 16]};
    };
    const result = await editor.build(0, 1, async () => {
        await sleep(150);
        requested = now();
        await sleep(100);
        pss = 300;
        await sleep(250);
        setTimeout(() => { reported = now(); reports = 1; pss = 900; }, 300);
        return 4;
    });
    assert.deepEqual([result.baseline_pss_mb, result.peak_pss_mb, result.added_pss_mb], [100, 300, 200]);
});

test('a report replaces the earlier one in one step', async t => {
    const top = await scratch(t);
    const out = path.join(top, 'report.json'), earlier = path.join(top, 'earlier');
    await writeFile(out, 'old');
    // A second name for the earlier file shows whether it was written over or replaced.
    await link(out, earlier);
    await publish(out, 'new');
    assert.deepEqual([await readFile(out, 'utf8'), await readFile(earlier, 'utf8')], ['new', 'old']);
    // A report that cannot be put in place leaves the earlier state and no partial file.
    await mkdir(path.join(top, 'folder'));
    await assert.rejects(publish(path.join(top, 'folder'), 'new'));
    await assert.rejects(publish(path.join(top, 'missing', 'report.json'), 'new'));
    assert.deepEqual((await readdir(top)).sort(), ['earlier', 'folder', 'report.json']);
});

test('a report is staged in a private file of its own and is never open beyond its owner', async t => {
    const top = await scratch(t);
    const out = path.join(top, 'report.json'), outside = path.join(top, 'outside');
    const mode = async file => (await stat(file)).mode & 0o777;
    // Someone else's link sits where the first staging name points. It is neither written
    // through nor removed, and the report is staged under the next name.
    await writeFile(outside, 'outside');
    const planted = `${out}.${process.pid}.partial`;
    await symlink(outside, planted);
    const names = [String(process.pid), 'next'];
    await publish(out, 'first', () => names.shift());
    assert.deepEqual([await readFile(out, 'utf8'), await readFile(outside, 'utf8'), await readlink(planted)], ['first', 'outside', outside]);
    assert.deepEqual((await readdir(top)).sort(), ['outside', 'report.json', path.basename(planted)].sort());
    // With every staging name taken the report is refused, and nothing else changes.
    await assert.rejects(publish(out, 'second', () => String(process.pid)), {code: 'EEXIST'});
    assert.deepEqual([await readFile(out, 'utf8'), await readFile(outside, 'utf8')], ['first', 'outside']);
    assert.deepEqual((await readdir(top)).sort(), ['outside', 'report.json', path.basename(planted)].sort());
    if (process.platform === 'win32') return;
    // A report is for its owner only. A replacement keeps an owner bit the earlier file had
    // taken away (a read-only report stays read-only) and never group or other access.
    assert.equal(await mode(out), 0o600);
    for (const [earlier, kept] of [[0o640, 0o600], [0o644, 0o600], [0o600, 0o600], [0o400, 0o400]]) {
        await chmod(out, earlier);
        await publish(out, `as ${earlier}`);
        assert.deepEqual([await mode(out), await readFile(out, 'utf8')], [kept, `as ${earlier}`]);
    }
    const file = bits => ({isFile: () => true, mode: 0o100000 | bits});
    assert.deepEqual([replacementMode(null), replacementMode({isFile: () => false, mode: 0o777})], [0o600, 0o600]);
    assert.deepEqual([0o777, 0o664, 0o640, 0o400, 0o200, 0o066, 0o4755].map(bits => replacementMode(file(bits))), [0o600, 0o600, 0o600, 0o400, 0o200, 0, 0o600]);
    // A destination that cannot be examined is an error, not a new report.
    await assert.rejects(publish(path.join(out, 'inside.json'), 'new'), {code: 'ENOTDIR'});
    const closed = path.join(top, 'closed');
    await mkdir(closed, {mode: 0o000});
    try {
        if (process.getuid() !== 0) await assert.rejects(publish(path.join(closed, 'report.json'), 'new'), {code: 'EACCES', syscall: 'lstat'});
    } finally {
        await chmod(closed, 0o700);
    }
});

test('fixtures and outputs inside the served folder are refused', async t => {
    const top = await realpath(await scratch(t));
    const dist = path.join(top, 'web'), other = path.join(top, 'other');
    await mkdir(path.join(dist, 'reports'), {recursive: true});
    await mkdir(path.join(top, 'elsewhere', 'deep'), {recursive: true});
    await mkdir(other);
    await writeFile(path.join(other, 'a.json'), '{}');
    await writeFile(path.join(other, 'kept.json'), 'kept');
    // Other names for places inside the served folder, and one for a place outside it.
    await symlink(dist, path.join(top, 'alias'));
    await symlink(path.join(dist, 'reports'), path.join(other, 'inside'));
    await symlink(path.join(top, 'elsewhere', 'deep'), path.join(other, 'up'));
    await symlink(path.join(other, 'kept.json'), path.join(dist, 'report.json'));
    await symlink(path.join(dist, 'app.js'), path.join(other, 'link.json'));
    await symlink(path.join(top, 'nowhere'), path.join(other, 'dangling'));
    const options = (extra = {}) => ({dist, out: path.join(other, 'r.json'), boards: [{name: 'a', file: path.join(other, 'a.json')}], ...extra});

    // What is accepted comes back as the place the file system will use, and only that is used.
    const located = await locate(options({dist: path.join(top, 'alias'), out: `${other}/up/../r.json`, markdown: `${other}/./r.md`,
        screenshots: `${other}/up/../shots/new`, boards: [{name: 'a', file: `${top}/alias/../other/a.json`}]}));
    assert.deepEqual([located.dist, located.out, located.markdown, located.screenshots, located.boards],
        [dist, path.join(top, 'elsewhere', 'r.json'), path.join(other, 'r.md'), path.join(top, 'elsewhere', 'shots', 'new'), [{name: 'a', file: path.join(other, 'a.json')}]]);
    // A report replaces the entry at its name: a link there that points into the served folder
    // is itself outside it, and is replaced, not followed.
    assert.equal((await locate(options({out: path.join(other, 'link.json')}))).out, path.join(other, 'link.json'));

    const refused = [
        [{out: path.join(dist, 'r.json')}, /--out .* is inside --dist/],
        [{out: path.join(top, 'alias', 'r.json')}, /--out/],
        [{out: path.join(other, 'inside', 'r.json')}, /--out/],
        [{out: `${other}/../web/not/made/yet/r.json`}, /--out/],
        [{out: path.join(other, 'inside', 'not', 'made', 'r.json')}, /--out/],
        [{dist: path.join(top, 'alias'), out: path.join(dist, 'r.json')}, /--out/],
        [{markdown: path.join(dist, 'reports', 'r.md')}, /--markdown/],
        [{screenshots: dist}, /--screenshots/],
        [{screenshots: path.join(top, 'alias', 'shots')}, /--screenshots/],
        [{boards: [{name: 'a', file: path.join(other, 'a.json')}, {name: 'b', file: path.join(other, 'inside', 'b.json')}]}, /--board .*b\.json is inside --dist/],
        // A link followed by `..` leads to the parent of the link's target, not of the link.
        [{boards: [{name: 'a', file: `${other}/inside/../fixture.json`}]}, /--board/],
        [{out: `${other}/inside/../app.js`}, /--out/],
        [{screenshots: `${other}/inside/../shots`}, /--screenshots/],
        // The entry a report replaces is inside, wherever a link at that name points.
        [{out: path.join(dist, 'report.json')}, /--out/],
        [{markdown: path.join(top, 'alias', 'report.json')}, /--markdown/],
        // One file cannot be both reports, by any name, and a report cannot replace a fixture.
        [{markdown: path.join(other, 'r.json')}, /--out and --markdown name the same file/],
        [{out: `${other}/up/r.json`, markdown: path.join(top, 'elsewhere', 'deep', 'r.json')}, /same file/],
        [{out: path.join(other, 'a.json')}, /--out .* is also a --board artifact/],
        [{markdown: `${other}/up/../../other/a.json`}, /--markdown .* is also a --board artifact/],
        [{out: `${other}/`}, /--out/],
        [{out: `${other}/..`}, /--out/],
    ];
    for (const [extra, message] of refused) await assert.rejects(locate(options(extra)), message, JSON.stringify(extra));
    // A path that cannot be examined is refused, never guessed.
    await assert.rejects(locate(options({out: path.join(other, 'a.json', 'r.json')})), {code: 'ENOTDIR'});
    // `..` leaves a folder only: the file system refuses it after a file, so it is refused here.
    await assert.rejects(locate(options({out: `${other}/kept.json/../r.json`})), {code: 'ENOTDIR'});
    await assert.rejects(locate(options({screenshots: `${other}/kept.json/../shots`})), {code: 'ENOTDIR'});
    await assert.rejects(locate(options({boards: [{name: 'a', file: `${other}/kept.json/../a.json`}]})), {code: 'ENOTDIR'});
    await assert.rejects(locate(options({out: `${other}/not-made/../r.json`})), {code: 'ENOENT'});
    await assert.rejects(locate(options({out: path.join(other, 'dangling', 'r.json')})), /--out: .*dangling is a link to nothing/);
    await assert.rejects(locate(options({screenshots: path.join(other, 'dangling')})), /is a link to nothing/);
    await assert.rejects(locate(options({dist: path.join(top, 'missing')})), {code: 'ENOENT'});
    assert.equal(await readFile(path.join(other, 'kept.json'), 'utf8'), 'kept');
});

test('a report or picture cannot take the place of a fixture, by its name or its target, or of each other', async t => {
    const top = await realpath(await scratch(t));
    const dist = path.join(top, 'web'), shots = path.join(top, 'shots');
    await mkdir(dist);
    await mkdir(shots);
    await writeFile(path.join(top, 'a.json'), 'fixture');
    await symlink(path.join(top, 'a.json'), path.join(top, 'name.json'));
    await symlink(shots, path.join(top, 'pictures'));
    await symlink(path.join(top, 'a.json'), path.join(shots, 'a-limit2-layer-off.png'));
    await symlink(path.join(shots, 'a-limit4-warm.png'), path.join(top, 'to-picture.json'));
    const options = (extra = {}) => ({dist, out: path.join(top, 'r.json'), imports: [2, 4], trials: 2, screenshots: path.join(top, 'pictures'),
        boards: [{name: 'a', file: path.join(top, 'name.json')}], ...extra});
    const located = await locate(options({out: path.join(shots, 'r.json'), markdown: path.join(shots, 'a-limit2-trial1.png')}));
    assert.deepEqual([located.boards[0].file, located.screenshots], [path.join(top, 'a.json'), shots]);
    // Without pictures, their names are free.
    await locate(options({screenshots: undefined, out: path.join(shots, 'a-limit2-cold.png')}));
    const refused = [
        // The name a fixture is given by is the name the next run reads.
        [{out: path.join(top, 'name.json')}, /--out .* is also a --board artifact/],
        [{markdown: `${top}/pictures/../name.json`}, /--markdown .* is also a --board artifact/],
        [{out: path.join(top, 'a.json')}, /--out .* is also a --board artifact/],
        // Every picture the run can write, the failure pictures of every trial included.
        [{out: path.join(shots, 'a-limit2-cold.png')}, /--out .* is also a picture this run writes/],
        [{out: path.join(top, 'pictures', 'a-limit4-layer-off.png')}, /--out .* picture/],
        [{markdown: path.join(shots, 'a-limit4-warm.png')}, /--markdown .* picture/],
        [{markdown: path.join(shots, 'failed-a-limit2-trial1.png')}, /--markdown .* picture/],
        [{out: path.join(shots, 'failed-a-limit4-trial2.png')}, /--out .* picture/],
        [{boards: [{name: 'a', file: path.join(shots, 'a-limit2-cold.png')}]}, /--board .* is also a picture this run writes/],
        [{boards: [{name: 'a', file: path.join(shots, 'a-limit2-layer-off.png')}]}, /--board .* picture/],
        // A fixture name that leads to a picture not made yet is a link to nothing.
        [{boards: [{name: 'a', file: path.join(top, 'to-picture.json')}]}, /--board: .* is a link to nothing/],
        [{boards: [{name: 'a', file: path.join(top, 'a.json')}, {name: 'b', file: path.join(shots, 'failed-a-limit2-trial2.png')}]}, /--board .* picture/],
    ];
    for (const [extra, message] of refused) await assert.rejects(locate(options(extra)), message, JSON.stringify(extra));
    assert.equal(await readFile(path.join(top, 'name.json'), 'utf8'), 'fixture');
    assert.deepEqual(await readdir(shots), ['a-limit2-layer-off.png']);
});

test('no output takes the place of an input, a link on the way to it, or another spelling of its name', async t => {
    const top = await realpath(await scratch(t));
    const dist = path.join(top, 'web'), shots = path.join(top, 'shots'), kept = path.join(top, 'kept');
    for (const folder of [dist, shots, kept]) await mkdir(folder);
    await writeFile(path.join(kept, 'a.json'), 'fixture');
    await writeFile(path.join(kept, 'clicks.json'), '{}');
    await writeFile(path.join(kept, 'chrome'), 'program');
    // alias.json -> middle.json -> folder/a.json, and `folder` is a link too.
    await symlink(kept, path.join(top, 'folder'));
    await symlink(path.join('folder', 'a.json'), path.join(top, 'middle.json'));
    await symlink('middle.json', path.join(top, 'alias.json'));
    await symlink(path.join(kept, 'clicks.json'), path.join(top, 'clicks-link.json'));
    await link(path.join(kept, 'a.json'), path.join(top, 'hard.json'));
    await symlink(path.join(kept, 'a.json'), path.join(shots, 'b-limit2-cold.png'));
    const options = (extra = {}) => ({dist, out: path.join(top, 'r.json'), imports: [2], trials: 1, screenshots: shots, clicks: path.join(top, 'clicks-link.json'),
        chrome: path.join(kept, 'chrome'), boards: [{name: 'A', file: path.join(top, 'alias.json')}], ...extra});
    const located = await locate(options({markdown: path.join(top, 'r.md')}));
    assert.deepEqual([located.boards[0].file, located.out, located.markdown], [path.join(kept, 'a.json'), path.join(top, 'r.json'), path.join(top, 'r.md')]);
    const refused = [
        // Every link the file system reads on the way to a fixture, a folder link included.
        [{out: path.join(top, 'middle.json')}, /--out .* is also a --board artifact/],
        [{markdown: path.join(top, 'middle.json')}, /--markdown .* is also a --board artifact/],
        [{out: path.join(top, 'folder')}, /--out .* is also a --board artifact/],
        [{boards: [{name: 'A', file: path.join(top, 'alias.json')}, {name: 'b', file: path.join(shots, 'b-limit2-cold.png')}]}, /--board .*b-limit2-cold\.png is also a picture this run writes/],
        // The saved click places and the browser are inputs like a fixture.
        [{out: path.join(top, 'clicks-link.json')}, /--out .* is also the --clicks file/],
        [{markdown: path.join(kept, 'clicks.json')}, /--markdown .* is also the --clicks file/],
        [{clicks: path.join(shots, 'A-limit2-warm.png')}, /--clicks .* is also a picture this run writes/],
        [{out: path.join(kept, 'chrome')}, /--out .* is also the --chrome program/],
        // Names that a file system can treat as one name are one name here.
        [{out: path.join(top, 'ALIAS.json')}, /--out .* is also a --board artifact/],
        [{out: path.join(shots, 'a-LIMIT2-cold.png')}, /--out .* is also a picture this run writes/],
        [{markdown: path.join(shots, 'FAILED-a-limit2-trial1.png')}, /--markdown .* is also a picture this run writes/],
        [{out: path.join(top, 'R.JSON'), markdown: path.join(top, 'r.json')}, /--out and --markdown name the same file/],
        [{clicks: path.join(shots, 'a-limit2-layer-off.png')}, /--clicks .* is also a picture this run writes/],
        [{out: path.join(top, 'cafe\u0301.json'), markdown: path.join(top, 'caf\u00e9.json')}, /same file/],
        // Another name of the same entry on disk.
        [{out: path.join(top, 'hard.json')}, /--out .* is also a --board artifact/],
    ];
    for (const [extra, message] of refused) await assert.rejects(locate(options(extra)), message, JSON.stringify(extra));
    // The same arguments still lead to the same inputs.
    assert.equal(await readFile(path.join(top, 'alias.json'), 'utf8'), 'fixture');
    assert.deepEqual([await readlink(path.join(top, 'alias.json')), await readlink(path.join(top, 'middle.json')), await readlink(path.join(top, 'folder'))],
        ['middle.json', path.join('folder', 'a.json'), kept]);
    assert.equal(await readFile(path.join(top, 'clicks-link.json'), 'utf8'), '{}');
});

test('the browser is found once the way it is started, and the links to the folders are inputs', async t => {
    const top = await realpath(await scratch(t));
    const dist = path.join(top, 'web'), shots = path.join(top, 'shots'), bin = path.join(top, 'bin'), plain = path.join(top, 'plain');
    for (const folder of [dist, shots, bin, plain, path.join(top, 'kept')]) await mkdir(folder);
    await writeFile(path.join(top, 'a.json'), 'fixture');
    await writeFile(path.join(top, 'kept', 'chrome'), 'program', {mode: 0o755});
    await symlink(path.join(top, 'kept', 'chrome'), path.join(bin, 'chromium'));
    // Earlier on the search path: a file of that name that cannot be run, and a folder.
    await writeFile(path.join(plain, 'chromium'), 'notes', {mode: 0o644});
    await mkdir(path.join(top, 'folders', 'chromium'), {recursive: true});
    await symlink(dist, path.join(top, 'served'));
    await symlink(shots, path.join(top, 'pictures'));
    const search = [plain, path.join(top, 'folders'), path.join(top, 'missing'), bin].join(path.delimiter);
    const options = (extra = {}) => ({dist: path.join(top, 'served'), out: path.join(top, 'r.json'), imports: [2], trials: 1, screenshots: path.join(top, 'pictures'),
        chrome: 'chromium', boards: [{name: 'a', file: path.join(top, 'a.json')}], ...extra});
    // A bare name is the first program of that name on the search path, and that is what starts.
    assert.equal((await locate(options(), {PATH: search})).chrome, path.join(bin, 'chromium'));
    assert.equal((await locate(options({chrome: path.join(top, 'kept', 'chrome')}), {PATH: search})).chrome, path.join(top, 'kept', 'chrome'));
    assert.equal((await locate(options({chrome: path.join(top, 'not', 'there')}), {PATH: search})).chrome, path.join(top, 'not', 'there'));
    const refused = [
        [{out: path.join(bin, 'chromium')}, /--out .* is also the --chrome program/],
        [{markdown: path.join(top, 'kept', 'chrome')}, /--markdown .* is also the --chrome program/],
        [{chrome: 'chromium-nowhere'}, /--chrome chromium-nowhere is not on PATH/],
        // A report at a link that stands for a folder would leave a file where the next run needs the folder.
        [{out: path.join(top, 'served')}, /--out .* is also the --dist folder/],
        [{markdown: path.join(top, 'pictures')}, /--markdown .* is also the --screenshots folder/],
        [{out: path.join(top, 'PICTURES')}, /--out .* is also the --screenshots folder/],
        [{screenshots: path.join(top, 'new'), out: path.join(top, 'new')}, /--out .* is also the --screenshots folder/],
    ];
    for (const [extra, message] of refused) await assert.rejects(locate(options(extra), {PATH: search}), message, JSON.stringify(extra));
    // A folder of the search path is used as written: `..` after a link leaves the link's target.
    await mkdir(path.join(top, 'kept', 'deep'));
    await symlink(path.join(top, 'kept', 'deep'), path.join(top, 'alias'));
    await writeFile(path.join(top, 'chrome'), 'another program', {mode: 0o755});
    const through = `${top}/alias/..`;
    assert.equal((await locate(options({chrome: 'chrome'}), {PATH: through})).chrome, `${through}/chrome`);
    await assert.rejects(locate(options({chrome: 'chrome', out: path.join(top, 'kept', 'chrome')}), {PATH: through}), /--out .* is also the --chrome program/);
    await locate(options({chrome: 'chrome', out: path.join(top, 'chrome')}), {PATH: through});
    // Only `/` separates folders here: a name with a backslash is still a bare name.
    if (path.sep === '/') {
        await writeFile(path.join(bin, 'chro\\me'), 'program', {mode: 0o755});
        assert.equal((await locate(options({chrome: 'chro\\me'}), {PATH: search})).chrome, `${bin}/chro\\me`);
        await assert.rejects(locate(options({chrome: 'chro\\me', out: path.join(bin, 'chro\\me')}), {PATH: search}), /--out .* is also the --chrome program/);
    }
    // No search path at all is the system's default one, as it is for the start. An empty one,
    // or an empty folder name in it, is the current folder, written as `./`.
    if (path.sep === '/') {
        const here = process.cwd();
        process.chdir(bin);
        try {
            // Whatever this machine has installed: `sh` is in one of the default folders, and a
            // name made from this test's random folder name is only in the current one.
            const only = `${path.basename(top)}-only`;
            for (const folder of ['/usr/bin', '/bin']) await assert.rejects(stat(path.join(folder, only)), {code: 'ENOENT'});
            await writeFile(path.join(bin, only), 'program', {mode: 0o755});
            assert.match((await locate(options({chrome: 'sh'}), {})).chrome, /^\/(usr\/)?bin\/sh$/);
            await assert.rejects(locate(options({chrome: only}), {}), {message: `--chrome ${only} is not on PATH`});
            assert.equal((await locate(options({chrome: only}), {PATH: ''})).chrome, `./${only}`);
            assert.equal((await locate(options(), {PATH: ''})).chrome, './chromium');
            assert.equal((await locate(options(), {PATH: `${plain}::${top}`})).chrome, './chromium');
            await assert.rejects(locate(options({chrome: 'sh'}), {PATH: ''}), /--chrome sh is not on PATH/);
            await assert.rejects(locate(options({out: path.join(bin, 'chromium')}), {PATH: ''}), /--out .* is also the --chrome program/);
        } finally {
            process.chdir(here);
        }
    }
    assert.deepEqual([await readlink(path.join(top, 'served')), await readlink(path.join(top, 'pictures')), await readlink(path.join(bin, 'chromium'))],
        [dist, shots, path.join(top, 'kept', 'chrome')]);
});

test('a failed cleanup is the error only when the work itself succeeded', async t => {
    const warnings = t.mock.method(console, 'error', () => {});
    const broken = async () => {
        throw new Error('Chrome closed the connection');
    };
    let cleanups = 0;
    assert.equal(await cleaned(async () => 'result', async () => void cleanups++, 'Not removed'), 'result');
    await assert.rejects(cleaned(async () => 'result', broken, 'Not removed'), /Chrome closed the connection/);
    assert.equal(warnings.mock.callCount(), 0);
    await assert.rejects(cleaned(async () => {
        throw new Error('page crashed');
    }, async () => void cleanups++, 'Not removed'), /page crashed/);
    assert.equal(cleanups, 2);
    assert.equal(warnings.mock.callCount(), 0);
    await assert.rejects(cleaned(async () => {
        throw new Error('page crashed');
    }, broken, 'Not removed'), /page crashed/);
    assert.match(String(warnings.mock.calls.at(-1).arguments[0]), /Not removed: Chrome closed the connection/);

    // A trial uses it for its browser context.
    const devtools = {send: async method => {
        if (method === 'Page.navigate') throw new Error('page crashed');
        if (method === 'Target.disposeBrowserContext') throw new Error('Target.disposeBrowserContext: Chrome closed the connection');
        return {browserContextId: 'context', targetId: 'target', sessionId: 'session'};
    }};
    await assert.rejects(runTrial(devtools, {child: {pid: 1}}, {timeoutMs: 5000}, {...CLICKS}, 'http://127.0.0.1:1/',
        {name: 'distinct', pc: 'x.pc', models: 12}, 2, 1), /^Error: page crashed$/);
    assert.match(String(warnings.mock.calls.at(-1).arguments[0]), /browser context was not removed: Target.disposeBrowserContext: Chrome closed/);
});

test('a trial that fails keeps its own error when the failure picture cannot be saved', async t => {
    const top = await scratch(t);
    const shots = path.join(top, 'shots'), blocked = path.join(top, 'blocked');
    await mkdir(shots);
    await writeFile(blocked, 'a file where a folder is expected');
    const warnings = t.mock.method(console, 'error', () => {});
    const run = async (screenshots, capture) => {
        const calls = [];
        const devtools = {send: async method => {
            calls.push(method);
            if (method === 'Page.navigate') throw new Error('page crashed');
            if (method === 'Page.captureScreenshot') {
                if (!capture) throw new Error('target closed');
                return {data: Buffer.from('picture').toString('base64')};
            }
            return {browserContextId: 'context', targetId: 'target', sessionId: 'session'};
        }};
        const error = await runTrial(devtools, {child: {pid: 1}}, {screenshots, timeoutMs: 5000}, {...CLICKS}, 'http://127.0.0.1:1/',
            {name: 'distinct', pc: 'x.pc', models: 12}, 2, 1).then(() => null, error => error);
        return {message: error?.message, last: calls.at(-1)};
    };
    assert.deepEqual(await run(shots, true), {message: 'page crashed', last: 'Target.disposeBrowserContext'});
    assert.equal(await readFile(path.join(shots, 'failed-distinct-limit2-trial1.png'), 'utf8'), 'picture');
    assert.equal(warnings.mock.callCount(), 0);
    assert.deepEqual(await run(shots, false), {message: 'page crashed', last: 'Target.disposeBrowserContext'});
    assert.match(String(warnings.mock.calls.at(-1).arguments[0]), /failure picture was not saved: target closed/);
    assert.deepEqual(await run(blocked, true), {message: 'page crashed', last: 'Target.disposeBrowserContext'});
    assert.match(String(warnings.mock.calls.at(-1).arguments[0]), /failure picture was not saved: ENOTDIR/);
    assert.equal(warnings.mock.callCount(), 2);
});

test('a picture is published like a report, and no other staging file is ever removed', async t => {
    const top = await scratch(t);
    const shot = path.join(top, 'board-limit2-cold.png'), outside = path.join(top, 'outside');
    const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0, 255]);
    await publish(shot, png);
    assert.deepEqual(await readFile(shot), png);
    if (process.platform !== 'win32') {
        assert.equal((await stat(shot)).mode & 0o777, 0o600);
        // A picture left open by an earlier version is closed when it is replaced.
        await chmod(shot, 0o664);
        await publish(shot, png);
        assert.equal((await stat(shot)).mode & 0o777, 0o600);
    }
    // A staging file beside the destination can belong to a run that was stopped, or to one
    // that is paused and will go on. Its name and age do not say which, so a publication
    // removes none of them, however old: the person who runs the benchmark does, once no
    // run is writing.
    const old = new Date(Date.now() - 5 * 60000);
    const strand = async (name, make = file => writeFile(file, 'stranded')) => {
        const file = path.join(top, name);
        await make(file);
        return file;
    };
    await writeFile(outside, 'outside');
    const stranded = await strand('board-limit2-cold.png.0123456789abcdef.partial');
    const fresh = await strand('board-limit2-cold.png.fedcba9876543210.partial');
    const other = await strand('board-limit8-cold.png.0123456789abcdef.partial');
    const odd = await strand('board-limit2-cold.png.backup.partial');
    const folder = await strand('board-limit2-cold.png.00000000000000aa.partial', file => mkdir(file));
    const linked = await strand('board-limit2-cold.png.00000000000000bb.partial', file => symlink(outside, file));
    for (const file of [stranded, other, odd, folder]) await utimes(file, old, old);
    await utimes(outside, old, old);
    await publish(shot, png);
    assert.deepEqual((await readdir(top)).sort(), [shot, stranded, fresh, other, odd, folder, linked, outside].map(file => path.basename(file)).sort());
    assert.deepEqual([await readFile(stranded, 'utf8'), await readFile(fresh, 'utf8'), await readFile(outside, 'utf8')], ['stranded', 'stranded', 'outside']);
    // A writer that was paused for a long time still finishes: its staged file is its own.
    const names = ['0123456789abcdef', 'aaaaaaaaaaaaaaaa'];
    await publish(shot, 'later', () => names.shift());
    assert.deepEqual([await readFile(shot, 'utf8'), await readFile(stranded, 'utf8')], ['later', 'stranded']);
});

test('process memory is unknown when a live process cannot be read', async t => {
    const proc = path.join(await scratch(t), 'proc');
    const process_ = async (pid, parent, rollup, state = 'S') => {
        await mkdir(path.join(proc, String(pid)), {recursive: true});
        await writeFile(path.join(proc, String(pid), 'stat'), `${pid} (chrome (x)) ${state} ${parent} 1 1 0\n`);
        if (rollup !== null) await writeFile(path.join(proc, String(pid), 'smaps_rollup'), rollup);
    };
    await process_(10, 1, 'Rss:  9999 kB\nPss:  2048 kB\n');
    await process_(11, 10, 'Pss:  1024 kB\n');
    await process_(12, 11, 'Pss:  512 kB\n');
    await process_(99, 1, 'Pss:  4096 kB\n');
    await mkdir(path.join(proc, 'self'));
    assert.equal(await treePssMb(10, proc), 3.5);
    // A process that has exited and waits for its parent has no memory: it adds nothing,
    // with no file or with an empty one.
    await process_(13, 10, null, 'Z');
    await process_(16, 10, '', 'Z');
    assert.equal(await treePssMb(10, proc), 3.5);
    // A process that is still there without the file, or without a Pss line in it, is not
    // known to be gone: no total is honest.
    for (const rollup of [null, '', 'Rss:  9999 kB\n']) {
        await process_(17, 11, rollup);
        assert.equal(await treePssMb(10, proc), null, String(rollup));
        await rm(path.join(proc, '17'), {recursive: true});
    }
    assert.equal(await treePssMb(10, proc), 3.5);
    // A file that is there and cannot be read belongs to a live process: no total is honest.
    await mkdir(path.join(proc, '14'));
    await writeFile(path.join(proc, '14', 'stat'), '14 (chrome) S 10 1 1 0\n');
    await mkdir(path.join(proc, '14', 'smaps_rollup'));
    assert.equal(await treePssMb(10, proc), null);
    assert.equal(await treePssMb(10, path.join(proc, 'missing')), null);
    // The same holds for a process whose parent cannot be read: it may belong to the tree.
    await rm(path.join(proc, '14'), {recursive: true});
    assert.equal(await treePssMb(10, proc), 3.5);
    await mkdir(path.join(proc, '15', 'stat'), {recursive: true});
    assert.equal(await treePssMb(10, proc), null);

    // Trials without memory keep their timings, and the table says n/a.
    const rows = summary([trial(2, 1, {cold: load(2, {peak_pss_mb: null, added_pss_mb: null})})]);
    const cold = rows.find(row => row.phase === 'cold');
    assert.deepEqual([cold.peak_pss_mb, cold.added_pss_mb, cold.populated_ms.median], [null, null, 100]);
    const table = markdown({summary: [cold]});
    assert.match(table, /\| n\/a \| n\/a \|\n/);
    // Every table carries the limit of its memory columns: a missed process lowers the peak,
    // and at the baseline it raises the difference, so neither is called a bound.
    assert.match(table, /\n\nMemory is read every 100 ms[^\n]*can miss[^\n]*added memory[^\n]*too low or too high\.\n$/);
    assert.doesNotMatch(table, /lower bound/);
});

test('the DevTools address is read only once its line is complete', async t => {
    const top = await scratch(t);
    const chrome = path.join(top, 'chrome');
    await writeFile(chrome, ['#!/bin/sh', 'printf "DevTools listening on ws://127.0.0.1:" >&2', 'sleep 0.5',
        'echo "9222/devtools/browser/abc" >&2', 'exec sleep 60', ''].join('\n'), {mode: 0o755});
    const started = await launch(chrome, [], path.join(top, 'profile'), 5000);
    try {
        assert.equal(started.address, 'ws://127.0.0.1:9222/devtools/browser/abc');
    } finally {
        await started.stop();
    }
});

/// Run the script against a stand-in Chrome. Returns its exit, what it printed and what is
/// left in its temporary folder.
async function runWithChrome(t, env, extra = [], signal = null) {
    const top = await scratch(t);
    const tmp = path.join(top, 'tmp'), dist = path.join(top, 'web'), out = path.join(top, 'out.json');
    await mkdir(tmp);
    await mkdir(dist);
    const chrome = path.join(top, 'chrome');
    await writeFile(chrome, ['#!/bin/sh', 'echo $$ > "$FAKE_PID"', '[ -n "$FAKE_ADDRESS" ] && echo "DevTools listening on $FAKE_ADDRESS" >&2',
        '[ -n "$FAKE_CRASH" ] && kill -ABRT $$', '[ -n "$FAKE_IGNORE_TERM" ] && trap "" TERM', '[ -n "$FAKE_HANG" ] && exec sleep 60', 'exit 3', ''].join('\n'), {mode: 0o755});
    const args = [SCRIPT, '--chrome', chrome, '--dist', dist, '--board', `distinct=${await fixture(top)}`, '--machine', 'test', '--out', out, ...extra];
    const exit = await new Promise(resolve => {
        const child = spawn(process.execPath, args, {env: {...process.env, TMPDIR: tmp, FAKE_PID: path.join(top, 'pid'), ...env}, stdio: ['ignore', 'ignore', 'pipe']});
        let log = '';
        child.stderr.on('data', chunk => { log += chunk; });
        const timer = setTimeout(() => child.kill('SIGKILL'), 20000);
        // Signal the run once the stand-in Chrome has started and the run waits on it. A run
        // that ends first, with or without a stand-in, ends the wait.
        let ended = false;
        const signalled = signal ? (async () => {
            while (!ended && !(await readFile(path.join(top, 'pid'), 'utf8').catch(() => ''))) await sleep(25);
            for (const deadline = Date.now() + 500; !ended && Date.now() < deadline;) await sleep(25);
            if (!ended) child.kill(signal);
        })() : Promise.resolve();
        child.on('exit', async (code, signal) => {
            clearTimeout(timer);
            ended = true;
            await signalled;
            resolve({code, signal, log});
        });
    });
    const pid = Number(await readFile(path.join(top, 'pid'), 'utf8'));
    let running = true;
    try { process.kill(pid, 0); } catch { running = false; }
    const report = await readFile(out, 'utf8').then(JSON.parse, () => null);
    return {...exit, running, left: await readdir(tmp), report};
}

test('a Chrome that exits before it is ready leaves nothing running or on disk', async t => {
    const run = await runWithChrome(t, {});
    assert.deepEqual([run.code, run.signal, run.running, run.left], [2, null, false, []], run.log);
    assert.match(run.log, /Chrome exited with 3/);
});

test('a Chrome that a signal ends before it is ready is reported with that signal', async t => {
    const run = await runWithChrome(t, {FAKE_CRASH: '1'});
    assert.deepEqual([run.code, run.signal, run.running, run.left], [2, null, false, []], run.log);
    assert.match(run.log, /Chrome exited with SIGABRT/);
});

test('a Chrome that never becomes ready is stopped at the timeout', async t => {
    const run = await runWithChrome(t, {FAKE_HANG: '1'}, ['--timeout-ms', '1000']);
    assert.deepEqual([run.code, run.signal, run.running, run.left], [2, null, false, []], run.log);
    assert.match(run.log, /Chrome did not start/);
});

test('a Chrome that ignores SIGTERM is killed after a grace period', async t => {
    const started = Date.now();
    const run = await runWithChrome(t, {FAKE_HANG: '1', FAKE_IGNORE_TERM: '1'}, ['--timeout-ms', '1000']);
    assert.deepEqual([run.code, run.signal, run.running, run.left], [2, null, false, []], run.log);
    assert.ok(Date.now() - started < 15000, `took ${Date.now() - started} ms`);
});

test('a Chrome that exits after it printed its address still lets the run clean up and report', async t => {
    // Accept the connection and drop it later, so Chrome has already exited when it fails.
    const sockets = [];
    const devtools = createServer(socket => { sockets.push(socket); setTimeout(() => socket.destroy(), 500); });
    await new Promise(resolve => devtools.listen(0, '127.0.0.1', resolve));
    t.after(() => { for (const socket of sockets) socket.destroy(); devtools.close(); });
    const run = await runWithChrome(t, {FAKE_ADDRESS: `ws://127.0.0.1:${devtools.address().port}/devtools/browser/x`});
    assert.deepEqual([run.code, run.signal, run.running, run.left], [1, null, false, []], run.log);
    assert.match(run.report.failure, /could not connect to Chrome/);
    assert.deepEqual(run.report.boards.map(board => board.models), [12]);
});

test('a run stopped by a signal stops Chrome and removes its files', async t => {
    const sockets = [];
    const devtools = createServer(socket => { sockets.push(socket); });
    await new Promise(resolve => devtools.listen(0, '127.0.0.1', resolve));
    t.after(() => { for (const socket of sockets) socket.destroy(); devtools.close(); });
    const env = {FAKE_ADDRESS: `ws://127.0.0.1:${devtools.address().port}/devtools/browser/x`, FAKE_HANG: '1'};
    const run = await runWithChrome(t, env, [], 'SIGTERM');
    assert.deepEqual([run.code, run.signal, run.running, run.left], [143, null, false, []], run.log);
    assert.match(run.log, /RUN STOPPED: SIGTERM/);
});

// The browser run itself needs Chrome and a packaged build. These tests cover what the
// benchmark concludes from its samples, so a wrong report cannot look like a clean one.
import assert from 'node:assert/strict';
import test from 'node:test';
import {check, frameIntervals, markdown, parseArgs, summarize, summary} from '../tools/performance/step_imports.mjs';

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
    assert.deepEqual([options.imports, options.trials, options.chromeArgs], [[2, 8], 3, ['--use-angle=swiftshader']]);
    assert.deepEqual(options.boards, [{name: 'distinct', file: 'a.json'}]);
    assert.deepEqual(parseArgs(base).imports, [2, 4, 8]);
    assert.throws(() => parseArgs(base.slice(2)), /--chrome is required/);
    assert.throws(() => parseArgs(base.slice(0, 8)), /--board/);
    assert.throws(() => parseArgs([...base, '--imports', '2,9']), /1 to 8/);
    assert.throws(() => parseArgs([...base, '--trials', '0']), /--trials/);
    assert.throws(() => parseArgs([...base, '--board', 'nofile']), /NAME=ARTIFACT/);
    assert.throws(() => parseArgs([...base, '--fast']), /unknown argument/);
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

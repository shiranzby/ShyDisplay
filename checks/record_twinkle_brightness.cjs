// Records boundaries of the pinned Twinkle Tray main process without Electron
// or display hardware. The source functions come directly from the Git blobs.
const { execFileSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const { writeFileSync } = require('node:fs');
const vm = require('node:vm');
const assert = require('node:assert/strict');

const revision = '0ffa0ac5aa5af31affee69dd18796d6897646a07';
const [checkout, output] = process.argv.slice(2);
if (!checkout || !output) {
    throw new Error('Usage: node record_twinkle_brightness.cjs <upstream checkout> <output JSON>');
}
const gitBlob = (path) => execFileSync('git', ['-C', checkout, 'show', `${revision}:${path}`]);
const main = gitBlob('src/electron.js');
const utils = gitBlob('src/Utils.js');
const source = main.toString('utf8');

function declaration(text, name) {
    const begin = text.indexOf(`\nfunction ${name}(`);
    const end = text.indexOf('\n}', begin);
    assert(begin >= 0 && end > begin, `Missing upstream function ${name}`);
    return text.slice(begin, end + 2);
}

const begin = source.indexOf('\nlet updateBrightnessTimeout = false');
const end = source.indexOf('\nfunction normalizeBrightness(', begin);
assert(begin >= 0 && end > begin, 'Missing upstream dispatch section');
const upstream = new vm.Script([
    declaration(utils.toString('utf8'), 'getCalibratedValue'),
    'const Utils = {getCalibratedValue};',
    declaration(source, 'minMax'),
    declaration(source, 'shouldSkipDisplay'),
    declaration(source, 'normalizeBrightness'),
    declaration(source, 'setTrayPercent'),
    source.slice(begin, end),
    '({updateBrightness, updateBrightnessThrottle, updateAllBrightness,',
    '  state: () => ({ignoreBrightnessEvent, currentTransition})})',
].join('\n'), { filename: `${revision}:src/electron.js` });

const ids = ['device#external-a', 'device#external-b', 'device#internal', 'device#studio'];
function monitor(index, type, brightness, brightnessMax = 100) {
    return {
        id: ids[index], key: `monitor-${index}`, type, brightness, brightnessRaw: brightness,
        brightnessMax, min: 0, max: 100, calibration: [], hdr: 'inactive', sdrLevel: 30,
        hwid: ['DISPLAY', `MODEL${index}`, 'INSTANCE'], features: {},
    };
}
const defaults = () => [
    {
        ...monitor(0, 'ddcci', 15, 200),
        min: 20,
        max: 80,
        calibration: [{ input: 50, output: 70 }],
        features: { '0x12': [50, 100] },
    },
    monitor(1, 'ddcci', 75),
    monitor(2, 'wmi', 35),
    monitor(3, 'studio-display', 45, 180),
];

function run({ name, steps, until = 0, settings = {}, displays = defaults(), idle = false, blocked = false }) {
    let now = 0;
    let nextId = 2;
    const timers = new Map();
    const events = [];
    const monitors = Object.fromEntries(displays.map((device, index) => [index, device]));
    const record = (event, detail) => events.push({ at: now, event, detail: structuredClone(detail) });
    const sandbox = {
        monitors,
        settings: { updateInterval: 100, ...settings },
        isWindowsUserIdle: idle,
        displaysMayBeIdleBlocks: blocked ? ['fixture'] : [],
        monitorRules: { skipReapply: blocked ? ['MODEL0'] : [] },
        currentTransition: 1,
        monitorsThread: { send: (msg) => record('worker', msg) },
        sendToAllWindows: (topic, snapshot) => record('broadcast', { topic, snapshot }),
        updateKnownDisplays: () => record('known-displays', monitors),
        tray: { setToolTip: (text) => record('tooltip', text) },
        isDev: false,
        Date: { now: () => now },
        setTimeout: (fn, delay) => {
            const id = nextId++;
            timers.set(id, { fn, due: now + delay });
            record('timer-start', { id, due: now + delay });
            return id;
        },
        clearTimeout: (id) => {
            timers.delete(id);
            record('timer-cancel', id);
        },
        clearInterval: (id) => record('transition-cancel', id),
        console: { log: () => {}, error: (...args) => record('error', args.map(String)) },
        debug: { error: (...args) => record('error', args.map(String)) },
    };
    const api = upstream.runInNewContext(sandbox);
    function advance(target) {
        assert(target >= now, 'Replay time must be monotonic');
        for (;;) {
            const next = [...timers].sort((a, b) => a[1].due - b[1].due)[0];
            if (!next || next[1].due > target) break;
            const [id, { fn, due }] = next;
            timers.delete(id);
            now = due;
            record('timer-fired', id);
            fn();
        }
        now = target;
    }
    const returns = [];
    const initial = structuredClone(monitors);
    for (const [at, handler, ...args] of steps) {
        advance(at);
        returns.push(api[handler](...args) ?? null);
    }
    advance(until);
    return { name, input: { settings, initial, idle, blocked, steps, until }, returns, events, final: { monitors, ...api.state() } };
}

const direct = 'updateBrightness';
const throttled = 'updateBrightnessThrottle';
const group = 'updateAllBrightness';
const id = ids[0];
const routing = [
    ['calibrated_ddc', [[0, direct, id, 25]]],
    ['uncapped_ddc', [[0, direct, id, 25, false]]],
    ['external_zero', [[0, direct, ids[1], 0]]],
    ['numeric_lookup', [[0, direct, 2, 20]], 500],
    ['wmi_event_suppression', [[0, direct, ids[2], 20], [300, direct, ids[2], 60]], 800],
    ['studio_display', [[0, direct, ids[3], 50]]],
    ['vcp_numeric_lookup', [[0, direct, id, 40, true, 18]]],
    ['explicit_sdr', [[0, direct, id, 10, true, 'sdr']]],
    ['unknown_monitor', [[0, direct, 'missing', 60]]],
    ['ambiguous_prefix', [[0, direct, 'device#external', 50]]],
].map(([name, steps, until]) => ({ name, steps, until }));
const fixtures = [
    ...routing,
    { name: 'idle', idle: true, steps: [[0, direct, id, 50]] },
    { name: 'hidden', settings: { hideDisplays: { 'monitor-0': true } }, steps: [[0, direct, id, 50]] },
    { name: 'reapply_exclusion', blocked: true, steps: [[0, direct, id, 50]] },
    { name: 'preserve_transition', steps: [[0, direct, id, 50, true, 'brightness', false]] },
    {
        name: 'hdr_sdr_main',
        displays: defaults().map((display, index) => index === 0 ? { ...display, hdr: 'active' } : display),
        settings: { sdrAsMainSliderDisplays: { 'monitor-0': true } },
        steps: [[0, direct, id, 55]],
    },
    {
        name: 'linked_vcp_shares_device_queue_slot',
        settings: { monitorFeatures: { MODEL0: { '0x12': true } }, monitorFeaturesSettings: {
            MODEL0: { '0x12': { linked: true, min: 10, max: 60, maxVisual: 80 } },
        } },
        steps: [[0, throttled, id, 65], [20, throttled, id, 100]],
        until: 200,
    },
    {
        name: 'independent_devices_and_tail',
        steps: [[0, throttled, id, 20], [10, throttled, ids[1], 40],
            [11, throttled, id, 40], [25, throttled, id, 60], [43, throttled, ids[2], 33]],
        until: 750,
    },
    {
        name: 'linked_zero_offset',
        settings: { linkedLevelsActive: true },
        steps: [[0, group, -15, 'offset']],
        until: 600,
    },
];
const traces = fixtures.map(run);
const workerEvents = (name) => traces.find((trace) => trace.name === name).events
    .filter((event) => event.event === 'worker');
const worker = (name) => workerEvents(name).map((event) => event.detail);
assert.deepEqual(worker('calibrated_ddc')[0], { type: 'brightness', brightness: 90, id });
assert.deepEqual(worker('numeric_lookup'), [{ type: 'brightness', brightness: 20 }]);
assert.deepEqual(worker('hdr_sdr_main'), [{ type: 'sdr', brightness: 55, id }]);
assert.deepEqual(worker('linked_vcp_shares_device_queue_slot'), [
    { type: 'brightness', brightness: 146, id },
    { type: 'brightness', brightness: 160, id },
    { type: 'vcp', monitor: 'DISPLAY#MODEL0#INSTANCE', code: 18, value: 60 },
]);
assert.deepEqual(workerEvents('independent_devices_and_tail').map(({ at }) => at),
    [0, 10, 43, 111, 111, 111]);
assert.deepEqual(worker('linked_zero_offset').map(({ brightness }) => brightness),
    [40, 60, 60, 108]);
for (const name of ['idle', 'hidden', 'unknown_monitor', 'reapply_exclusion']) assert.equal(worker(name).length, 0);
assert(traces.every((trace) => !trace.events.some((event) => event.event === 'error')));

const sha256 = (bytes) => createHash('sha256').update(bytes).digest('hex');
const report = {
    revision,
    sources: { 'src/electron.js': sha256(main), 'src/Utils.js': sha256(utils) },
    mocked: ['worker transport', 'tray', 'renderer transport', 'known displays persistence', 'clock'],
    traces,
};
writeFileSync(output, `${JSON.stringify(report, null, 2)}\n`);
console.log(`Recorded ${traces.length} main-process scenarios from ${revision}`);

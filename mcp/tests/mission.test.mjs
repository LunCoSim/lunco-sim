import test from 'node:test';
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { createServer } from 'node:http';
import { fileURLToPath } from 'node:url';
import { spawnSync } from 'node:child_process';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';

const entry = fileURLToPath(new URL('../src/mission.js', import.meta.url));
const host = '127.0.0.1';

// Exercise the real stdio boundary. Only the simulator transport is substituted.
async function mission(t, respond) {
  const calls = [];
  const api = createServer(async (req, res) => {
    let body = '';
    for await (const chunk of req) body += chunk;
    const request = JSON.parse(body);
    calls.push(request);
    const data = await respond(request, res);
    if (!res.writableEnded) res.end(JSON.stringify({ data }));
  });
  api.listen(0, host);
  await once(api, 'listening');
  const client = new Client({ name: 'mission-test', version: '1' });
  t.after(async () => {
    await client.close();
    api.close();
  });
  await client.connect(new StdioClientTransport({
    command: process.execPath, args: [entry],
    env: { LUNCO_API_HOST: host, LUNCO_API_PORT: String(api.address().port) },
  }));
  const call = (name, args = {}) => client.callTool({ name, arguments: args });
  return { client, calls, call };
}

function fixture({ command, params }) {
  switch (command) {
    case 'LoadScene':
    case 'StepSimulation':
    case 'SetPorts':
    case 'CloseDocument':
      return { accepted: true };
    case 'GetReadiness': return { ready: true, world_hold: false, faulted: false };
    case 'RunRhai':
      if (params.code.includes('clock_snapshot')) return { stdout: 'true' };
      return { stdout: params.code.includes('/Thermal")') ? '2' : '1' };
    case 'ReadPortsBatch':
      return { sim_tick: 10, entities: params.targets.map(({ api_id, port_names }) => ({
        api_id, ports: port_names.map(name => ({
          name, value: name === 'battery_temp' ? 290 : 0.9,
          direction: 'in', metadata: { writable: true, range: { max: 1 } },
        })),
      })) };
    case 'CreateScratchModelicaDocument': return { doc_id: 7 };
    case 'CompileStatus': return { ast_parsed: true };
    case 'GetDocumentSource': return { generation: 1 };
    case 'RunModelicaSolve': return { experiment_id: 'trial' };
    case 'RunStatus': return { state: 'done' };
    case 'GetExperimentResult': return { times: [0], series: {}, downsampled: false };
    default: throw new Error('Unexpected API command ' + command);
  }
}

function rejected(result, pattern) {
  assert.equal(result.isError, true);
  assert.match(result.content[0].text, pattern);
}

test('mission requires an explicit IPv4 loopback endpoint', () => {
  for (const [hostname, port] of [['example.org', '4101'], [host, ''], [host, '65536'], [host, '80/path']]) {
    const run = spawnSync(process.execPath, [entry], {
      env: { LUNCO_API_HOST: hostname, LUNCO_API_PORT: port }, encoding: 'utf8',
    });
    assert.equal(run.status, 1);
    assert.match(run.stderr, /dedicated LUNCO_API_PORT/);
  }
});

test('only bounded mission tools are offered, invalid calls consume the rate budget', async t => {
  const { client, calls, call } = await mission(t, fixture);
  const { tools } = await client.listTools();
  assert.deepEqual(tools.map(tool => tool.name),
    ['load_scene', 'read_telemetry', 'drive', 'step', 'forecast_night']);
  assert.deepEqual(Object.keys(client.getServerCapabilities()), ['tools']);
  for (const [name, args] of [
    ['RunRhai', { code: 'exit()' }], ['load_scene', { path: '../other.usda' }],
    ['drive', { throttle: 1.1, steer: 0, brake: false }],
    ['drive', { throttle: 1, steer: 0, brake: true }],
    ['step', { ticks: 0 }], ['step', { ticks: 241 }], ['step', { ticks: 1.1 }],
    ['read_telemetry', { target: 20 }], ['forecast_night', { site: 'other' }],
  ]) rejected(await call(name, args), /invalid arguments|Conflicting/);
  rejected(await call('load_scene'), /Rate limit/);
  assert.equal(calls.length, 0);
});

test('load once, reject overlapping calls and constrain drive to the held rover', async t => {
  let resume;
  const gate = new Promise(resolve => { resume = resolve; });
  let started;
  const waiting = new Promise(resolve => { started = resolve; });
  const { calls, call } = await mission(t, async request => {
    if (request.command === 'LoadScene') {
      started();
      await gate;
    }
    return fixture(request);
  });
  rejected(await call('read_telemetry'), /first/);
  const load = call('load_scene');
  await waiting;
  try {
    rejected(await call('load_scene'), /busy/);
  } finally {
    resume();
  }
  assert.ok(!(await load).isError);
  rejected(await call('load_scene'), /already loaded/);
  assert.ok(!(await call('drive', { throttle: 0, steer: 0, brake: true })).isError);
  assert.equal(calls.filter(r => r.command === 'LoadScene').length, 1);
  const writes = calls.filter(r => r.command === 'SetPorts');
  assert.equal(writes.length, 1);
  assert.equal(writes[0].params.target, 1);
  assert.deepEqual(writes[0].params.writes, [
    ['program_active', 1], ['autopilot_enable', 0], ['throttle', 0], ['steer', 0], ['brake', 1],
  ]);
  rejected(await call('step', { ticks: 1 }), /Unexpected simulation tick/);
  rejected(await call('step', { ticks: 1 }), /Restart/);
  assert.equal(calls.filter(r => r.command === 'StepSimulation' && r.params.steps).length, 1);
});

test('refuse HTTP redirects and stop dispatch on a transport fault', async t => {
  const { calls, call } = await mission(t, (request, res) => {
    res.writeHead(307, { Location: '/elsewhere' }).end();
  });
  rejected(await call('load_scene'), /transport failure/);
  rejected(await call('load_scene'), /Restart/);
  assert.equal(calls.length, 1);
});

test('missing samples prevent the solver from starting', async t => {
  const { calls, call } = await mission(t, request => {
    const data = fixture(request);
    if (request.command === 'ReadPortsBatch') data.entities[1].ports[0].value = null;
    return data;
  });
  await call('load_scene');
  rejected(await call('forecast_night', { site: 'bay' }), /battery_temp/);
  assert.equal(calls.at(-1).command, 'ReadPortsBatch');
});

test('a partial forecast cannot pass, and its scratch document is closed', async t => {
  const { calls, call } = await mission(t, fixture);
  await call('load_scene');
  rejected(await call('forecast_night', { site: 'current' }), /Incomplete hourly forecast/);
  const solve = calls.find(r => r.command === 'RunModelicaSolve');
  assert.deepEqual(solve.params.parameters, { initial_soc: 0.9, initial_k: 290, stop_x: 0.9, stop_z: 0.9 });
  assert.equal(calls.at(-1).command, 'CloseDocument');
  assert.equal(calls.at(-1).params.doc_id, 7);
});

test('writable metadata and declared bounds gate commands before any write', async t => {
  const { calls, call } = await mission(t, request => {
    const data = fixture(request);
    if (request.command === 'ReadPortsBatch') {
      const axis = data.entities[0].ports.find(p => p.name === 'steer');
      axis.metadata.range = { min: -0.5 };
    }
    return data;
  });
  await call('load_scene');
  rejected(await call('drive', { throttle: 0, steer: -1, brake: false }), /Unavailable input steer/);
  assert.ok(!calls.some(r => r.command === 'SetPorts'));
});

test('the per-session forecast budget bounds solver work', async t => {
  const { calls, call } = await mission(t, request => {
    if (request.command !== 'GetExperimentResult') return fixture(request);
    const times = Array.from({ length: 355 }, (_, i) => i * 3600);
    const sample = value => times.map(() => value);
    return { times, downsampled: false, series: {
      soc: sample(0.9), temperature_k: sample(290), in_bay: sample(0), within_limits: sample(1),
    } };
  });
  await call('load_scene');
  for (let i = 0; i < 4; i++) assert.ok(!(await call('forecast_night', { site: 'current' })).isError);
  rejected(await call('forecast_night', { site: 'current' }), /budget exhausted/);
  assert.equal(calls.filter(r => r.command === 'RunModelicaSolve').length, 4);
});

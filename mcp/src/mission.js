/**
 * Restricted stdio entry point. The operator owns a dedicated simulator.
 * Do not import the general development server or expose its command registry.
 */
import { readFile } from 'node:fs/promises';
import { setTimeout as delay } from 'node:timers/promises';
import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import { CallToolRequestSchema, ListToolsRequestSchema } from '@modelcontextprotocol/sdk/types.js';
import { AjvJsonSchemaValidator } from '@modelcontextprotocol/sdk/validation/ajv';
import { executeCommand } from './api.js';

const { LUNCO_API_HOST: host, LUNCO_API_PORT: port } = process.env;
if (host !== '127.0.0.1' || !/^[1-9]\d{0,4}$/.test(port) || Number(port) > 65535) {
  throw new Error('Set LUNCO_API_HOST=127.0.0.1 and an explicit dedicated LUNCO_API_PORT.');
}

const scene = 'lunco://scenes/tests/thermal_with_battery.usda';
const rover = '/ThermalWithBatteryTest/Rover';
const model = await readFile(new URL('./LunarNight.mo', import.meta.url), 'utf8');
const controls = ['program_active', 'autopilot_enable', 'throttle', 'steer', 'brake'];
let targets;
let forecasts = 0;

class MissionError extends Error {}

function requireState(ok, message) {
  if (!ok) throw new MissionError(message);
}

async function command(name, params = {}) {
  // Never send upstream diagnostics, filesystem paths or arbitrary text to the agent.
  const reply = await executeCommand(name, params, {
    redirect: 'error', signal: AbortSignal.timeout(15000),
  })
    .catch(() => { throw new MissionError(name + ' transport failure'); });
  requireState(!reply.error && reply.data != null && reply.data.accepted !== false, name + ' rejected');
  return reply.data;
}

async function waitFor(read, complete) {
  const end = performance.now() + 20000;
  do {
    const value = await read();
    if (complete(value)) return value;
    await delay(80);
  } while (performance.now() < end);
  throw new MissionError('Simulator did not settle in time');
}

async function entity(path) {
  // Only constant paths from the trusted scene profile reach the interpreter.
  const { stdout } = await command('RunRhai', { code: 'find_path("' + path + '")' });
  const id = Number(stdout);
  requireState(Number.isSafeInteger(id) && id > 0, 'Missing mission entity');
  return id;
}

async function load() {
  await command('LoadScene', { path: scene, root_prim: '' });
  await waitFor(() => command('GetReadiness'), state => {
    requireState(state.faulted === false, 'Scene fault');
    return state.ready === true && state.world_hold === false;
  });
  await command('StepSimulation', { hold: true });
  targets = [
    { api_id: await entity(rover), port_names: ['position_x', 'position_z', 'velocity_x',
      'velocity_z', 'soc', 'battery_discharge_power', 'motor_electrical_power'] },
    { api_id: await entity(rover + '/Thermal'),
      port_names: ['battery_temp', 'motor_temp_left', 'motor_temp_right'] },
  ];
  await waitFor(heldAndIdle, idle => idle);
  return { scene, held: true };
}

async function telemetry() {
  const { sim_tick, entities } = await command('ReadPortsBatch', { targets });
  requireState(Number.isSafeInteger(sim_tick) && sim_tick >= 0, 'Missing simulation tick');
  const snapshot = { sim_tick };
  for (const { api_id, port_names } of targets) {
    const rows = entities.filter(e => e.api_id === api_id);
    requireState(rows.length === 1, 'Missing or ambiguous mission entity');
    for (const name of port_names) {
      const samples = rows[0].ports.filter(p => p.name === name);
      requireState(samples.length === 1 && Number.isFinite(samples[0].value),
        'Missing or ambiguous sample for ' + name);
      snapshot[name] = samples[0].value;
    }
  }
  requireState(snapshot.soc >= 0 && snapshot.soc <= 1 && snapshot.battery_temp > 0,
    'Invalid battery state');
  return snapshot;
}

async function heldAndIdle() {
  const { stdout } = await command('RunRhai', {
    code: 'let c = clock_snapshot(); c.manual_simulation_hold && c.queued_simulation_steps == 0 && !c.simulation_cycle_active',
  });
  requireState(stdout === 'true' || stdout === 'false', 'Invalid mission clock');
  return stdout === 'true';
}

async function step({ ticks }) {
  const start = (await telemetry()).sim_tick;
  await command('StepSimulation', { steps: ticks });
  await waitFor(heldAndIdle, idle => idle);
  const end = await telemetry();
  requireState(end.sim_tick === start + ticks, 'Unexpected simulation tick');
  return end;
}

async function drive({ throttle, steer, brake }) {
  const target = targets[0].api_id;
  const { entities } = await command('ReadPortsBatch', {
    targets: [{ api_id: target, port_names: controls, direction: 'in' }],
  });
  const values = { program_active: 1, autopilot_enable: 0, throttle, steer, brake: Number(brake) };
  const writes = controls.map(name => [name, values[name]]);
  requireState(entities.length === 1 && entities[0].api_id === target, 'Invalid control target');
  for (const [name, value] of writes) {
    const inputs = entities[0].ports.filter(p => p.name === name && p.direction === 'in'
      && p.metadata.writable === true);
    requireState(inputs.length > 0 && inputs.every(({ metadata: { range } }) =>
      (range?.min == null || value >= range.min) && (range?.max == null || value <= range.max)),
      'Unavailable input ' + name);
  }
  await command('SetPorts', { target, producer_id: process.pid, writes });
  return { throttle, steer, brake };
}

const hours = 354;
const variables = ['soc', 'temperature_k', 'in_bay', 'within_limits'];

async function forecast({ site }) {
  const state = await telemetry();
  const here = site === 'current';
  const parameters = {
    initial_soc: state.soc, initial_k: state.battery_temp,
    stop_x: here ? state.position_x : 0, stop_z: here ? state.position_z : -5,
  };
  const { doc_id } = await command('CreateScratchModelicaDocument',
    { name: 'LunarNight', source: model });
  requireState(Number.isSafeInteger(doc_id) && doc_id > 0, 'Invalid scratch document');
  let pending;
  try {
    await waitFor(() => command('CompileStatus', { doc_id }), status => {
      requireState(!status.error_message, 'Night model failed to parse');
      return status.ast_parsed;
    });
    const { generation } = await command('GetDocumentSource', { doc_id });
    const { experiment_id } = await command('RunModelicaSolve', {
      doc_id, class: 'LunarNight', source_generation: generation, parameters,
      t_start: 0, t_end: hours * 3600, dt: 3600, label: 'Parked rover at lunar night',
    });
    requireState(typeof experiment_id === 'string' && experiment_id.length > 0, 'Invalid experiment');
    pending = experiment_id;
    await waitFor(() => command('RunStatus', { experiment_id }), status => {
      if (['failed', 'cancelled', 'done'].includes(status.state)) pending = undefined;
      requireState(!['failed', 'cancelled'].includes(status.state), 'Night solve failed');
      return status.state === 'done';
    });
    const { times, series, downsampled } = await command('GetExperimentResult', {
      experiment_id, variables, max_points: hours + 1,
    });
    requireState(downsampled === false && times.length === hours + 1 && times.every((t, i) => t === i * 3600)
      && variables.every(key => series[key]?.length === times.length
        && series[key].every(Number.isFinite)), 'Incomplete hourly forecast');
    requireState(Math.abs(series.soc[0] - state.soc) < 1e-8
      && Math.abs(series.temperature_k[0] - state.battery_temp) < 1e-6,
      'Forecast did not start at the measured battery state');
    return {
      site, sim_tick: state.sim_tick, hours, sheltered: series.in_bay[0] === 1,
      final_soc: series.soc.at(-1), min_k: Math.min(...series.temperature_k),
      max_k: Math.max(...series.temperature_k), survives: series.within_limits.every(v => v === 1),
    };
  } finally {
    try {
      if (pending) await command('CancelExperiment', { experiment_id: pending, all: false });
    } finally {
      await command('CloseDocument', { doc_id });
    }
  }
}

const validator = new AjvJsonSchemaValidator();
const tools = [];
const handlers = new Map();
function register(name, description, run, properties = {}) {
  const inputSchema = { type: 'object', additionalProperties: false, properties,
    required: Object.keys(properties) };
  tools.push({ name, description, inputSchema });
  handlers.set(name, { run, validate: validator.getValidator(inputSchema) });
}

const axis = { type: 'number', minimum: -1, maximum: 1 };
register('load_scene', 'Load the battery and thermal rover once and hold fixed cycles.', load);
register('read_telemetry', 'Read X/Z (m), velocities (m/s), SOC (fraction), power (W) and temperatures (K).', telemetry);
register('drive', 'Set rover inputs for subsequent steps. Braking requires both axes at zero.', drive,
  { throttle: axis, steer: axis, brake: { type: 'boolean' } });
register('step', 'Advance exact fixed ticks and return telemetry.', step,
  { ticks: { type: 'integer', minimum: 1, maximum: 240 } });
register('forecast_night', 'Forecast 354 h parked here or at the assumed warm bay (0, -5 m) using current charge and temperature.', forecast,
  { site: { type: 'string', enum: ['current', 'bay'] } });

const server = new Server({ name: 'lunco-mission', version: '0.6.0' }, { capabilities: { tools: {} } });
const recent = [];
function admit() {
  const now = performance.now();
  while (recent.length && recent[0] <= now - 1000) recent.shift();
  requireState(recent.length < 10, 'Rate limit: 10 requests per second');
  recent.push(now);
}

let busy = false;
let faulted = false;
server.setRequestHandler(ListToolsRequestSchema, () => {
  admit();
  return { tools };
});

server.setRequestHandler(CallToolRequestSchema, async ({ params }) => {
  try {
    admit();
    requireState(!busy && !faulted, faulted ? 'Restart the dedicated session' : 'Mission busy');
    const handler = handlers.get(params.name);
    const args = params.arguments ?? {};
    requireState(handler && handler.validate(args).valid, 'Unknown tool or invalid arguments');
    requireState(!args.brake || (args.throttle === 0 && args.steer === 0), 'Conflicting controls');
    requireState(params.name === 'load_scene' ? !targets : !!targets,
      targets ? 'Scene already loaded' : 'Load the mission scene first');
    if (params.name === 'forecast_night') {
      requireState(forecasts < 4, 'Forecast budget exhausted');
      forecasts++;
    }
    busy = true;
    try {
      if (targets) requireState(await heldAndIdle(), 'Mission clock is not exclusively held');
      const result = await handler.run(args);
      return { content: [{ type: 'text', text: JSON.stringify(result) }] };
    } catch (error) {
      faulted = true;
      throw error;
    } finally {
      busy = false;
    }
  } catch (error) {
    const text = error instanceof MissionError ? error.message : 'Invalid simulator response';
    return { isError: true, content: [{ type: 'text', text }] };
  }
});

await server.connect(new StdioServerTransport());

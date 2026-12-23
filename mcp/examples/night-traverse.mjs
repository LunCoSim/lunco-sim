// A deterministic MCP client that uses only the five mission tools.
import { fileURLToPath } from 'node:url';
import { setTimeout as delay } from 'node:timers/promises';
import { Client } from '@modelcontextprotocol/sdk/client/index.js';
import { StdioClientTransport } from '@modelcontextprotocol/sdk/client/stdio.js';

const client = new Client({ name: 'night-traverse', version: '1.0.0' });
const server = new StdioClientTransport({
  command: process.execPath,
  args: [fileURLToPath(new URL('../src/mission.js', import.meta.url))],
  env: { LUNCO_API_HOST: process.env.LUNCO_API_HOST, LUNCO_API_PORT: process.env.LUNCO_API_PORT },
});

async function call(name, args = {}) {
  await delay(110);
  const reply = await client.callTool({ name, arguments: args });
  if (reply.isError) throw new Error(reply.content[0].text);
  const value = JSON.parse(reply.content[0].text);
  console.log(name, JSON.stringify(value));
  return value;
}

try {
  await client.connect(server);
  await call('load_scene');
  await call('step', { ticks: 120 }); // Let the suspension settle.
  const start = await call('read_telemetry');
  const stay = await call('forecast_night', { site: 'current' });
  if (stay.survives || stay.sheltered) throw new Error('Expected an exposed, unsafe start');

  const destination = await call('forecast_night', { site: 'bay' });
  if (!destination.survives || !destination.sheltered) throw new Error('No viable destination');
  await call('drive', { throttle: 0.7, steer: 0, brake: false });
  const moving = await call('step', { ticks: 120 });
  await call('drive', { throttle: 0, steer: 0, brake: true });
  const stop = await call('step', { ticks: 240 });
  if (!(moving.position_z < start.position_z && moving.battery_discharge_power > 0
    && moving.soc < start.soc && Math.hypot(stop.velocity_x, stop.velocity_z) < 0.05)) {
    throw new Error('Traverse or braking check failed');
  }

  // Account for actual travel cost and final position before accepting the plan.
  const night = await call('forecast_night', { site: 'current' });
  if (!night.sheltered || !night.survives || night.sim_tick !== stop.sim_tick) {
    throw new Error('No safe overnight stop at measured arrival');
  }
  console.log('PASS: parked in the assumed shelter, all hourly samples within limits over 354 h');
} finally {
  await client.close();
}

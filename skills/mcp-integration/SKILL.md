---
name: mcp-integration
description: >
  Install, register, test or troubleshoot the LunCoSim MCP server and the skills it
  serves. Use for "connect Claude, Cursor or Codex to LunCoSim", "MCP cannot reach the
  simulator", missing MCP tools or skills, packaging the npm server, or giving an agent
  the restricted rover mission. Not for driving a running simulation (test-via-api).
---

# Connect an MCP host

Read [`mcp/README.md`](../../mcp/README.md) for the configuration, tool list and host
examples. The server speaks stdio and connects to a simulator that already runs. It never
starts, rebuilds or replaces one.

## Connect

1. Start your own session, `"$LUNCOSIM_BIN" --api 4101`, and wait until
   `curl -s http://127.0.0.1:4101/api/ready` reports ready.
2. Register `npx @lunco/mcp-server` in the host. In a checkout, `.mcp.json` does this.
   Set `LUNCO_API_PORT` when the port is not 4101, and `LUNCO_API_HOST` for another
   computer.
3. Call `list_skills`, then `read_skill(name)`, for the workflow; use the simulation
   tools for the live application. Skills work without a simulator.

## If it fails

| Symptom | Check |
|---|---|
| Only the static tools appear | No simulator answered when the server started: check the port and `/api/ready`, then restart the server |
| Commands reach the wrong scene | `LUNCO_API_PORT` points at another agent's session |
| A skill is missing | The npm package carries the skills of its release; use the checkout's server for newer ones |

## Restricted rover mission

For an untrusted mission agent, expose **only** `node mcp/src/mission.js`, with one
dedicated headless session on a loopback address and an explicit port. Isolate the
simulator API from the agent. Follow the
[lunar traverse procedure](../../mcp/README.md#restricted-lunar-traverse): check that the
exposed stop fails and that the arrival passes the hourly power and thermal checks, then
end the held session through its own API. The general server is not a safe replacement.

## Change the package

```bash
npm --prefix mcp test
cd mcp && npm pack --dry-run     # must list skills/*/SKILL.md, src/mission.js, src/LunarNight.mo
```

`prepack` copies the validated `skills/` folder into the package. Test the skill tools
without a simulator and the simulation tools with one.

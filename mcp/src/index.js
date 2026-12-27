#!/usr/bin/env node
/**
 * LunCoSim MCP Server
 *
 * Exposes LunCoSim simulation commands as MCP tools for AI agent integration.
 * Dynamic tools are generated from the API schema on startup.
 *
 * Usage:
 *   npx @lunco/mcp-server                    # Use default localhost:4101
 *   LUNCO_API_HOST=192.168.1.100 LUNCO_API_PORT=8080 npx @lunco/mcp-server
 */

import { Server } from '@modelcontextprotocol/sdk/server/index.js';
import { StdioServerTransport } from '@modelcontextprotocol/sdk/server/stdio.js';
import {
  CallToolRequestSchema,
  ListToolsRequestSchema,
  ListResourcesRequestSchema,
  ListResourceTemplatesRequestSchema,
  ReadResourceRequestSchema,
  ListPromptsRequestSchema,
  GetPromptRequestSchema,
} from '@modelcontextprotocol/sdk/types.js';
import { writeFile, mkdir } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import {
  apiRequest,
  executeCommand,
  discoverSchema,
  listEntities,
  queryEntity,
  captureScreenshot,
} from './api.js';
import { listSkills, readSkill } from './skills.js';

const SERVER_NAME = 'lunco-mcp-server';
const SERVER_VERSION = '0.6.0';
// The stdio MCP process is one stable producer for the lifetime of its
// connection. Live Modelica input captures require caller identity.
const SESSION_INPUT_PRODUCER_ID = process.pid;

// MCP Server instance
const server = new Server(
  {
    name: SERVER_NAME,
    version: SERVER_VERSION,
  },
  {
    capabilities: {
      tools: {},
      resources: {},
      prompts: {},
    },
  }
);

// Static tools (always available)
const STATIC_TOOLS = [
  {
    name: 'discover_schema',
    description: 'Discover all available LunCoSim commands and their parameters. Call this to get an up-to-date list of all commands the simulation supports.',
    inputSchema: {
      type: 'object',
      properties: {},
    },
  },
  {
    name: 'list_entities',
    description: 'List all entities currently in the simulation (rovers, planets, vessels, etc.). Returns entity IDs, names, and types.',
    inputSchema: {
      type: 'object',
      properties: {},
    },
  },
  {
    name: 'query_entity',
    description: 'Get detailed information about a specific entity by its API ID.',
    inputSchema: {
      type: 'object',
      properties: {
        id: {
          type: 'integer',
          description: 'The entity api_id (numeric, as returned by list_entities).',
        },
      },
      required: ['id'],
    },
  },
  {
    name: 'capture_screenshot',
    description: 'Capture a screenshot of the current simulation view. By default returns the PNG as an inline image. If `path` is given, writes the PNG to that file (resolved against the server cwd) and returns the absolute path instead. If `return_base64` is true, also returns the raw base64 string as text content (useful for piping to a file via the agent).',
    inputSchema: {
      type: 'object',
      properties: {
        path: {
          type: 'string',
          description: 'Optional file path to save the PNG to. Relative paths resolve against the server cwd. Parent directories are created automatically.',
        },
        return_base64: {
          type: 'boolean',
          description: 'If true, return the PNG bytes as a base64 text block in addition to the inline image. Default false.',
          default: false,
        },
      },
    },
  },
  {
    name: 'execute_command',
    description: 'Execute any LunCoSim command by name with JSON parameters. Use this as a fallback for commands not yet registered as typed tools, or for dynamic command execution.',
    inputSchema: {
      type: 'object',
      properties: {
        command: {
          type: 'string',
          description: 'The command name (e.g. "DriveRover", "SpawnEntity")',
        },
        params: {
          type: 'object',
          description: 'Command parameters as a JSON object',
          default: {},
        },
      },
      required: ['command'],
    },
  },
  {
    name: 'list_skills',
    description: 'List the portable LunCoSim skill runbooks bundled with this MCP server. Use this before declaring a workflow unavailable; the catalog works without a running simulation API.',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'read_skill',
    description: 'Read one portable LunCoSim skill by its exact name from the bundled Markdown catalog. Call list_skills first, then use the returned name.',
    inputSchema: {
      type: 'object',
      properties: {
        name: { type: 'string', description: 'Exact skill name returned by list_skills.' },
      },
      required: ['name'],
    },
  },
  // ── Model source listing (spec 032) ────────────────────────────────────
  {
    name: 'list_bundled',
    description: 'List embedded LunCoSim example models (assets/models/*.mo). Returns each entry with `filename`, `tagline`, and a `bundled://` URI suitable for `open_uri`. Always reachable, no pagination.',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'list_open_documents',
    description: 'List every document currently open in the workspace — Modelica, USD, SysML, mission, or any future kind. Returns `doc_id`, `title`, `kind`, `origin` (file vs untitled), and `active` flag. Use this to decide whether to focus an existing tab or open something new.',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'list_twin',
    description: 'List files in the currently-open Twin folder. Returns `{open: false}` when no Twin is open. Otherwise returns `{root, files, total}` with each file carrying a relative path, absolute path, and kind label (e.g. `document/modelica`, `file_reference`). Supports pagination via `limit` + `offset`.',
    inputSchema: {
      type: 'object',
      properties: {
        limit: { type: 'integer', description: 'Max files to return (omit for all).' },
        offset: { type: 'integer', description: 'Index of the first file to return (default 0).' },
      },
    },
  },
  {
    name: 'list_library',
    description: 'List classes from the admitted Modelica source libraries with cursor-based pagination and filters. Use a qualified-name prefix to narrow the result. Returns `{items, count, total_matched, next_cursor}`. Pass `next_cursor` back as `cursor` for the next page.',
    inputSchema: {
      type: 'object',
      properties: {
        cursor: { type: 'string', description: 'Cursor token returned by the previous page (decimal-string offset). Omit on first call.' },
        limit: { type: 'integer', description: 'Max items per page (default 200, max 1000).' },
        filter: {
          type: 'object',
          description: 'Optional filters. Combined with AND.',
          properties: {
            prefix: { type: 'string', description: 'Qualified-name prefix, e.g. "ExampleLibrary.Controls".' },
            category: { type: 'string', description: 'Top-level package, e.g. "Controls" or "Thermal".' },
            examples_only: { type: 'boolean', description: 'When true, return only `*.Examples.*` classes.' },
          },
        },
      },
    },
  },
  // ── Live model interaction (spec 033 P1 + P2 + P3) ────────────────────
  {
    name: 'find_model',
    description: "Fuzzy search across bundled examples, admitted Modelica source libraries, the active Twin's files, and currently-open documents. Returns ranked hits with canonical URIs you can pass to `open_uri`. Scoring: 1.0 exact label, 0.9 prefix, 0.7 token-boundary, 0.5 substring, 0.3 description-only. Empty `query` is rejected.",
    inputSchema: {
      type: 'object',
      properties: {
        query: { type: 'string', description: 'Search string (case-insensitive).' },
        limit: { type: 'integer', description: 'Max hits to return (default 20, max 200).' },
      },
      required: ['query'],
    },
  },
  {
    name: 'describe_model',
    description: "Full structural picture of a Modelica class from the AST. Returns `{class_name, class_kind, extends, components, connections, inputs, parameters, outputs}`. `components` are sub-instances (the diagram boxes) with their declared types and modifications; `connections` are the wiring (`connect(a, b)` equations) as `{from, to}` dot-paths. `inputs / parameters / outputs` carry `type`, `unit`, `default`, `min`, `max`, `description`. Available before compile — comes from the AST. For multi-class docs, pass `class` (short or qualified name); default is the drilled-in class or first non-package class.",
    inputSchema: {
      type: 'object',
      properties: {
        doc: { type: 'integer', description: 'Document id from `list_open_documents`.' },
        class: { type: 'string', description: 'Optional target class. Defaults to drilled-in / first non-package class.' },
      },
      required: ['doc'],
    },
  },
  {
    name: 'snapshot_variables',
    description: 'One-shot read of current values from a running (or paused) sim. Returns `{t, parameters, inputs, variables, ...}`. Pass `names: ["valve", "thrust"]` to filter; omit for everything. Returns `compiled: false` with empty maps if the doc has no linked entity yet (compile not run).',
    inputSchema: {
      type: 'object',
      properties: {
        doc: { type: 'integer', description: 'Document id.' },
        names: {
          type: 'array',
          items: { type: 'string' },
          description: 'Optional filter — names to include (matched across parameters/inputs/variables).',
        },
      },
      required: ['doc'],
    },
  },
  {
    name: 'set_input',
    description: "Set a finite Modelica input on a live participant or editor document. Select a live participant with `target_gid` from `list_entities`, or an editor document with `doc`. Live writes require this MCP connection's stable producer identity and are admitted to the next fixed tick, returning their correlation and admission stamp. Editor-only writes apply immediately. Values are not clamped to authored port ranges; the caller applies bounds.",
    inputSchema: {
      type: 'object',
      properties: {
        doc: { type: 'integer', description: 'Editor document id (0 = active).' },
        target_gid: { type: 'integer', description: 'Stable live entity id from `list_entities`.' },
        name: { type: 'string', description: 'Input variable name (e.g. "valve").' },
        value: { type: 'number', description: 'New value.' },
      },
      required: ['name', 'value'],
      anyOf: [{ required: ['doc'] }, { required: ['target_gid'] }],
    },
  },
  // ── Multi-class compile + source visibility (spec 033 P0) ─────────────
  {
    name: 'list_compile_candidates',
    description: 'List the non-package classes in an open document — i.e. the choices the GUI class-picker modal would present. Use this before `compile_model` on a multi-class file to know which class to target. Returns `{candidates: [{qualified, short}], ast_parsed}`.',
    inputSchema: {
      type: 'object',
      properties: {
        doc: { type: 'integer', description: 'Document id from `list_open_documents`.' },
      },
      required: ['doc'],
    },
  },
  {
    name: 'compile_status',
    description: "Read the per-document compile state without triggering a compile. Returns `{state: 'idle'|'compiling'|'ok'|'error', drilled_in_class, picker_pending, candidates, ast_parsed, error_message}`. `picker_pending: true` means the GUI would show its class-picker modal — use `compile_model(doc, class=...)` to bypass it.",
    inputSchema: {
      type: 'object',
      properties: {
        doc: { type: 'integer', description: 'Document id from `list_open_documents`.' },
      },
      required: ['doc'],
    },
  },
  {
    name: 'get_document_source',
    description: 'Fetch the in-memory source text of an open document — including Untitled docs that have no filesystem path. Returns `{source, generation, dirty, kind, origin, title}`. Use this to see what was loaded (including unsaved edits) without re-reading from disk.',
    inputSchema: {
      type: 'object',
      properties: {
        doc: { type: 'integer', description: 'Document id from `list_open_documents`.' },
      },
      required: ['doc'],
    },
  },
  {
    name: 'compile_model',
    description: "Compile an open document. Pass `class` to specify which class to compile — required when the document has multiple non-package classes (the GUI's class-picker modal cannot be invoked through the API). Without `class`, behaves like the GUI Compile button: uses the drilled-in pin, falls back to single-detected-class, otherwise sets `compile_status.picker_pending=true` and aborts.",
    inputSchema: {
      type: 'object',
      properties: {
        doc: { type: 'integer', description: 'Document id (0 = active).' },
        class: { type: 'string', description: 'Target class. Short name (e.g. "RocketStage") or fully qualified. Omit to inherit picker / drilled-in behaviour.' },
      },
      required: ['doc'],
    },
  },
  {
    name: 'open_uri',
    description: 'Unified open command — dispatches on the URI scheme. Accepts `bundled://Filename.mo` (embedded example), `mem://Name` (re-focus existing Untitled tab), a dot-separated qualified Modelica class name from an admitted source library, or a filesystem path. Use this in preference to `OpenFile`/`OpenClass`.',
    inputSchema: {
      type: 'object',
      properties: {
        uri: { type: 'string', description: 'The URI to open.' },
      },
      required: ['uri'],
    },
  },
  // ── Cosim observability + scene control ──────────────────────────────
  {
    name: 'cosim_status',
    description: 'Snapshot of every USD-driven cosim entity (`UsdSourcedCosim`). Returns `{entities: [{name, y, vy, has_simcomponent, modelica_var_count, modelica_paused, modelica_current_time, netForce, force_y_input, buoyancy}]}`. `netForce` / `force_y_input` / `buoyancy` are nullable (Python entities don\'t expose `buoyancy`; pre-compile entries have nulls until Modelica produces variables). Useful for verifying cosim chains end-to-end without polling logs.',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'load_scene',
    description: 'Reload (or replace) the active USD scene at runtime. Despawns every entity carrying `UsdPrimPath`, despawns every `SimConnection`, force-reloads the asset from disk, then spawns a fresh root parented to the first `Grid`. Use after editing a `.usda` file to pick up changes without restarting the binary. `root_prim` empty mounts the stage\'s authored `defaultPrim` and the loader writes the resolved path back.',
    inputSchema: {
      type: 'object',
      properties: {
        path: { type: 'string', description: 'USD asset path relative to `assets/` (e.g. "scenes/luncosim/sandbox_scene.usda").' },
        root_prim: { type: 'string', description: 'SDF path of the root prim to spawn. Empty = use the stage\'s authored `defaultPrim`.', default: '' },
      },
      required: ['path'],
    },
  },
  // ── Avatar camera control ────────────────────────────────────────────
  {
    name: 'acquire_control',
    description: 'Acquire a target control surface for a producer. Omit `source` to use the local embodiment and set `bind_camera` when the local presentation rig should follow the target. Pass entity IDs from `list_entities`.',
    inputSchema: {
      type: 'object',
      properties: {
        source: { type: 'string', description: 'Control producer entity api_id. Omit for the local embodiment.' },
        target: { type: 'string', description: 'Entity exposing the writable control surface.' },
        bind_camera: { type: 'boolean', description: 'Whether the local presentation rig follows the target.', default: true },
      },
      required: ['target'],
    },
  },
  {
    name: 'follow_target',
    description: 'Chase-camera-only follow: tracks any `SelectableRoot` entity (balloons, props, …) without binding controls. Inserts `SpringArmCamera` and removes any prior `ControlLink`. Use for observation and scripted camera moves.',
    inputSchema: {
      type: 'object',
      properties: {
        camera: { type: 'string', description: 'Camera rig entity api_id. Omit for the local presentation rig.' },
        target: { type: 'string', description: 'Target entity api_id (any `SelectableRoot`).' },
      },
      required: ['target'],
    },
  },
  {
    name: 'focus_target',
    description: 'Orbit-camera focus on a celestial body or large object. Switches to `OrbitCamera` at a distance scaled to the body\'s radius. Different from `follow_target`: stays at orbit distance, no surface-relative mode.',
    inputSchema: {
      type: 'object',
      properties: {
        camera: { type: 'string', description: 'Camera rig entity api_id. Omit for the local presentation rig.' },
        target: { type: 'string', description: 'Body entity api_id.' },
      },
      required: ['target'],
    },
  },
  // ── Scripting ────────────────────────────────────────────────────────
  {
    name: 'run_scenario',
    description: 'Attach a persistent rhai scenario to an entity at runtime — the scenario-loading entry point. Registers `source` as a ScriptDocument and attaches a `ScriptedModel{Rhai}` to `target`, so the per-entity runtime builds a native `task(self)` tree, evaluates optional `mission(self)` objectives, and runs optional lifecycle/event hooks (`self` is the host entity api_id). The script can READ world state (`world_pos(id)`, `world_forward(id)`, `get(id,"Comp.field")`, `find(name)`, `sim_tick()`), DRIVE the sim via the generic `cmd("CommandName", #{...})` bridge over every registered command (or prelude helpers `drive`/`brake`/`nav_to`), and EMIT/RECEIVE events (`emit(name,value)` → TelemetryEvent bus; task `wait_for` leaves are fed by the kernel, while `on_event` receives external events next tick). Pass `params` (a JSON object) to parameterize a reusable scenario — the script reads it as the read-only `params` constant (e.g. `params.speed`), so one source serves many entities. Idempotent + HOT-RELOAD: re-running on the same entity recompiles in place (bumps the document generation), so this also serves as live scenario editing. Returns `{document_id, generation}`. Pass entity IDs from `list_entities`.',
    inputSchema: {
      type: 'object',
      properties: {
        target: { type: 'string', description: 'Entity api_id to attach the scenario to (from list_entities).' },
        source: { type: 'string', description: 'rhai scenario source. Define `fn task(me) { ... }` for production progression, optionally `fn mission(me)`, `on_start`, `on_event`, and `on_stop`. Prelude helpers include task-tree constructors, nav_to, drive, brake, distance, arrived, emit, plus the host verbs cmd/world_pos/world_forward/get/find/sim_tick.' },
        params: { type: 'object', description: 'Optional scenario parameters as a JSON object (e.g. {"speed":1.5}). Readable in-script as the read-only `params` constant (params.speed), so one source serves many entities/missions. Omit for none.' },
      },
      required: ['target', 'source'],
    },
  },
  // ── Live telemetry (cosim port table) ────────────────────────────────
  // The unified port table (`PortRegistry`) is the canonical live-telemetry
  // surface: every Modelica var, Avian rigid-body state (position/velocity/
  // attitude/rates/forces/mass-props), joint angle, and hardware signal is a
  // named scalar port readable here. These wrap the `ListPorts`/`GetPort`
  // providers. MCP is request/response, so "realtime" = read on demand
  // (`read_port`/`read_ports`) or sample a short time-series in one call
  // (`watch_ports`).
  {
    name: 'read_port',
    description: 'Read ONE live telemetry port value. Returns `{name, value}`. Needs the owning entity\'s `api_id` (from `list_entities`) and the port `name` (discover names with `read_ports`). Port names include Avian rigid-body telemetry (`position_x/y/z`, `height`, `velocity_x/y/z`, `quat_w/x/y/z`, `yaw`/`pitch`/`roll`, `angvel_x/y/z`, `force_*`, `torque_*`, `mass`, `inertia_xx/yy/zz`, `com_*`), revolute-joint `angle`, Modelica vars, and hardware signals.',
    inputSchema: {
      type: 'object',
      properties: {
        api_id: { type: 'integer', description: 'Owning entity api_id (from list_entities / read_ports).' },
        name: { type: 'string', description: 'Port name (e.g. "pitch", "angle", "velocity_y").' },
      },
      required: ['api_id', 'name'],
    },
  },
  {
    name: 'read_ports',
    description: 'Snapshot live telemetry ports. With `api_id`: that entity\'s ports as `{ports:[{name,value,direction,kind}]}`. Without `api_id`: EVERY port-bearing entity as `{entities:[{api_id,name,ports}]}` — can be large, so pass `name_filter` (case-insensitive substring on the entity name/USD path, e.g. "Lander" or "Hinge") and/or `ports` (only these port names) to narrow it. One-shot; call again for fresh values, or use `watch_ports` for a time-series.',
    inputSchema: {
      type: 'object',
      properties: {
        api_id: { type: 'integer', description: 'Optional. One entity\'s ports. Omit to list all port-bearing entities.' },
        name_filter: { type: 'string', description: 'Optional case-insensitive substring on entity name/path (all-entities form only).' },
        ports: { type: 'array', items: { type: 'string' }, description: 'Optional port-name allowlist to keep the output small.' },
      },
    },
  },
  {
    name: 'watch_ports',
    description: 'Watch one entity\'s ports over time and return the time-series. Creates a real telemetry CHANNEL per port on the server (sampled on the SIMULATION clock at `rate_hz`, retained in a ring buffer), waits, then reads the exact history back. Returns `{api_id, channels, series:[{t, <port>:<value>}]}` where `t` is `sim_secs` — the precise simulation timebase, NOT wall-clock. This replaces the old client-side poll loop, which sampled at HTTP latency and silently missed anything faster than its interval. Channels are removed afterwards unless `keep: true`.',
    inputSchema: {
      type: 'object',
      properties: {
        api_id: { type: 'integer', description: 'Entity to watch (from list_entities / read_ports).' },
        ports: { type: 'array', items: { type: 'string' }, description: 'Port names to watch (default: all of the entity\'s ports).' },
        rate_hz: { type: 'number', description: 'Sampling rate in samples per SIMULATION second (default 20, capped server-side at the 60 Hz fixed step).', default: 20 },
        duration_s: { type: 'number', description: 'Wall-clock seconds to let the sim run before reading the history back (default 2, max 30).', default: 2 },
        keep: { type: 'boolean', description: 'Leave the channels in place afterwards so they keep recording (default false).', default: false },
      },
      required: ['api_id'],
    },
  },
  {
    name: 'list_telemetry_channels',
    description: 'List every telemetry channel that exists: `{key, name, source, unit, rate_hz, deadband, enabled, samples, retention}`. `key` is `"<api_id>:<name>"` — names are NOT unique (two rovers both report "motor_current"), so the key carries the owning entity. This is the DICTIONARY an OpenMCT-style client needs before it can plot anything.',
    inputSchema: { type: 'object', properties: {} },
  },
  {
    name: 'query_telemetry_history',
    description: 'Read a channel\'s retained history: `{key, samples:[{t, v}], epoch_jd}`. `t` is `sim_secs` (the precise simulation timebase — do NOT difference `epoch_jd`, a Julian Date has only ~86 us of f64 resolution left). Optionally windowed by `start`/`end` and capped by `limit` (which keeps the NEWEST samples). This is how a client sees what happened BEFORE it connected. Native physics channels (provenance "avian") are recorded from their first read on, so the first query of one can be empty; query again after the simulation has stepped.',
    inputSchema: {
      type: 'object',
      properties: {
        key: { type: 'string', description: 'Channel key, "<api_id>:<name>" (from list_telemetry_channels).' },
        start: { type: 'number', description: 'Inclusive lower bound on sim_secs.' },
        end: { type: 'number', description: 'Inclusive upper bound on sim_secs.' },
        limit: { type: 'integer', description: 'Keep at most this many of the NEWEST samples.' },
      },
      required: ['key'],
    },
  },
  {
    name: 'export_telemetry_recording',
    description: 'Export several channels as one columnar recording: `{times, series:{key:[v,...]}}` — the same shape experiments produce, so it plots and exports with no second code path. Channels sample at DIFFERENT rates, so `times` is the sorted union of all sample times and a channel\'s missing slots are `null` (never interpolated: a hole is data the channel genuinely never reported). Native physics channels (provenance "avian") are recorded from their first read on: query or export them once before the run you want to capture.',
    inputSchema: {
      type: 'object',
      properties: {
        keys: { type: 'array', items: { type: 'string' }, description: 'Channel keys (default: every channel).' },
        start: { type: 'number', description: 'Inclusive lower bound on sim_secs.' },
        end: { type: 'number', description: 'Inclusive upper bound on sim_secs.' },
      },
    },
  },
];

// Dynamic tools cache (built from schema)
let DYNAMIC_TOOLS = [];
let LAST_SCHEMA_HASH = null;

/**
 * Build MCP tools from the discovered command schema.
 * @param {Object} schema - API schema from discover_schema
 * @returns {Array} Array of MCP tool definitions
 */
function buildDynamicTools(schema) {
  if (!schema || !schema.commands) {
    return [];
  }

  // Filter out commands that are already handled by static tools with special logic
  // (richer descriptions / parameter docs than the auto-generated form).
  const EXCLUDED_COMMANDS = [
    'CaptureScreenshot',
    'LoadScene',
    'AcquireControl',
    'FollowTarget',
    'FocusTarget',
  ];
  const commands = schema.commands.filter(cmd => !EXCLUDED_COMMANDS.includes(cmd.name));

  return commands.map((cmd) => {
    // Build input schema from fields
    const properties = {};
    const required = [];

    for (const field of cmd.fields || []) {
      let jsonSchema = { type: 'string' };
      if (field.type_name.includes('f64') || field.type_name.includes('f32')) {
        jsonSchema = { type: 'number' };
      } else if (field.type_name.includes('i64') || field.type_name.includes('i32') || field.type_name.includes('u64') || field.type_name.includes('u32')) {
        jsonSchema = { type: 'integer' };
      } else if (field.type_name.includes('bool')) {
        jsonSchema = { type: 'boolean' };
      } else if (field.type_name.includes('Vec3')) {
        jsonSchema = {
          type: 'object',
          properties: {
            x: { type: 'number' },
            y: { type: 'number' },
            z: { type: 'number' },
          },
          required: ['x', 'y', 'z'],
        };
      } else if (field.type_name.includes('Entity')) {
        jsonSchema = { type: 'string', description: 'ULID entity identifier' };
      }

      properties[field.name] = {
        ...jsonSchema,
        description: `Parameter: ${field.name} (${field.type_name})`,
      };
      required.push(field.name);
    }

    // Convert command name to tool name (CamelCase -> snake_case)
    const toolName = cmd.name
      .replace(/([A-Z])/g, '_$1')
      .toLowerCase()
      .replace(/^_/, '')
      .replace(/_+/g, '_');

    return {
      name: toolName,
      description: `Execute LunCoSim command: ${cmd.name}`,
      inputSchema: {
        type: 'object',
        properties,
        required,
      },
    };
  });
}

/**
 * Hash the schema for change detection.
 */
function hashSchema(schema) {
  return JSON.stringify(schema?.commands || []);
}

/**
 * Fetch and cache schema, rebuild tools if changed.
 */
async function refreshSchema() {
  try {
    const result = await discoverSchema();
    const schema = result.data;
    const hash = hashSchema(schema);

    if (hash !== LAST_SCHEMA_HASH) {
      DYNAMIC_TOOLS = buildDynamicTools(schema);
      LAST_SCHEMA_HASH = hash;
      console.error(`[LunCoSim MCP] Schema updated: ${schema.commands?.length || 0} commands available`);
    }
  } catch (error) {
    console.error(`[LunCoSim MCP] Failed to fetch schema: ${error.message}`);
  }
}

/**
 * Get all tools (static + dynamic).
 */
function getAllTools() {
  return [...STATIC_TOOLS, ...DYNAMIC_TOOLS];
}

// Handle tool listing
server.setRequestHandler(ListToolsRequestSchema, async () => {
  return { tools: getAllTools() };
});

// Handle resource listing
server.setRequestHandler(ListResourcesRequestSchema, async () => {
  return {
    resources: [
      {
        uri: 'lunco://entities',
        name: 'Simulation Entities',
        description: 'A list of all entities currently in the simulation',
        mimeType: 'application/json',
      },
      {
        uri: 'lunco://skills',
        name: 'LunCoSim Skills',
        description: 'Portable LunCoSim development runbooks and their trigger descriptions',
        mimeType: 'application/json',
      },
    ],
  };
});

server.setRequestHandler(ListResourceTemplatesRequestSchema, async () => ({
  resourceTemplates: [
    {
      uriTemplate: 'lunco://skills/{name}',
      name: 'LunCoSim skill runbook',
      description: 'Read one portable LunCoSim SKILL.md by its exact name',
      mimeType: 'text/markdown',
    },
  ],
}));

// Handle resource reading
server.setRequestHandler(ReadResourceRequestSchema, async (request) => {
  const uri = request.params.uri;

  if (uri === 'lunco://entities') {
    const result = await listEntities();
    return {
      contents: [
        {
          uri,
          mimeType: 'application/json',
          text: JSON.stringify(result, null, 2),
        },
      ],
    };
  }

  if (uri === 'lunco://skills') {
    return {
      contents: [{
        uri,
        mimeType: 'application/json',
        text: JSON.stringify({ skills: await listSkills() }, null, 2),
      }],
    };
  }

  if (uri.startsWith('lunco://skills/')) {
    const name = decodeURIComponent(uri.slice('lunco://skills/'.length));
    return {
      contents: [{
        uri,
        mimeType: 'text/markdown',
        text: await readSkill(name),
      }],
    };
  }

  if (uri.startsWith('lunco://entities/')) {
    const id = uri.split('/').pop();
    const result = await queryEntity(id);
    return {
      contents: [
        {
          uri,
          mimeType: 'application/json',
          text: JSON.stringify(result, null, 2),
        },
      ],
    };
  }

  throw new Error(`Resource not found: ${uri}`);
});

// Handle prompt listing
server.setRequestHandler(ListPromptsRequestSchema, async () => {
  return {
    prompts: [
      {
        name: 'rover_status',
        description: 'Get a comprehensive status report for a rover',
        arguments: [
          {
            name: 'target',
            description: 'The entity ID of the rover to inspect',
            required: true,
          },
        ],
      },
      {
        name: 'mission_briefing',
        description: 'Get a summary of the current simulation state and entities',
      },
    ],
  };
});

// Handle prompt retrieval
server.setRequestHandler(GetPromptRequestSchema, async (request) => {
  const { name, arguments: args } = request.params;

  if (name === 'rover_status') {
    const target = args.target;
    return {
      messages: [
        {
          role: 'user',
          content: {
            type: 'text',
            text: `Please provide a detailed status report for the rover with ID ${target}. Include its current position, components, and any active telemetry. You can use the 'query_entity' tool or read the 'lunco://entities/${target}' resource.`,
          },
        },
      ],
    };
  }

  if (name === 'mission_briefing') {
    return {
      messages: [
        {
          role: 'user',
          content: {
            type: 'text',
            text: "Summarize the current simulation mission. List the key vessels and entities involved, their types, and current configuration. Use 'list_entities' to gather information.",
          },
        },
      ],
    };
  }

  throw new Error(`Prompt not found: ${name}`);
});

// Handle tool calls
server.setRequestHandler(CallToolRequestSchema, async (request) => {
  const { name, arguments: args } = request.params;

  try {
    switch (name) {
      case 'list_skills': {
        return { content: [{ type: 'text', text: JSON.stringify({ skills: await listSkills() }, null, 2) }] };
      }

      case 'read_skill': {
        const source = await readSkill(args?.name);
        return { content: [{ type: 'text', text: source }] };
      }

      case 'discover_schema': {
        const result = await discoverSchema();
        return {
          content: [
            {
              type: 'text',
              text: JSON.stringify(result, null, 2),
            },
          ],
        };
      }

      case 'list_entities': {
        const result = await listEntities();
        return {
          content: [
            {
              type: 'text',
              text: JSON.stringify(result, null, 2),
            },
          ],
        };
      }

      case 'query_entity': {
        const { id } = args;
        const result = await queryEntity(id);
        return {
          content: [
            {
              type: 'text',
              text: JSON.stringify(result, null, 2),
            },
          ],
        };
      }

      case 'capture_screenshot': {
        const { path, return_base64 = false } = args ?? {};
        const pngBytes = await captureScreenshot();
        const base64 = pngBytes.toString('base64');

        if (path) {
          const abs = resolve(process.cwd(), path);
          await mkdir(dirname(abs), { recursive: true });
          await writeFile(abs, pngBytes);
          return {
            content: [
              {
                type: 'text',
                text: `Saved ${pngBytes.length} bytes to ${abs}`,
              },
            ],
          };
        }

        const content = [
          {
            type: 'image',
            data: base64,
            mimeType: 'image/png',
          },
        ];
        if (return_base64) {
          content.push({ type: 'text', text: base64 });
        }
        return { content };
      }

      case 'execute_command': {
        const { command, params = {} } = args;
        const result = await executeCommand(command, params);

        if (result.error) {
          return {
            content: [
              {
                type: 'text',
                text: `Error: ${result.error}`,
              },
            ],
            isError: true,
          };
        }

        return {
          content: [
            {
              type: 'text',
              text: JSON.stringify(result, null, 2),
            },
          ],
        };
      }

      // ── Model source listing (spec 032) + compile/source (spec 033 P0) ─
      case 'list_bundled':
      case 'list_open_documents':
      case 'list_twin':
      case 'list_library':
      case 'list_compile_candidates':
      case 'compile_status':
      case 'get_document_source':
      case 'describe_model':
      case 'snapshot_variables':
      case 'read_port':
      case 'find_model': {
        // Each of these is backed by an ApiQueryProvider on the Rust
        // side. Rather than duplicate the schema/PascalCase mapping for
        // every tool, route them all through the generic executor —
        // their JSON shapes are documented in the static tool entries
        // above.
        const commandMap = {
          list_bundled: 'ListBundled',
          list_open_documents: 'ListOpenDocuments',
          list_twin: 'ListTwin',
          list_library: 'ListLibrary',
          list_compile_candidates: 'ListCompileCandidates',
          compile_status: 'CompileStatus',
          get_document_source: 'GetDocumentSource',
          describe_model: 'DescribeModel',
          snapshot_variables: 'SnapshotVariables',
          read_port: 'GetPort',
          find_model: 'FindModel',
        };
        const result = await executeCommand(commandMap[name], args ?? {});
        if (result.error) {
          return {
            content: [{ type: 'text', text: `Error: ${result.error}` }],
            isError: true,
          };
        }
        return {
          content: [
            { type: 'text', text: JSON.stringify(result, null, 2) },
          ],
        };
      }

      case 'set_input': {
        const { doc, target_gid, name: input_name, value } = args ?? {};
        if ((doc === undefined) === (target_gid === undefined) || !input_name || value === undefined) {
          return {
            content: [{ type: 'text', text: 'Error: provide exactly one of `doc` or `target_gid`, plus `name` and `value`' }],
            isError: true,
          };
        }
        const result = await executeCommand('SetModelInput', {
          doc_id: doc ?? 0,
          target_gid: target_gid ?? null,
          name: input_name,
          value,
          producer_id: SESSION_INPUT_PRODUCER_ID,
        });
        if (result.error) {
          return {
            content: [{ type: 'text', text: `Error: ${result.error}` }],
            isError: true,
          };
        }
        return {
          content: [{ type: 'text', text: JSON.stringify(result, null, 2) }],
        };
      }

      case 'read_ports': {
        // Live telemetry snapshot via the `ListPorts` provider. Single-entity
        // form when `api_id` is given; otherwise every port-bearing entity,
        // optionally narrowed client-side by `name_filter` / `ports`.
        const { api_id, name_filter, ports: portFilter } = args ?? {};
        const result = await executeCommand('ListPorts', api_id !== undefined ? { api_id } : {});
        if (result.error) {
          return { content: [{ type: 'text', text: `Error: ${result.error}` }], isError: true };
        }
        let payload = result.data ?? result;
        const keep = portFilter && portFilter.length
          ? (p) => portFilter.includes(p.name)
          : () => true;
        if (Array.isArray(payload.entities)) {
          const nf = name_filter ? name_filter.toLowerCase() : null;
          payload = {
            entities: payload.entities
              .filter((e) => !nf || String(e.name ?? '').toLowerCase().includes(nf))
              .map((e) => ({ ...e, ports: (e.ports ?? []).filter(keep) }))
              .filter((e) => e.ports.length),
          };
        } else if (Array.isArray(payload.ports)) {
          payload = { ...payload, ports: payload.ports.filter(keep) };
        }
        return { content: [{ type: 'text', text: JSON.stringify(payload, null, 2) }] };
      }

      case 'watch_ports': {
        // Watch ports by creating REAL telemetry channels server-side, letting the sim run,
        // then reading the exact history back.
        //
        // This used to be a client-side poll loop: `ListPorts` every 200 ms in JavaScript.
        // That sampled at HTTP latency, on the WALL clock, so it silently missed anything
        // faster than its interval, drifted with load, and kept sampling a PAUSED sim. A
        // channel samples on the FIXED simulation clock at a rate you ask for, retains a ring
        // buffer, and hands back exact `sim_secs` timestamps.
        const { api_id, ports: portFilter, keep } = args ?? {};
        if (api_id === undefined) {
          return { content: [{ type: 'text', text: 'Error: `api_id` is required' }], isError: true };
        }
        const rate_hz = Math.max(0.01, Number(args?.rate_hz ?? 20));
        const duration_s = Math.min(30, Math.max(0.1, Number(args?.duration_s ?? 2)));

        // Which ports? Default to everything the entity exposes.
        let names = portFilter && portFilter.length ? portFilter : null;
        if (!names) {
          const r = await executeCommand('ListPorts', { api_id });
          if (r.error) return { content: [{ type: 'text', text: `Error: ${r.error}` }], isError: true };
          names = ((r.data ?? r).ports ?? []).map((p) => p.name);
        }
        if (!names.length) {
          return { content: [{ type: 'text', text: `Entity ${api_id} exposes no ports.` }], isError: true };
        }

        // One channel per port. `Parameter` is a Component, so each channel is its own entity
        // targeting this one — which is why watching N ports on a single rover is possible.
        for (const name of names) {
          const r = await executeCommand('ControlTelemetry', {
            entity: api_id, channel: name, port: name, rate_hz,
          });
          if (r.error) return { content: [{ type: 'text', text: `Error creating channel '${name}': ${r.error}` }], isError: true };
        }

        await new Promise((res) => setTimeout(res, duration_s * 1000));

        const keys = names.map((n) => `${api_id}:${n}`);
        const rec = await executeCommand('ExportTelemetryRecording', { keys });

        if (!keep) {
          for (const name of names) {
            await executeCommand('ControlTelemetry', { channel: name, enabled: false });
          }
        }

        if (rec.error) return { content: [{ type: 'text', text: `Error: ${rec.error}` }], isError: true };
        const data = rec.data ?? rec;
        // Columnar {times, series} → row-wise {t, port: value} for readability.
        const series = (data.times ?? []).map((t, i) => {
          const row = { t };
          for (const name of names) {
            const col = (data.series ?? {})[`${api_id}:${name}`];
            if (col && col[i] !== null && col[i] !== undefined) row[name] = col[i];
          }
          return row;
        });
        return {
          content: [{ type: 'text', text: JSON.stringify({
            api_id, channels: keys, rate_hz, duration_s,
            note: '`t` is sim_secs — the simulation timebase, not wall-clock.',
            series,
          }, null, 2) }],
        };
      }

      case 'list_telemetry_channels': {
        const r = await executeCommand('ListTelemetryChannels', {});
        if (r.error) return { content: [{ type: 'text', text: `Error: ${r.error}` }], isError: true };
        return { content: [{ type: 'text', text: JSON.stringify(r.data ?? r, null, 2) }] };
      }

      case 'query_telemetry_history': {
        const { key, start, end, limit } = args ?? {};
        if (!key) {
          return { content: [{ type: 'text', text: 'Error: `key` is required (see list_telemetry_channels)' }], isError: true };
        }
        const params = { key };
        if (start !== undefined) params.start = start;
        if (end !== undefined) params.end = end;
        if (limit !== undefined) params.limit = limit;
        const r = await executeCommand('QueryTelemetryHistory', params);
        if (r.error) return { content: [{ type: 'text', text: `Error: ${r.error}` }], isError: true };
        return { content: [{ type: 'text', text: JSON.stringify(r.data ?? r, null, 2) }] };
      }

      case 'export_telemetry_recording': {
        const { keys, start, end } = args ?? {};
        const params = {};
        if (keys !== undefined) params.keys = keys;
        if (start !== undefined) params.start = start;
        if (end !== undefined) params.end = end;
        const r = await executeCommand('ExportTelemetryRecording', params);
        if (r.error) return { content: [{ type: 'text', text: `Error: ${r.error}` }], isError: true };
        return { content: [{ type: 'text', text: JSON.stringify(r.data ?? r, null, 2) }] };
      }

      case 'compile_model': {
        const { doc, class: target_class } = args ?? {};
        if (doc === undefined || doc === null) {
          return {
            content: [{ type: 'text', text: 'Error: `doc` is required' }],
            isError: true,
          };
        }
        // Map snake_case `class` (the friendly tool field) to the
        // Reflect-event field name. `class` is a JS reserved-ish name
        // so quoting it here keeps the destructure clean.
        const params = { doc };
        if (target_class) params.class = target_class;
        const result = await executeCommand('CompileActiveModel', params);
        if (result.error) {
          return {
            content: [{ type: 'text', text: `Error: ${result.error}` }],
            isError: true,
          };
        }
        return {
          content: [{ type: 'text', text: JSON.stringify(result, null, 2) }],
        };
      }

      case 'open_uri': {
        const { uri } = args ?? {};
        if (!uri) {
          return {
            content: [{ type: 'text', text: 'Error: `uri` is required' }],
            isError: true,
          };
        }
        // `Open` is a Reflect Event on the Rust side, fire-and-forget.
        // We surface it as its own typed tool so agents do not need to
        // remember the PascalCase name or the params shape.
        const result = await executeCommand('Open', { uri });
        if (result.error) {
          return {
            content: [{ type: 'text', text: `Error: ${result.error}` }],
            isError: true,
          };
        }
        return {
          content: [
            { type: 'text', text: JSON.stringify(result, null, 2) },
          ],
        };
      }

      // ── Cosim observability ─────────────────────────────────────────
      case 'cosim_status': {
        // ApiQueryProvider — returns data synchronously, NOT a Reflect
        // Event. Goes through `execute_command` like other queries.
        const result = await executeCommand('CosimStatus', args ?? {});
        if (result.error) {
          return { content: [{ type: 'text', text: `Error: ${result.error}` }], isError: true };
        }
        return { content: [{ type: 'text', text: JSON.stringify(result, null, 2) }] };
      }

      case 'load_scene': {
        const { path, root_prim = '' } = args ?? {};
        if (!path) {
          return { content: [{ type: 'text', text: 'Error: `path` is required' }], isError: true };
        }
        const result = await executeCommand('LoadScene', { path, root_prim });
        if (result.error) {
          return { content: [{ type: 'text', text: `Error: ${result.error}` }], isError: true };
        }
        return { content: [{ type: 'text', text: JSON.stringify(result, null, 2) }] };
      }

      case 'run_scenario': {
        const { target, source, params } = args ?? {};
        if (!target || !source) {
          return { content: [{ type: 'text', text: 'Error: `target` and `source` are both required' }], isError: true };
        }
        // RunScenario.params is a JSON-object STRING on the command; accept a
        // structured object here (nicer for agents) and serialize it. Omitted →
        // left unset (the command defaults it to none).
        const scenarioArgs = { target, source };
        if (params !== undefined && params !== null) {
          scenarioArgs.params = typeof params === 'string' ? params : JSON.stringify(params);
        }
        const result = await executeCommand('RunScenario', scenarioArgs);
        if (result.error) {
          return { content: [{ type: 'text', text: `Error: ${result.error}` }], isError: true };
        }
        return { content: [{ type: 'text', text: JSON.stringify(result, null, 2) }] };
      }

      case 'acquire_control':
      case 'follow_target':
      case 'focus_target': {
        const { source, camera, target, bind_camera } = args ?? {};
        if (!target) {
          return { content: [{ type: 'text', text: 'Error: `target` is required' }], isError: true };
        }
        // Tool name → PascalCase command name.
        const commandName = name.split('_')
          .map((p) => p.charAt(0).toUpperCase() + p.slice(1))
          .join('');
        const params = { target };
        if (commandName === 'AcquireControl') {
          if (source !== undefined) params.source = source;
          if (bind_camera !== undefined) params.bind_camera = bind_camera;
        } else if (camera !== undefined) {
          params.camera = camera;
        }
        const result = await executeCommand(commandName, params);
        if (result.error) {
          return { content: [{ type: 'text', text: `Error: ${result.error}` }], isError: true };
        }
        return { content: [{ type: 'text', text: JSON.stringify(result, null, 2) }] };
      }

      default: {
        // Dynamic tool or unknown command
        if (DYNAMIC_TOOLS.some((t) => t.name === name)) {
          // It's a dynamic command - convert tool name back to command name
          const commandName = name
            .split('_')
            .map((part) => part.charAt(0).toUpperCase() + part.slice(1))
            .join('');

          const result = await executeCommand(commandName, args);

          if (result.error) {
            return {
              content: [
                {
                  type: 'text',
                  text: `Error: ${result.error}`,
                },
              ],
              isError: true,
            };
          }

          return {
            content: [
              {
                type: 'text',
                text: JSON.stringify(result, null, 2),
              },
            ],
          };
        }

        return {
          content: [
            {
              type: 'text',
              text: `Unknown tool: ${name}`,
            },
          ],
          isError: true,
        };
      }
    }
  } catch (error) {
    return {
      content: [
        {
          type: 'text',
          text: `Error: ${error.message}`,
        },
      ],
      isError: true,
    };
  }
});

// Start the server
async function main() {
  console.error(`[LunCoSim MCP] Server starting...`);
  console.error(`[LunCoSim MCP] API: ${process.env.LUNCO_API_HOST || 'localhost'}:${process.env.LUNCO_API_PORT || '4101'}`);

  // Fetch schema on startup to populate dynamic tools
  await refreshSchema();

  const transport = new StdioServerTransport();
  await server.connect(transport);

  console.error('[LunCoSim MCP] Server ready!');
}

main().catch((error) => {
  console.error('[LunCoSim MCP] Failed to start:', error);
  process.exit(1);
});

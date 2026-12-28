import gleam/int
import gleam/list
import gleam/string
import gleeunit_spock.{type JsonValue, JsonInt, JsonObject, JsonString}

/// Path to the host DST control plane inside `spock-dst-wasm`.
pub const ctl_path = "/dev/spock_ctl"

/// Deterministic SplitMix64 PRNG seeded from `SPOCK_SEED` (zero OS entropy).
///
/// Matches `spock_trace::dst::Rng` and `spock-dst-wasm` on both Erlang and JavaScript.
pub opaque type DstRng {
  DstRng(state: Int)
}

/// Reads `SPOCK_SEED` (defaults to `0`).
pub fn env_seed() -> Int {
  case get_env("SPOCK_SEED") {
    Ok(raw) ->
      case int.parse(string.trim(raw)) {
        Ok(n) if n >= 0 -> n
        _ -> 0
      }
    Error(_) -> 0
  }
}

/// Reads `SPOCK_STEPS` (defaults to `50`).
pub fn env_steps() -> Int {
  case get_env("SPOCK_STEPS") {
    Ok(raw) ->
      case int.parse(string.trim(raw)) {
        Ok(n) if n > 0 -> n
        _ -> 50
      }
    Error(_) -> 50
  }
}

/// Reads raw `SPOCK_FAULTS` JSON string (defaults to `"{}"`).
pub fn env_faults_json() -> String {
  case get_env("SPOCK_FAULTS") {
    Ok(raw) ->
      case string.trim(raw) {
        "" -> "{}"
        s -> s
      }
    Error(_) -> "{}"
  }
}

/// Returns `True` when running under `spock test` (`mode = dst`).
pub fn is_dst() -> Bool {
  case get_env("SPOCK_SEED") {
    Ok(_) -> True
    Error(_) -> file_exists(ctl_path)
  }
}

/// Constructs a deterministic `DstRng` from an explicit seed.
pub fn rng_new(seed: Int) -> DstRng {
  DstRng(state: splitmix_init(seed))
}

/// Constructs a deterministic `DstRng` seeded from `SPOCK_SEED`.
pub fn rng_from_env() -> DstRng {
  rng_new(env_seed())
}

/// Advances the PRNG and returns `#(u32_value, next_rng)` (high 32 bits of SplitMix64,
/// safe as a non-negative integer on both BEAM and JavaScript).
pub fn rng_next_u32(rng: DstRng) -> #(Int, DstRng) {
  let #(val, next_state) = splitmix_next_u32(rng.state)
  #(val, DstRng(state: next_state))
}

/// Returns a uniform integer in `[0, bound)` and the updated RNG.
pub fn rng_int(rng: DstRng, bound: Int) -> #(Int, DstRng) {
  case bound <= 0 {
    True -> #(0, rng)
    False -> {
      let #(val, next) = rng_next_u32(rng)
      #(val % bound, next)
    }
  }
}

/// Returns `True` with probability `pct / 100` (clamped to `0..=100`).
pub fn rng_chance_pct(rng: DstRng, pct: Int) -> #(Bool, DstRng) {
  case pct <= 0 {
    True -> #(False, rng)
    False -> {
      let #(val, next) = rng_next_u32(rng)
      case pct >= 100 {
        True -> #(True, next)
        False -> #(val % 100 < pct, next)
      }
    }
  }
}

/// Formats an initial NDJSON line `{"state":{...}}` for `spock test` (`mode = dst`).
pub fn format_init(fields: List(#(String, JsonValue))) -> String {
  "{\"state\":" <> encode_json(JsonObject(fields)) <> "}"
}

/// Formats a step NDJSON line `{"action":"...","state":{...}}`.
pub fn format_step(action: String, fields: List(#(String, JsonValue))) -> String {
  "{\"action\":"
  <> encode_json(JsonString(action))
  <> ",\"state\":"
  <> encode_json(JsonObject(fields))
  <> "}"
}

/// Formats a step NDJSON line with explicit action arguments.
pub fn format_step_with_args(
  action: String,
  args: List(JsonValue),
  fields: List(#(String, JsonValue)),
) -> String {
  "{\"action\":"
  <> encode_json(JsonString(action))
  <> ",\"args\":"
  <> encode_json(gleeunit_spock.JsonArray(args))
  <> ",\"state\":"
  <> encode_json(JsonObject(fields))
  <> "}"
}

/// Emits an initial NDJSON state line directly to stdout.
pub fn emit_init(fields: List(#(String, JsonValue))) -> Nil {
  write_stdout_line(format_init(fields))
}

/// Emits an action step NDJSON line directly to stdout.
pub fn emit_step(action: String, fields: List(#(String, JsonValue))) -> Nil {
  write_stdout_line(format_step(action, fields))
}

/// Emits an action step NDJSON line with arguments directly to stdout.
pub fn emit_step_with_args(
  action: String,
  args: List(JsonValue),
  fields: List(#(String, JsonValue)),
) -> Nil {
  write_stdout_line(format_step_with_args(action, args, fields))
}

/// Builds a JSON-lines control-plane request for `/dev/spock_ctl`.
pub fn ctl_request_json(
  op: String,
  params: List(#(String, JsonValue)),
) -> String {
  encode_json(JsonObject([#("op", JsonString(op)), ..params]))
}

/// Exchanges one JSON-lines RPC using a custom transport function (useful for unit tests).
pub fn ctl_exchange(
  exchange: fn(String) -> Result(String, String),
  op: String,
  params: List(#(String, JsonValue)),
) -> Result(String, String) {
  let req = ctl_request_json(op, params)
  case exchange(req) {
    Error(err) -> Error("DstCtl(" <> op <> "): " <> err)
    Ok(reply) ->
      case string.contains(reply, "\"ok\":true") || string.contains(reply, "\"ok\": true") {
        True -> Ok(reply)
        False -> Error("DstCtl(" <> op <> "): " <> reply)
      }
  }
}

/// Sends one JSON-lines RPC to `/dev/spock_ctl` (or a custom path).
pub fn ctl_call(
  path: String,
  op: String,
  params: List(#(String, JsonValue)),
) -> Result(String, String) {
  ctl_exchange(fn(line) { ctl_file_exchange(path, line) }, op, params)
}

pub fn ping(path: String) -> Result(String, String) {
  ctl_call(path, "ping", [])
}

pub fn time_now(path: String) -> Result(String, String) {
  ctl_call(path, "time.now", [])
}

pub fn time_advance(path: String, ms: Int) -> Result(String, String) {
  ctl_call(path, "time.advance", [#("ms", JsonInt(ms))])
}

pub fn vfs_power_loss(path: String) -> Result(String, String) {
  ctl_call(path, "vfs.power_loss", [])
}

pub fn faults_chaos(path: String, intensity: String) -> Result(String, String) {
  ctl_call(path, "faults.chaos", [#("intensity", JsonString(intensity))])
}

pub fn faults_clear(path: String) -> Result(String, String) {
  ctl_call(path, "faults.clear", [])
}

fn encode_json(value: JsonValue) -> String {
  case value {
    gleeunit_spock.JsonNull -> "null"
    gleeunit_spock.JsonBool(True) -> "true"
    gleeunit_spock.JsonBool(False) -> "false"
    gleeunit_spock.JsonInt(n) -> int.to_string(n)
    gleeunit_spock.JsonFloat(f) -> float_to_json(f)
    gleeunit_spock.JsonString(s) -> "\"" <> escape_json(s) <> "\""
    gleeunit_spock.JsonArray(items) ->
      "[" <> string.join(list.map(items, encode_json), ",") <> "]"
    gleeunit_spock.JsonObject(fields) ->
      "{"
      <> string.join(
        list.map(fields, fn(kv) {
          "\"" <> escape_json(kv.0) <> "\":" <> encode_json(kv.1)
        }),
        ",",
      )
      <> "}"
  }
}

fn escape_json(s: String) -> String {
  s
  |> string.replace("\\", "\\\\")
  |> string.replace("\"", "\\\"")
  |> string.replace("\n", "\\n")
  |> string.replace("\r", "\\r")
  |> string.replace("\t", "\\t")
}

@external(erlang, "gleeunit_spock_dst_ffi", "get_env")
@external(javascript, "../gleeunit_spock_dst_ffi.mjs", "get_env")
fn get_env(name: String) -> Result(String, Nil)

@external(erlang, "gleeunit_spock_dst_ffi", "file_exists")
@external(javascript, "../gleeunit_spock_dst_ffi.mjs", "file_exists")
fn file_exists(path: String) -> Bool

@external(erlang, "gleeunit_spock_dst_ffi", "splitmix_init")
@external(javascript, "../gleeunit_spock_dst_ffi.mjs", "splitmix_init")
fn splitmix_init(seed: Int) -> Int

@external(erlang, "gleeunit_spock_dst_ffi", "splitmix_next_u32")
@external(javascript, "../gleeunit_spock_dst_ffi.mjs", "splitmix_next_u32")
fn splitmix_next_u32(state: Int) -> #(Int, Int)

@external(erlang, "gleeunit_spock_dst_ffi", "write_stdout_line")
@external(javascript, "../gleeunit_spock_dst_ffi.mjs", "write_stdout_line")
fn write_stdout_line(line: String) -> Nil

@external(erlang, "gleeunit_spock_dst_ffi", "ctl_file_exchange")
@external(javascript, "../gleeunit_spock_dst_ffi.mjs", "ctl_file_exchange")
fn ctl_file_exchange(path: String, line: String) -> Result(String, String)

@external(erlang, "gleeunit_spock_dst_ffi", "float_to_json")
@external(javascript, "../gleeunit_spock_dst_ffi.mjs", "float_to_json")
fn float_to_json(f: Float) -> String

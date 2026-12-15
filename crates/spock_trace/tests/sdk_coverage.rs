use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Write},
};

use serde_json::{Map, Value, json};
use spock_trace::{
    CapturedRecord, CapturedSpan, Level, OtelSpan, TargetFilter, TraceEvent,
    default_json_mapper, default_otel_span_mapper,
    dst::{Ctl, Emitter, Intensity, Rng, Spy, SpyAction, env_faults, env_seed, env_steps},
    from_json_logs, from_json_logs_default, from_otel_json, from_otel_json_default,
};

#[test]
fn dst_rng_emitter_spy_and_env_helpers() {
    // Env defaults
    let _ = env_seed();
    assert_eq!(env_steps(42), 42);
    assert!(env_faults().is_object());

    // Deterministic SplitMix64 PRNG
    let mut r1 = Rng::from_seed(12345);
    let mut r2 = Rng::from_seed(12345);
    for _ in 0..20 {
        assert_eq!(r1.next_u64(), r2.next_u64());
        assert_eq!(r1.next_u32(), r2.next_u32());
    }
    let mut r_env = Rng::from_env();
    let _ = r_env.next_u64();

    assert_eq!(r1.usize(0), 0);
    for _ in 0..32 {
        assert!(r1.usize(7) < 7);
    }
    assert!(!r1.chance_pct(0));
    assert!(r1.chance_pct(100));
    let mut hits = 0;
    for _ in 0..200 {
        if r1.chance_pct(50) {
            hits += 1;
        }
    }
    assert!(hits > 50 && hits < 150, "expected ~50% hits, got {hits}");

    assert_eq!(r1.choose::<i32>(&[]), None);
    let items = [10, 20, 30, 40];
    assert!(items.contains(r1.choose(&items).unwrap()));

    let mut xs = vec![1, 2, 3, 4, 5, 6, 7, 8];
    let mut ys = xs.clone();
    Rng::from_seed(99).shuffle(&mut xs);
    Rng::from_seed(99).shuffle(&mut ys);
    assert_eq!(xs, ys);
    assert_ne!(xs, vec![1, 2, 3, 4, 5, 6, 7, 8]);

    assert_eq!(Intensity::Low.as_str(), "low");
    assert_eq!(Intensity::Medium.as_str(), "medium");
    assert_eq!(Intensity::High.as_str(), "high");

    // Emitter writes valid NDJSON lines and flushes on drop
    let mut buf = Vec::new();
    {
        let mut em = Emitter::new(&mut buf);
        em.init(json!({ "x": 0 }));
        em.step("inc", json!([1]), json!({ "x": 1 }));
        em.step0("reset", json!({ "x": 0 }));
        em.flush();
    }
    let lines: Vec<Value> = String::from_utf8(buf)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], json!({ "state": { "x": 0 } }));
    assert_eq!(lines[1], json!({ "action": "inc", "args": [1], "state": { "x": 1 } }));
    assert_eq!(lines[2], json!({ "action": "reset", "args": [], "state": { "x": 0 } }));

    // Spy records calls and obeys queued behaviors
    let spy: Spy<i32, i32> = Spy::default();
    spy.push(SpyAction::Return(999));
    spy.push(SpyAction::CallThrough);
    spy.push(SpyAction::Return(-1));
    assert_eq!(spy.invoke(10, |x| x * 2), 999);
    assert_eq!(spy.invoke(10, |x| x * 2), 20);
    spy.clear_behaviors();
    assert_eq!(spy.invoke(5, |x| x * 2), 10);
    assert_eq!(spy.call_count(), 3);
    assert_eq!(spy.calls(), vec![10, 10, 5]);
}

#[cfg(unix)]
#[test]
fn dst_ctl_exercises_all_rpc_methods_and_error_handling() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;

    // Outside spock-dst-wasm, /dev/spock_ctl does not exist.
    assert!(Ctl::try_connect().is_none());

    let (client_sock, server_sock) = UnixStream::pair().unwrap();
    let client_read_sock = client_sock.try_clone().unwrap();
    let writer = File::from(OwnedFd::from(client_sock));
    let reader = File::from(OwnedFd::from(client_read_sock));

    let server_handle = std::thread::spawn(move || {
        let mut s_write = server_sock.try_clone().unwrap();
        let mut s_read = BufReader::new(server_sock);
        let mut line = String::new();
        while s_read.read_line(&mut line).unwrap_or(0) > 0 {
            let req: Value = serde_json::from_str(line.trim()).unwrap();
            let op = req["op"].as_str().unwrap_or("");
            let resp = match op {
                "ping" => json!({ "ok": true, "pong": true }),
                "vfs.power_loss" => json!({ "ok": true, "power_losses": 3 }),
                "vfs.corrupt_file" => json!({ "ok": true, "changed": true }),
                "vfs.stats" => json!({
                    "ok": true,
                    "writes": 10, "reads": 5, "syncs": 2, "ioerrs": 1, "enospc": 0,
                    "torn_writes": 1, "power_losses": 3, "corrupts": 1,
                    "total_bytes": 4096, "dirty_files": 0
                }),
                "time.now" => json!({
                    "ok": true,
                    "wall_ns": 1_000_000, "wall_ms": 1,
                    "mono_ns": 2_000_000, "mono_ms": 2, "warped_ms": 500
                }),
                "time.advance_ms" => json!({ "ok": true, "wall_ms": 60_001 }),
                "time.jump_wall_ms" => json!({ "ok": true, "wall_ms": 55_001 }),
                "trace.read" => json!({ "ok": true, "events": [{ "k": "v" }] }),
                "fail_op" => json!({ "ok": false, "error": "boom" }),
                _ => json!({ "ok": true }),
            };
            let mut out = serde_json::to_string(&resp).unwrap();
            out.push('\n');
            s_write.write_all(out.as_bytes()).unwrap();
            s_write.flush().unwrap();
            line.clear();
        }
    });

    let mut ctl = Ctl::from_files(writer, reader);
    assert_eq!(ctl.ping().unwrap()["pong"], json!(true));
    assert_eq!(ctl.vfs_power_loss().unwrap(), 3);
    ctl.vfs_inject_write_err(2).unwrap();
    ctl.vfs_inject_torn_write(16).unwrap();
    ctl.vfs_set_max_bytes(Some(1024)).unwrap();
    assert!(ctl.vfs_corrupt_file("/data.db", 4, 0xFF).unwrap());
    let stats = ctl.vfs_stats().unwrap();
    assert_eq!(stats.writes, 10);
    assert_eq!(stats.total_bytes, 4096);

    let now = ctl.time_now().unwrap();
    assert_eq!(now.mono_ms, 2);
    assert_eq!(now.warped_ms, 500);
    assert_eq!(ctl.time_advance_ms(60_000).unwrap(), 60_001);
    assert_eq!(ctl.time_jump_wall_ms(-5_000).unwrap(), 55_001);

    ctl.net_partition_node(1, true).unwrap();
    ctl.net_partition_link(1, 2, true, true).unwrap();
    ctl.net_set_faults(10, 5, 2).unwrap();
    ctl.net_heal().unwrap();

    let chaos = ctl.faults_chaos(Intensity::Medium, &["vfs", "net"]).unwrap();
    assert_eq!(chaos["ok"], json!(true));
    ctl.faults_clear().unwrap();

    ctl.trace_enable(&["vfs", "net"]).unwrap();
    let events = ctl.trace_read(Some("vfs")).unwrap();
    assert_eq!(events.len(), 1);
    ctl.trace_disable().unwrap();

    ctl.snapshot_save("cp1").unwrap();
    ctl.snapshot_restore("cp1").unwrap();

    let err = ctl.call(&json!({ "op": "fail_op" })).unwrap_err();
    assert!(err.to_string().contains("boom"));

    drop(ctl);
    server_handle.join().unwrap();
}

#[test]
fn json_and_otel_adapters_cover_all_mapping_paths() {
    // 1. NDJSON logs: tracing_subscriber nested `fields`, flat logs, args/arg, embedded JSON, noise
    let ndjson = r#"
        not json at all
        {"level":"INFO","message":"unrelated noise"}
        {"level":"INFO","fields":{"event":"init","x":0,"tags":"[1,2]"}}
        {"level":"INFO","action":"inc","arg":"a","state":{"x":1}}
        {"level":"INFO","fields":{"action":"batch","args":[1,2],"x":3}}
        {"level":"INFO","state":{"x":4}}
    "#;
    let trace = from_json_logs_default(ndjson);
    let lines: Vec<Value> = trace
        .text()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0], json!({ "state": { "x": 0, "tags": [1, 2] } }));
    assert_eq!(lines[1], json!({ "action": "inc", "args": ["a"], "state": { "x": 1 } }));
    assert_eq!(lines[2], json!({ "action": "batch", "args": [1, 2], "state": { "x": 3 } }));
    assert_eq!(lines[3], json!({ "state": { "x": 4 } }));

    // Custom mapper
    let custom = from_json_logs(r#"{"op":"go","v":7}"#, |obj| {
        obj.get("op").and_then(Value::as_str).map(|a| {
            TraceEvent::Step {
                action: a.to_owned(),
                args: vec![],
                state: json!({ "v": obj["v"] }),
            }
        })
    });
    assert_eq!(custom.len(), 1);

    // Unrelated object maps to None
    let empty_map: Map<String, Value> = serde_json::from_value(json!({"msg":"hi"})).unwrap();
    assert_eq!(default_json_mapper(&empty_map), None);

    // 2. OTLP/JSON export with out-of-order timestamps, span events, and all anyValue kinds
    let otlp = json!({
        "resourceSpans": [{
            "scopeSpans": [{
                "spans": [
                    {
                        "name": "apply",
                        "startTimeUnixNano": "200",
                        "endTimeUnixNano": "250",
                        "attributes": [
                            { "key": "spock.action", "value": { "stringValue": "apply" } },
                            { "key": "spock.args", "value": { "arrayValue": { "values": [
                                { "stringValue": "p1" },
                                { "intValue": "7" }
                            ] } } },
                            { "key": "state.ok", "value": { "boolValue": true } },
                            { "key": "spock.state.score", "value": { "doubleValue": 1.5 } },
                            { "key": "state.meta", "value": { "kvlistValue": { "values": [
                                { "key": "n", "value": { "intValue": 3 } }
                            ] } } }
                        ],
                        "events": [{
                            "name": "tick",
                            "timeUnixNano": "210",
                            "attributes": [
                                { "key": "action", "value": { "stringValue": "ev_step" } },
                                { "key": "state", "value": { "kvlistValue": { "values": [
                                    { "key": "e", "value": { "intValue": 1 } }
                                ] } } }
                            ]
                        }]
                    },
                    {
                        "name": "init",
                        "startTimeUnixNano": 100,
                        "endTimeUnixNano": 150,
                        "attributes": [
                            { "key": "spock.init", "value": { "boolValue": true } },
                            { "key": "state.ready", "value": { "boolValue": false } }
                        ]
                    },
                    {
                        "name": "fallback_action",
                        "startTimeUnixNano": "300",
                        "endTimeUnixNano": "310",
                        "attributes": [
                            { "key": "spock.arg", "value": { "stringValue": "x" } },
                            { "key": "state.count", "value": { "intValue": 2 } }
                        ]
                    },
                    {
                        "name": "noise_span",
                        "startTimeUnixNano": "400",
                        "endTimeUnixNano": "410",
                        "attributes": [
                            { "key": "http.method", "value": { "stringValue": "GET" } }
                        ]
                    }
                ]
            }]
        }]
    })
    .to_string();

    let otel_trace = from_otel_json_default(&otlp).unwrap();
    let otel_lines: Vec<Value> = otel_trace
        .text()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    // Sorted by start time: init (100), ev_step event + apply span (200), fallback_action (300)
    assert_eq!(otel_lines.len(), 4);
    assert_eq!(otel_lines[0], json!({ "state": { "ready": false } }));
    assert_eq!(otel_lines[1]["action"], json!("ev_step"));
    assert_eq!(otel_lines[2]["action"], json!("apply"));
    assert_eq!(otel_lines[2]["args"], json!(["p1", 7]));
    assert_eq!(otel_lines[2]["state"]["ok"], json!(true));
    assert_eq!(otel_lines[2]["state"]["meta"], json!({ "n": 3 }));
    assert_eq!(otel_lines[3]["action"], json!("fallback_action"));
    assert_eq!(otel_lines[3]["args"], json!(["x"]));

    // Custom OTLP mapper
    let custom_otel = from_otel_json(&otlp, default_otel_span_mapper).unwrap();
    assert_eq!(custom_otel.len(), 3);

    // Unrelated span directly returns None
    let unrelated = OtelSpan {
        name: "noop".to_owned(),
        start_time_unix_nano: 0,
        end_time_unix_nano: 1,
        attributes: Map::new(),
        events: vec![],
    };
    assert_eq!(default_otel_span_mapper(&unrelated), None);
}

#[test]
fn captured_record_and_target_filter_cover_all_event_forms() {
    // TargetFilter matching
    let def = TargetFilter::default();
    assert!(def.matches("spock"));
    assert!(def.matches("spock::engine"));
    assert!(!def.matches("spock_other"));
    assert!(TargetFilter::All.matches("anything"));

    // Span lookup (innermost wins) and field helpers
    let mut outer_fields = BTreeMap::new();
    outer_fields.insert("node".to_owned(), json!("n1"));
    outer_fields.insert("outer_only".to_owned(), json!(true));
    let mut inner_fields = BTreeMap::new();
    inner_fields.insert("node".to_owned(), json!("n2"));

    let mut fields = BTreeMap::new();
    fields.insert("action".to_owned(), json!("send"));
    fields.insert("arg0".to_owned(), json!("n1"));
    fields.insert("arg1".to_owned(), json!(7));
    fields.insert("flag".to_owned(), json!(true));
    fields.insert("count".to_owned(), json!(3));

    let rec = CapturedRecord {
        target: "spock::app".to_owned(),
        level: Level::Info,
        message: None,
        fields,
        spans: vec![
            CapturedSpan {
                name: "outer".to_owned(),
                target: "spock".to_owned(),
                fields: outer_fields,
            },
            CapturedSpan {
                name: "inner".to_owned(),
                target: "spock".to_owned(),
                fields: inner_fields,
            },
        ],
    };
    assert_eq!(rec.field_str("action"), Some("send"));
    assert_eq!(rec.field_i64("count"), Some(3));
    assert_eq!(rec.field_bool("flag"), Some(true));
    assert_eq!(rec.field("missing"), None);
    assert_eq!(rec.span_field("node"), Some(&json!("n2")));
    assert_eq!(rec.span_field("outer_only"), Some(&json!(true)));
    assert_eq!(rec.span_field("nope"), None);

    let ev = rec.into_default_event().unwrap();
    assert_eq!(
        ev,
        TraceEvent::Step {
            action: "send".to_owned(),
            args: vec![json!("n1"), json!(7)],
            state: json!({ "flag": true, "count": 3 }),
        }
    );

    // Raw JSON via `spock` string field and via raw JSON `message`
    let mut raw_fields = BTreeMap::new();
    raw_fields.insert("spock".to_owned(), json!(r#"{"action":"raw","args":[],"state":{"x":1}}"#));
    let raw_rec = CapturedRecord {
        target: "spock".to_owned(),
        level: Level::Debug,
        message: None,
        fields: raw_fields,
        spans: vec![],
    };
    assert!(matches!(raw_rec.into_default_event(), Some(TraceEvent::Raw(_))));

    let msg_json_rec = CapturedRecord {
        target: "spock".to_owned(),
        level: Level::Info,
        message: Some(r#"{"state":{"x":9}}"#.to_owned()),
        fields: BTreeMap::new(),
        spans: vec![],
    };
    assert!(matches!(msg_json_rec.into_default_event(), Some(TraceEvent::Raw(_))));

    // key=value message parsing with quotes, nested JSON arrays/objects, and `event=init`
    let kv_init = CapturedRecord {
        target: "spock".to_owned(),
        level: Level::Info,
        message: Some(r#"ignored event=init x=0 items=[1,2] label="a b""#.to_owned()),
        fields: BTreeMap::new(),
        spans: vec![],
    };
    assert_eq!(
        kv_init.into_default_event(),
        Some(TraceEvent::Init { state: json!({ "x": 0, "items": [1, 2], "label": "a b" }) })
    );

    // `args` as JSON string + `state` as JSON string + bare `Saw` + empty -> None
    let mut str_fields = BTreeMap::new();
    str_fields.insert("action".to_owned(), json!("go"));
    str_fields.insert("args".to_owned(), json!(r#"["a", 2]"#));
    str_fields.insert("state".to_owned(), json!(r#"{"v": 5}"#));
    let str_rec = CapturedRecord {
        target: "spock".to_owned(),
        level: Level::Warn,
        message: None,
        fields: str_fields,
        spans: vec![],
    };
    assert_eq!(
        str_rec.into_default_event(),
        Some(TraceEvent::Step {
            action: "go".to_owned(),
            args: vec![json!("a"), json!(2)],
            state: json!({ "v": 5 }),
        })
    );

    let mut saw_fields = BTreeMap::new();
    saw_fields.insert("v".to_owned(), json!(42));
    let saw_rec = CapturedRecord {
        target: "spock".to_owned(),
        level: Level::Trace,
        message: None,
        fields: saw_fields,
        spans: vec![],
    };
    assert_eq!(saw_rec.into_default_event(), Some(TraceEvent::Saw { state: json!({ "v": 42 }) }));

    let empty_rec = CapturedRecord {
        target: "spock".to_owned(),
        level: Level::Error,
        message: Some("plain log with no kv pairs".to_owned()),
        fields: BTreeMap::new(),
        spans: vec![],
    };
    assert_eq!(empty_rec.into_default_event(), None);

    // TraceEvent constructors
    assert_eq!(TraceEvent::init(json!({"a": 1})), TraceEvent::Init { state: json!({"a": 1}) });
    assert_eq!(TraceEvent::saw(json!({"a": 2})), TraceEvent::Saw { state: json!({"a": 2}) });
    assert_eq!(
        TraceEvent::step("f", (), json!({"a": 3})),
        TraceEvent::Step { action: "f".to_owned(), args: vec![], state: json!({"a": 3}) }
    );
    assert_eq!(
        TraceEvent::step("f", 7, json!({"a": 4})),
        TraceEvent::Step { action: "f".to_owned(), args: vec![json!(7)], state: json!({"a": 4}) }
    );
}

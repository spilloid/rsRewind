//! The real `rsrewind mcp` binary over real pipes: what an MCP client sees.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

#[path = "../../rsrewind-mcp/tests/common/mod.rs"]
mod fixture;

fn initialize(id: &str) -> Value {
    json!({"jsonrpc":"2.0", "id":id, "method":"initialize", "params": {
        "protocolVersion":"2025-11-25", "capabilities":{}, "clientInfo":{"name":"contract", "version":"1"}}})
}

fn session(data: &std::path::Path, messages: &[Value]) -> Fallible<Vec<Value>> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rsrewind"));
    cmd.arg("--data-dir").arg(data).arg("mcp");
    stdio(&mut cmd, messages)
}

fn stdio(cmd: &mut Command, messages: &[Value]) -> Fallible<Vec<Value>> {
    let mut messages = messages.to_vec();
    let bootstrap = messages.first().is_none_or(|m| m["method"] != "initialize");
    if bootstrap {
        messages.insert(0, initialize("test-init"));
        messages.insert(
            1,
            json!({"jsonrpc":"2.0", "method":"notifications/initialized"}),
        );
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdin = child.stdin.take().ok_or("stdin")?;
    for m in &messages {
        writeln!(stdin, "{m}")?;
    }
    drop(stdin); // end of input: the server exits
    let stdout = child.stdout.take().ok_or("stdout")?;
    let mut replies = BufReader::new(stdout)
        .lines()
        .map(|l| Ok(serde_json::from_str(&l?)?))
        .collect::<Fallible<Vec<Value>>>()?;
    let status = child.wait()?;
    assert!(status.success(), "{status}");
    if bootstrap {
        replies.remove(0);
    }
    Ok(replies)
}

#[test]
fn the_binary_speaks_mcp_on_stdio_and_is_off_by_default() -> Fallible<()> {
    let dir = tempfile::tempdir()?;
    let replies = session(
        dir.path(),
        &[
            initialize("1"),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "get_status", "arguments": {} } }),
        ],
    )?;
    assert_eq!(
        replies.len(),
        3,
        "only requests are answered, and nothing else is printed: {replies:?}"
    );
    assert_eq!(
        replies[0]["result"]["serverInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );
    let tools: Vec<&str> = replies[1]["result"]["tools"]
        .as_array()
        .ok_or("tools")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(tools, ["get_status"], "off by default");
    let status = &replies[2]["result"];
    assert_eq!(
        status["structuredContent"]["agent_access"]["enabled"], false,
        "{status}"
    );
    // The status went through the real CLI (`rsrewind status --json`).
    assert!(
        status["structuredContent"]["recorder"]["state"].is_string(),
        "{status}"
    );
    Ok(())
}

#[test]
fn every_workflow_runs_through_the_real_stdio_binary() -> Fallible<()> {
    let (_dir, data) = fixture::history()?;
    std::fs::write(
        data.root().join("config.toml"),
        "[mcp]\nenabled = true\nallow_screenshots = true\n",
    )?;
    let calls = [
        ("search", json!({"query":"linker"})),
        ("recent", json!({"limit":2})),
        ("moment_at", json!({"time":"4m"})),
        (
            "get_moment",
            json!({"moment":"this:3", "include_lines":true}),
        ),
        ("get_screenshot", json!({"moment":"this:3"})),
        ("list_gaps", json!({"since":"1h"})),
        ("list_sources", json!({})),
        ("get_status", json!({})),
        ("pause_recording", json!({"minutes":10})),
        ("moments_at_times", json!({"times":["4m"]})),
    ];
    let mut messages = vec![json!({"jsonrpc":"2.0", "id":0, "method":"tools/list"})];
    messages.extend(calls.iter().enumerate().map(|(id, (name, args))| json!({
        "jsonrpc":"2.0", "id":id+1, "method":"tools/call", "params":{"name":name, "arguments":args}})));
    let replies = session(data.root(), &messages)?;
    let tools = replies[0]["result"]["tools"].as_array().ok_or("tools")?;
    assert_eq!(tools.len(), calls.len());
    for (index, (name, _)) in calls.iter().enumerate() {
        assert!(
            tools.iter().any(|tool| tool["name"] == *name),
            "{name} missing"
        );
        assert_eq!(
            replies[index + 1]["result"]["isError"],
            false,
            "{name}: {}",
            replies[index + 1]
        );
        if let Some(tool) = tools.iter().find(|tool| tool["name"] == *name)
            && let Some(schema) = tool.get("outputSchema")
        {
            assert_schema(schema, &replies[index + 1]["result"]["structuredContent"])?;
        }
    }
    assert_eq!(
        replies[1]["result"]["structuredContent"]["moments"][0]["moment"],
        "this:3"
    );
    assert_eq!(
        replies[2]["result"]["structuredContent"]["moments"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    assert_eq!(
        replies[4]["result"]["structuredContent"]["text"],
        "error: linker failed with exit code 1"
    );
    assert_eq!(replies[5]["result"]["content"][0]["type"], "image");
    // Protective action shares the CLI's monotone pause semantics and persisted control table.
    let store = rsrewind_storage::Store::open(&data)?;
    assert!(matches!(
        store.read_control()?,
        rsrewind_core::CaptureState::Paused { until: Some(_) }
    ));
    Ok(())
}

/// Validate the actual advertised output contracts, rather than mirroring a result fixture.
fn assert_schema(schema: &Value, value: &Value) -> Fallible<()> {
    let matches_type = |kind: &str| match kind {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    };
    let correct_type = match &schema["type"] {
        Value::String(kind) => matches_type(kind),
        Value::Array(kinds) => kinds.iter().filter_map(Value::as_str).any(matches_type),
        _ => false,
    };
    assert!(correct_type, "{value} does not match {schema}");
    if let Some(object) = value.as_object() {
        if let Some(required) = schema["required"].as_array() {
            for key in required {
                assert!(
                    object.contains_key(key.as_str().ok_or("required key")?),
                    "missing {key}"
                );
            }
        }
        if let Some(properties) = schema["properties"].as_object() {
            for (key, field) in object {
                if let Some(definition) = properties.get(key) {
                    assert_schema(definition, field)?;
                } else {
                    assert_ne!(schema["additionalProperties"], false, "unexpected {key}");
                }
            }
        }
    }
    if let Some(array) = value.as_array() {
        if let Some(max) = schema["maxItems"].as_u64() {
            assert!(array.len() <= max as usize);
        }
        if let Some(items) = schema.get("items") {
            for item in array {
                assert_schema(items, item)?;
            }
        }
    }
    if let (Some(text), Some(max)) = (value.as_str(), schema["maxLength"].as_u64()) {
        assert!(text.chars().count() <= max as usize);
    }
    Ok(())
}

#[test]
fn disabling_an_open_connection_revokes_history_immediately() -> Fallible<()> {
    let (_dir, data) = fixture::history()?;
    let path = data.root().join("config.toml");
    std::fs::write(&path, "[mcp]\nenabled = true\n")?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_rsrewind"))
        .arg("--data-dir")
        .arg(data.root())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let result = (|| -> Fallible<()> {
        let mut input = child.stdin.take().ok_or("stdin")?;
        let mut output = BufReader::new(child.stdout.take().ok_or("stdout")?);
        writeln!(input, "{}", initialize("init"))?;
        let mut line = String::new();
        output.read_line(&mut line)?;
        assert!(serde_json::from_str::<Value>(&line)?["result"].is_object());
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )?;
        for (id, enabled) in [(1, true), (2, false), (3, true)] {
            std::fs::write(&path, format!("[mcp]\nenabled = {enabled}\n"))?;
            writeln!(
                input,
                "{}",
                json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":"search","arguments":{"query":"linker"}}})
            )?;
            line.clear();
            output.read_line(&mut line)?;
            let reply: Value = serde_json::from_str(&line)?;
            assert_eq!(reply["result"]["isError"], !enabled, "{reply}");
        }
        std::fs::write(&path, "malformed [toml")?;
        writeln!(
            input,
            "{}",
            json!({"jsonrpc":"2.0","id":4,"method":"tools/list"})
        )?;
        line.clear();
        output.read_line(&mut line)?;
        let reply: Value = serde_json::from_str(&line)?;
        assert_eq!(reply["result"]["tools"].as_array().map(Vec::len), Some(1));
        drop(input);
        Ok(())
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

#[test]
fn enable_turns_the_tools_on() -> Fallible<()> {
    let dir = tempfile::tempdir()?;
    let out = Command::new(env!("CARGO_BIN_EXE_rsrewind"))
        .arg("--data-dir")
        .arg(dir.path())
        .args(["mcp", "--enable"])
        .output()?;
    assert!(out.status.success());
    assert!(String::from_utf8(out.stdout)?.contains("leaves this"));
    let replies = session(
        dir.path(),
        &[json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })],
    )?;
    assert_eq!(
        replies[0]["result"]["tools"].as_array().map(Vec::len),
        Some(rsrewind_mcp::tool_names().len() - 1),
        "all but screenshots"
    );
    Ok(())
}

#[test]
fn support_replay_over_stdio() -> Fallible<()> {
    use rsrewind_core::{BgraFrame, DataDir, EventKind, MonitorInfo, OcrBlock, Timestamp};
    use rsrewind_storage::{NewVisualState, Observation, Store, media};

    const BASE: i64 = 1_796_126_400_000;
    let dir = tempfile::tempdir()?;
    let data = DataDir::new(dir.path());
    let store = Store::open(&data)?;
    let session_id = store.begin_session(Timestamp(BASE), "fixture", "test")?;
    let add_display = |name: &str, left, primary| -> Fallible<_> {
        Ok(store.upsert_monitor(
            &MonitorInfo {
                device_name: name.into(),
                left,
                top: 0,
                width: 16,
                height: 16,
                dpi: 96,
                primary,
            },
            Timestamp(BASE),
        )?)
    };
    let right = add_display("BB-right-full-device-id", 16, false)?;
    let laptop = add_display("ZZ-laptop-full-device-id", 0, true)?;
    let left = add_display("AA-left-full-device-id", -16, false)?;
    let write = |monitor, start: i64, end: i64, shade, text: Option<&str>| -> Fallible<_> {
        let at = Timestamp(BASE + start);
        let file = rsrewind_core::paths::media_relative_path(at, monitor);
        // A spatial gradient makes the expected crop origin distinguishable after WebP decoding.
        let pixels = (0..16_u8)
            .flat_map(|y| (0..16_u8).flat_map(move |x| [shade, x * 16, y * 16, 255]))
            .collect();
        let frame = BgraFrame {
            width: 16,
            height: 16,
            stride: 64,
            pixels,
        };
        let bytes = media::encode_webp(&frame, 80)?;
        media::write_webp_exclusive(&data, &file, &bytes)?;
        let visual = store.insert_visual_state(&NewVisualState {
            monitor,
            captured_at: at,
            media_path: file.clone(),
            width: 16,
            height: 16,
            byte_size: bytes.len() as u64,
            fingerprint: None,
            ocr_enabled: text.is_some(),
        })?;
        if let Some(text) = text {
            store.save_ocr(
                visual,
                &file,
                &[OcrBlock {
                    text: text.into(),
                    x: 1.0,
                    y: 2.0,
                    width: 3.0,
                    height: 2.0,
                    confidence: None,
                    line_index: 0,
                }],
                "fixture",
                1,
            )?;
        }
        let mut last = None;
        for point in [start, end] {
            last = Some(store.record_observation(&Observation {
                session: session_id,
                monitor,
                visual_state: visual,
                application: None,
                window: None,
                at: Timestamp(BASE + point),
                max_gap_ms: 20_000,
            })?);
        }
        Ok((visual, last.ok_or("fixture missed observation")?))
    };
    let (error, observation) = write(right, 0, 19_000, 40, Some("LNK-17: test link failed"))?;
    write(laptop, 0, 19_000, 140, Some("Unrelated synthetic cart"))?;
    for tick in 0..220 {
        let start = 1 + tick * 40;
        write(left, start, start, (tick % 255) as u8, None)?;
    }
    // A recent burst of changes on the left would push both quiet displays off a global page.
    write(left, 9_999, 19_000, 33, None)?;
    store.record_marker(
        session_id,
        EventKind::Paused,
        Timestamp(BASE + 20_000),
        None,
    )?;
    store.record_marker(
        session_id,
        EventKind::Resumed,
        Timestamp(BASE + 30_000),
        None,
    )?;
    let (retest, _) = write(right, 35_001, 42_000, 15, Some("RETEST PASSED"))?;
    write(
        laptop,
        35_001,
        42_000,
        140,
        Some("Unrelated synthetic cart"),
    )?;
    write(left, 35_001, 42_000, 100, None)?;

    let history = rsrewind_query::History::open(&data);
    let camera = Timestamp(BASE + 10_125);
    let page = history.window(rsrewind_query::SourceFilter::All, camera, 20)?;
    assert!(page.iter().any(|entry| entry.event_id == observation));
    let one = history.moments_at_times(&[camera], |_| true, None, false, 1)?;
    assert_eq!(one[0].displays.len(), 1);
    assert!(one[0].truncated);
    let other = history.moments_at_times(&[camera], |source| source.is_some(), None, false, 10)?;
    assert!(other[0].displays.is_empty());

    let config = data.root().join("config.toml");
    std::fs::write(
        &config,
        "[mcp]\nenabled = true\nallow_screenshots = true\nmax_age_days = 0\n",
    )?;
    let rpc = |name: &str, args: Value| {
        json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":name,"arguments":args}
        })
    };
    let (times, speech_refs) = if let Some(binary) = std::env::var_os("TULDMI_MCP_BIN") {
        let library =
            std::env::var_os("TULDMI_REPLAY_FIXTURE_DIR").ok_or("set TULDMI_REPLAY_FIXTURE_DIR")?;
        let mut command = Command::new(binary);
        let conversation = rpc(
            "conversation_at",
            json!({"time":"2026-12-01T12:00:10.125Z"}),
        );
        let start = std::time::Instant::now();
        let replies = stdio(
            command.arg("mcp").arg("--data-dir").arg(&library),
            std::slice::from_ref(&conversation),
        )?;
        let events = replies[0]["result"]["structuredContent"]["conversation"]["events"]
            .as_array()
            .ok_or("tuldMi events")?;
        assert_eq!(events.len(), 3, "one conversation, three events");
        let ids = events
            .iter()
            .map(|event| event["id"].as_str().ok_or("event ID"))
            .collect::<Result<Vec<_>, _>>()?;
        let get: Vec<_> = ids
            .iter()
            .map(|id| rpc("get_event", json!({"id": id})))
            .collect();
        let event_replies = stdio(&mut command, &get)?;
        let elapsed = start.elapsed();
        assert_eq!(event_replies.len(), events.len());
        let mut times = Vec::new();
        for (reply, offset) in event_replies.iter().zip([10_125, 22_375, 40_625]) {
            let time = reply["result"]["structuredContent"]["event"]["segments"][0]["at_ms"]
                .as_i64()
                .ok_or("precise tuldMi segment time")?;
            assert_eq!(time, BASE + offset);
            times.push(
                Timestamp(time)
                    .to_utc()
                    .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            );
        }
        assert_eq!(times.len(), 3);
        let requests = std::iter::once(&conversation).chain(&get);
        let responses = replies.iter().chain(&event_replies);
        eprintln!(
            "synthetic tuldMi stdio, four calls: {} request bytes, {} response bytes, {:.2?}. Latency includes two stdio startups and shutdowns.",
            requests
                .map(Value::to_string)
                .map(|s| s.len())
                .sum::<usize>(),
            responses
                .map(Value::to_string)
                .map(|s| s.len())
                .sum::<usize>(),
            elapsed
        );
        if let Some(library) = std::env::var_os("TULDMI_REPLAY_REMOTE_OFF_DIR") {
            let mut off = Command::new(command.get_program());
            let off_replies = stdio(
                off.arg("mcp").arg("--data-dir").arg(library),
                &[conversation],
            )?;
            assert_eq!(
                off_replies[0]["result"]["structuredContent"]["conversation"],
                Value::Null
            );
            eprintln!(
                "Remote-off tuldMi returns no conversation; the screen note uses rsRewind evidence only."
            );
        }
        (times, Some(ids.join(", ")))
    } else {
        (
            [
                "2026-12-01T12:00:10.125Z",
                "2026-12-01T12:00:22.375Z",
                "2026-12-01T12:00:40.625Z",
            ]
            .map(str::to_string)
            .to_vec(),
            None,
        )
    };
    let batch = rpc(
        "moments_at_times",
        json!({ "times": times, "include_excerpt": true }),
    );
    let start = std::time::Instant::now();
    let messages = session(data.root(), std::slice::from_ref(&batch))?;
    let elapsed = start.elapsed();
    let result = &messages[0]["result"]["structuredContent"]["results"];
    assert_eq!(result[0]["time_ms"], BASE + 10_125);
    assert_eq!(result[0]["displays"].as_array().map(Vec::len), Some(3));
    assert_eq!(result[1]["status"], "no_evidence");
    assert_eq!(result[1]["displays"], json!([]));
    assert_eq!(result[2]["displays"].as_array().map(Vec::len), Some(3));
    let right_display = |row: &Value, id| -> Fallible<String> {
        let hit = row["displays"]
            .as_array()
            .ok_or("displays")?
            .iter()
            .find(|display| display["monitor"] == "BB-right-full-device-id")
            .ok_or("right display")?;
        assert_eq!(hit["moment"], format!("this:{id}"));
        Ok(hit["moment"].as_str().ok_or("moment ID")?.to_string())
    };
    let ids = [
        right_display(&result[0], error.0)?,
        right_display(&result[2], retest.0)?,
    ];
    let screenshots = ids.each_ref().map(|id| {
        rpc(
            "get_screenshot",
            json!({
                "moment":id, "crop":{"x":1, "y":2, "width":3, "height":2}
            }),
        )
    });
    let start = std::time::Instant::now();
    let images = session(data.root(), &screenshots)?;
    let image_elapsed = start.elapsed();
    assert_eq!(images.len(), 2);
    for (image, visual) in images.iter().zip([error, retest]) {
        assert_eq!(image["result"]["isError"], false, "{image}");
        assert_eq!(image["result"]["content"][0]["mimeType"], "image/webp");
        assert!(
            image["result"]["content"][1]["text"]
                .as_str()
                .is_some_and(|text| text.contains("(3x2)"))
        );
        let encoded = image["result"]["content"][0]["data"]
            .as_str()
            .ok_or("encoded pixels")?;
        let cropped = rsrewind_query::history::decode_webp(&decode_base64(encoded)?)?;
        assert_eq!((cropped.width, cropped.height), (3, 2));
        let detail = history
            .visual_detail(None, visual)?
            .ok_or("original screenshot")?;
        let original = history.media().frame(None, &detail.media_path)?;
        assert_ne!(
            original.pixels[..12],
            original.pixels[2 * original.stride as usize + 4..2 * original.stride as usize + 16]
        );
        for y in 0..2 {
            let src = (y + 2) * original.stride as usize + 4;
            let dst = y * cropped.stride as usize;
            assert_eq!(
                &cropped.pixels[dst..dst + 12],
                &original.pixels[src..src + 12]
            );
        }
    }
    eprintln!(
        "synthetic rsRewind stdio, one batch: {} request bytes, {} response bytes, {:.2?}; two crops: {} request bytes, {} response bytes, {:.2?}. Latencies include stdio startup and shutdown.",
        serde_json::to_vec(&batch)?.len(),
        serde_json::to_vec(&messages[0])?.len(),
        elapsed,
        screenshots
            .iter()
            .map(Value::to_string)
            .map(|s| s.len())
            .sum::<usize>(),
        images
            .iter()
            .map(Value::to_string)
            .map(|s| s.len())
            .sum::<usize>(),
        image_elapsed
    );
    if let Some(refs) = speech_refs {
        eprintln!(
            "Synthetic support note\nReported issue: LNK-17 reproduced at 12:00:10.125Z ({}).\nWork: The speaker reported a cache reset. Screen capture was paused at 12:00:22.375Z, so there is no screen evidence for the reset.\nVerification: RETEST PASSED on the same display at 12:00:40.625Z ({}).\nNext action: Ask the reporter to confirm the next normal run.\nSpeech events: {refs}.",
            ids[0], ids[1],
        );
    }
    std::fs::write(&config, "[mcp]\nenabled = true\nmax_age_days = 0\n")?;
    let denied = session(data.root(), &screenshots[..1])?;
    assert_eq!(denied[0]["result"]["isError"], true);
    let text_only = session(data.root(), std::slice::from_ref(&batch))?;
    assert_eq!(
        text_only[0]["result"]["structuredContent"]["results"],
        *result
    );
    std::fs::write(&config, "[mcp]\nenabled = false\n")?;
    let disabled = session(data.root(), &[batch])?;
    assert_eq!(disabled[0]["result"]["isError"], true);
    Ok(())
}

fn decode_base64(value: &str) -> Fallible<Vec<u8>> {
    let mut pending_bits = 0_u32;
    let mut pending = 0_u32;
    let mut decoded = Vec::new();
    for b in value.bytes().take_while(|byte| *byte != b'=') {
        let six = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid image base64".into()),
        };
        pending = (pending << 6) | u32::from(six);
        pending_bits += 6;
        if pending_bits >= 8 {
            pending_bits -= 8;
            decoded.push((pending >> pending_bits) as u8);
        }
    }
    Ok(decoded)
}

// SPDX-License-Identifier: AGPL-3.0-or-later
// SPDX-FileCopyrightText: 2026 Jareer Abdullah

//! `concat-cli serve` asked to end as a terminal asks: Ctrl+C sent to it
//! and to every process it started. The server stops in order - its
//! caller hears its export cancelled, the render's files go with it - and
//! the process ends as a finished run does.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Sends `call` and reads up to the reply that carries its id.
fn call(writer: &mut TcpStream, reader: &mut impl BufRead, call: Value) -> Value {
    writeln!(writer, "{call}").expect("writes");
    loop {
        let line = read(reader).expect("a reply");
        if line.get("id") == call.get("id") {
            return line;
        }
    }
}

/// The next line, or `None` at the end of the stream.
fn read(reader: &mut impl BufRead) -> Option<Value> {
    let mut line = String::new();
    match reader.read_line(&mut line).expect("reads in time") {
        0 => None,
        _ => Some(serde_json::from_str(&line).expect("a JSON line")),
    }
}

/// The names in `folder` that are an export's half-written files.
fn temporaries(folder: &Path) -> Vec<String> {
    std::fs::read_dir(folder)
        .expect("a folder")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".concat-"))
        .collect()
}

#[test]
fn ctrl_c_stops_the_server_in_order_and_the_caller_hears_its_export_end() {
    use std::os::unix::process::CommandExt;

    let scratch = std::env::temp_dir().join(format!("concat-cli-serve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).expect("a scratch folder");
    let mut child = Command::new(env!("CARGO_BIN_EXE_concat-cli"))
        .args(["serve", "--json", "127.0.0.1:0", "--root"])
        .arg(&scratch)
        .env("HOME", &scratch)
        .env("XDG_CONFIG_HOME", scratch.join(".config"))
        .env("XDG_DATA_HOME", scratch.join(".local/share"))
        .env_remove("CONCAT_API_TOKEN")
        .env_remove("CONCAT_EXPORT_IN_PROCESS")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        // A group of its own, as a terminal's foreground job is, so the
        // request reaches the export's worker too.
        .process_group(0)
        .spawn()
        .expect("concat-cli starts");
    let mut said = BufReader::new(child.stdout.take().expect("its output"));
    let (mut address, mut token) = (None, None);
    while address.is_none() || token.is_none() {
        let mut line = String::new();
        assert_ne!(said.read_line(&mut line).expect("reads"), 0, "it ended");
        if let Some((_, at)) = line.trim().split_once("JSON-RPC on ") {
            address = Some(at.to_owned());
        }
        if let Some((_, minted)) = line.trim().split_once("token ") {
            token = Some(minted.to_owned());
        }
    }
    let stream = TcpStream::connect(address.expect("an address")).expect("connects");
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .expect("a timeout");
    let mut writer = stream.try_clone().expect("a second handle");
    let mut reader = BufReader::new(stream);
    let welcomed = call(
        &mut writer,
        &mut reader,
        json!({ "jsonrpc": "2.0", "id": 0, "method": "auth", "params": { "token": token } }),
    );
    assert_eq!(welcomed["result"], json!({}), "{welcomed}");

    let created = call(
        &mut writer,
        &mut reader,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "project.create",
            "params": {
                "location": scratch.to_string_lossy(), "name": "Long",
                "video": { "width": 320, "height": 180, "rateNum": 30, "rateDen": 1 },
            },
        }),
    );
    assert!(created["result"]["project"].is_object(), "{created}");
    let path = scratch.join("Long").to_string_lossy().into_owned();
    let titled = call(
        &mut writer,
        &mut reader,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "edit.apply",
            "params": {
                "path": path,
                "command": {
                    "op": "addTextClip", "start": 0.0, "duration": 600.0, "above": true,
                    "style": { "content": "Long", "background": "#202020ff" },
                },
            },
        }),
    );
    assert!(titled.get("result").is_some(), "{titled}");
    let started = call(
        &mut writer,
        &mut reader,
        json!({
            "jsonrpc": "2.0", "id": 3, "method": "export.run",
            "params": {
                "path": path,
                "output": scratch.join("long.mp4").to_string_lossy(),
                "preset": "ultrafast",
            },
        }),
    );
    let job = started["result"]["job"].clone();
    assert!(job.is_string(), "{started}");
    loop {
        let event = read(&mut reader).expect("its progress");
        assert_ne!(event["method"], "export.failed", "{event}");
        if event["method"] == "export.progress" && event["params"]["frame"].as_i64() > Some(0) {
            break;
        }
    }

    let group = format!("-{}", child.id());
    let sent = Command::new("kill")
        .args(["-INT", "--", &group])
        .status()
        .expect("kill runs");
    assert!(sent.success());

    let mut ended = None;
    while let Some(line) = read(&mut reader) {
        if line["params"]["job"] == job && line["method"] != "export.progress" {
            ended = Some(line);
        }
    }
    let ended = ended.expect("the export's end before the stream's");
    assert_eq!(ended["method"], "export.failed", "{ended}");
    assert_eq!(ended["params"]["error"]["code"], "cancelled", "{ended}");

    let until = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().expect("waits") {
            break status;
        }
        assert!(Instant::now() < until, "still running after Ctrl+C");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "{status}");
    assert_eq!(temporaries(&scratch), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&scratch);
}

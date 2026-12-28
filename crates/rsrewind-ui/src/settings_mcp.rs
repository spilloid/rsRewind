//! A one-request, content-free probe of the installed CLI's stdio transport.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use iced::Task;
use iced::futures::channel::oneshot;

const REQUEST: &[u8] = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"rsRewind Settings\",\"version\":\"1\"}}}\n";
const LIMIT: u64 = 16_384;

pub(super) fn run(root: PathBuf) -> Task<bool> {
    let (send, recv) = oneshot::channel();
    let _ = std::thread::Builder::new()
        .name("mcp-connection-test".into())
        .spawn(move || {
            let _ = send.send(probe(&root).unwrap_or(false));
        });
    Task::perform(recv, |value| value.unwrap_or(false))
}

fn probe(root: &Path) -> Option<bool> {
    let exe = std::env::current_exe().ok()?;
    let mut child = Command::new(exe)
        .arg("--data-dir")
        .arg(root)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let io = std::thread::Builder::new()
        .name("mcp-handshake-pipes".into())
        .spawn(move || {
            stdin?.write_all(REQUEST).ok()?;
            let mut output = Vec::new();
            stdout?.take(LIMIT + 1).read_to_end(&mut output).ok()?;
            Some(output)
        });
    let deadline = Instant::now() + Duration::from_secs(3);
    while io.is_ok() && Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => {
                return Some(valid_response(&io.ok()?.join().ok()??));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            _ => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    None
}

fn valid_response(output: &[u8]) -> bool {
    if output.len() as u64 > LIMIT {
        return false;
    }
    let Ok(response) = serde_json::from_slice::<serde_json::Value>(output) else {
        return false;
    };
    response["jsonrpc"] == "2.0"
        && response["id"] == 1
        && response
            .pointer("/result/serverInfo/name")
            .and_then(|v| v.as_str())
            == Some("rsrewind")
        && response
            .pointer("/result/protocolVersion")
            .and_then(|v| v.as_str())
            == Some("2025-06-18")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_malformed_and_unrelated_handshakes() {
        assert!(valid_response(br#"{"jsonrpc":"2.0","id":1,"result":{"serverInfo":{"name":"rsrewind"},"protocolVersion":"2025-06-18"}}"#));
        assert!(!valid_response(br#"{"jsonrpc":"2.0","id":1,"result":{"serverInfo":{"name":"other"},"protocolVersion":"2025-06-18"}}"#));
        assert!(!valid_response(br#"{"jsonrpc":"2.0","id":2,"result":{"serverInfo":{"name":"rsrewind"},"protocolVersion":"2025-06-18"}}"#));
        assert!(!valid_response(&vec![b' '; LIMIT as usize + 1]));
    }
}

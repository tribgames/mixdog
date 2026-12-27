//! The cases of `ssh-host-store.test.mjs`, `port-forward-store.test.mjs` and `window-restore.test.mjs`, and of the
//! store, redeem and presence parts of `remote-hosts.ts`.

use std::path::Path;

use mixdog_rt::DurabilityIo;
use mixdog_testkit::entry_names;
use mixdog_testkit::read_string;
use mixdog_testkit::write;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

use crate::host_store::SshHostRecord;
use crate::host_store::SshHostStore;
use crate::paths::ConnectionsPaths;
use crate::port_forward_store::PortForwardStore;
use crate::port_forward_store::SavedPortForward;
use crate::remote_hosts::PairRedeemError;
use crate::remote_hosts::ParsedRemoteHostLink;
use crate::remote_hosts::RemoteHostStore;
use crate::remote_hosts::parse_remote_host_link;
use crate::remote_hosts::redeem_pair_code;
use crate::remote_hosts::remote_host_id;
use crate::window_restore_store::WindowRestoreStore;

fn paths(dir: &Path) -> ConnectionsPaths {
    ConnectionsPaths::new(dir)
}

fn host(id: &str, name: &str, target: &str, last: u64) -> SshHostRecord {
    SshHostRecord { id: id.to_string(), name: name.to_string(), target: target.to_string(), last_connected_at: Some(last.into()), settings: None }
}

fn ids(hosts: &[SshHostRecord]) -> Vec<String> {
    hosts.iter().map(|host| host.id.clone()).collect()
}

fn aside(dir: &Path, file: &str) -> Vec<String> {
    entry_names(dir).into_iter().map(|name| name.to_string_lossy().into_owned()).filter(|name| name.starts_with(&format!("{file}.corrupt-"))).collect()
}

fn stored(dir: &Path, file: &str) -> Value {
    serde_json::from_str(&read_string(dir.join(file))).unwrap()
}

fn forward(port: u16) -> SavedPortForward {
    SavedPortForward { remote_port: port, local_port: port }
}

const DEVICE: &str = "0123456789abcdef0123456789abcdef";

#[test]
fn a_pairing_link_names_a_host_by_its_route_and_never_carries_a_credential() {
    let link = parse_remote_host_link(&format!("  https://relay.example.com/d/{DEVICE}?x=1#f  ")).unwrap();
    assert_eq!(link, ParsedRemoteHostLink { url: format!("https://relay.example.com/d/{DEVICE}/"), device_id: DEVICE.to_string() });
    let uuid = "0123ABCD-0123-4567-89ab-0123456789AB";
    assert_eq!(parse_remote_host_link(&format!("https://r.example/d/{uuid}/")).unwrap().device_id, uuid.to_ascii_lowercase());
    assert!(parse_remote_host_link(&format!("http://127.0.0.1:8080/d/{DEVICE}/")).is_some());
    assert!(parse_remote_host_link(&format!("http://relay.example.com/d/{DEVICE}/")).is_none());
    assert!(parse_remote_host_link(&format!("https://user:pw@relay.example.com/d/{DEVICE}/")).is_none());
    assert!(parse_remote_host_link("https://relay.example.com/d/short/").is_none());
    assert_eq!(parse_remote_host_link(&format!("https://relay.example.com/D/{DEVICE}")).unwrap().url, format!("https://relay.example.com/d/{DEVICE}/"));
    assert!(parse_remote_host_link("not a link").is_none());
}

/// A relay on a loopback port that answers each request it gets with the next of `answers` (a whole HTTP response)
/// and sends the request it read through the channel. Returns its origin.
async fn relay(answers: Vec<String>) -> (String, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (seen, received) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        for answer in answers {
            let Ok((mut socket, _)) = listener.accept().await else { return };
            let mut request = vec![0u8; 8192];
            let mut length = 0;
            // The head, then as much body as the length it names.
            loop {
                let read = socket.read(&mut request[length..]).await.unwrap_or(0);
                length += read;
                let text = String::from_utf8_lossy(&request[..length]).into_owned();
                let wanted = text
                    .split("\r\n\r\n")
                    .next()
                    .and_then(|head| {
                        head.lines().find_map(|line| line.to_ascii_lowercase().strip_prefix("content-length:").map(|n| n.trim().parse::<usize>().unwrap_or(0)))
                    })
                    .unwrap_or(0);
                if read == 0 || text.split_once("\r\n\r\n").is_some_and(|(_, body)| body.len() >= wanted) {
                    let _ = seen.send(text);
                    break;
                }
            }
            let _ = socket.write_all(answer.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (origin, received)
}

fn http(status: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

#[tokio::test]
async fn a_right_code_is_redeemed_once_with_the_hosts_name_cut_to_80() {
    let long = "n".repeat(100);
    let body = json!({ "deviceId": DEVICE, "ticket": "t-1", "name": long }).to_string();
    let (origin, mut seen) = relay(vec![http("200 OK", &body)]).await;
    let redeemed = redeem_pair_code(&origin, "482917").await.unwrap();
    assert_eq!((redeemed.device_id.as_str(), redeemed.ticket.as_str(), redeemed.name.len()), (DEVICE, "t-1", 80));
    let request = seen.recv().await.unwrap();
    assert!(request.starts_with("POST /pair-code/resolve "));
    assert!(request.ends_with("{\"code\":\"482917\"}"));
}

#[tokio::test]
async fn redeem_parses_older_relay() {
    // An older relay answers without JSON: that is "not available", not a crash.
    let (origin, _) = relay(vec![http("404 Not Found", "<html>no such route</html>")]).await;
    assert_eq!(redeem_pair_code(&origin, "482917").await.unwrap_err(), PairRedeemError::NotAvailable);
    let (origin, _) = relay(vec![http("200 OK", "ok")]).await;
    assert_eq!(redeem_pair_code(&origin, "482917").await.unwrap_err(), PairRedeemError::NotAvailable);
    let (origin, _) = relay(vec![http("404 Not Found", "{\"status\":\"invalid-code\"}")]).await;
    let wrong = redeem_pair_code(&origin, "482917").await.unwrap_err();
    assert_eq!(wrong.to_string(), "The code is wrong or has expired.");
    let (origin, _) = relay(vec![http("429 Too Many Requests", "{\"retryAfter\":12}")]).await;
    assert_eq!(redeem_pair_code(&origin, "482917").await.unwrap_err().to_string(), "Too many attempts. Try again in 12 seconds.");
    let (origin, _) = relay(vec![http("429 Too Many Requests", "{}")]).await;
    assert_eq!(redeem_pair_code(&origin, "482917").await.unwrap_err().to_string(), "Too many attempts. Try again in 60 seconds.");
}

fn io() -> DurabilityIo {
    mixdog_rt::testing::tokens().durability_io
}
#[tokio::test]
async fn saved_servers_persist_as_id_name_target_and_last_connected_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let store = SshHostStore::load(&paths(dir.path()), io()).await;
    store.save(host("a", "vps", "root@vps.example.com", 10)).await.unwrap();
    store.save(host("b", "gpu-box", "gpu-box", 20)).await.unwrap();
    assert_eq!(ids(&store.list()), ["b", "a"]);
    let file = stored(dir.path(), "ssh-hosts.json");
    assert_eq!(file["hosts"][1], json!({ "id": "a", "name": "vps", "target": "root@vps.example.com", "lastConnectedAt": 10 }));
    assert_eq!(file["version"], 1);
    let reloaded = SshHostStore::load(&paths(dir.path()), io()).await;
    assert_eq!(reloaded.list(), store.list());
    assert_eq!(reloaded.find_by_target("gpu-box"), Some(host("b", "gpu-box", "gpu-box", 20)));
}
#[tokio::test]
async fn saving_an_id_again_updates_in_place_and_rename_and_forget_touch_only_that_entry() {
    let dir = tempfile::tempdir().unwrap();
    let store = SshHostStore::load(&paths(dir.path()), io()).await;
    store.save(host("a", "vps", "root@vps.example.com", 10)).await.unwrap();
    store.save(host("b", "gpu", "gpu", 20)).await.unwrap();
    store.save(host("a", "vps", "root@vps.example.com", 30)).await.unwrap();
    assert_eq!(store.list().len(), 2);
    assert_eq!(store.get("a").unwrap().last_connected_at, Some(30.into()));
    store.rename("a", "  My VPS  ").await.unwrap();
    assert_eq!(store.get("a").unwrap().name, "My VPS");
    store.rename("a", "   ").await.unwrap();
    assert_eq!(store.get("a").unwrap().name, "My VPS", "an empty name is ignored");
    store.forget("a").await.unwrap();
    assert_eq!(ids(&store.list()), ["b"]);
}
#[tokio::test]
async fn unreadable_files_and_invalid_entries_load_as_an_empty_or_shorter_list() {
    let dir = tempfile::tempdir().unwrap();
    assert!(SshHostStore::load(&paths(dir.path()), io()).await.list().is_empty());
    write(dir.path().join("ssh-hosts.json"), "{not json");
    assert!(SshHostStore::load(&paths(dir.path()), io()).await.list().is_empty());
    let rows = [host("a", "ok", "root@host", 1), host("b", "bad", "-oProxyCommand=x", 1), host("", "noid", "host", 1), host("c", "", "host", 1)];
    let document =
        json!({ "hosts": rows.iter().map(|row| json!({ "id": row.id, "name": row.name, "target": row.target, "lastConnectedAt": 1 })).collect::<Vec<_>>() });
    write(dir.path().join("ssh-hosts.json"), document.to_string());
    assert_eq!(ids(&SshHostStore::load(&paths(dir.path()), io()).await.list()), ["a"]);
}
#[tokio::test]
async fn settings_are_saved_with_the_entry_and_survive_a_save_of_the_same_id() {
    let dir = tempfile::tempdir().unwrap();
    let store = SshHostStore::load(&paths(dir.path()), io()).await;
    store.save(host("a", "vps", "root@vps.example.com", 1)).await.unwrap();
    store.update_settings("a", &json!({ "remoteCwd": "~/work", "autoReconnect": false })).await.unwrap();
    store.save(host("a", "renamed", "root@vps.example.com", 99)).await.unwrap();
    let reloaded = SshHostStore::load(&paths(dir.path()), io()).await;
    let settings = serde_json::to_value(reloaded.get("a").unwrap().settings).unwrap();
    assert_eq!(settings, json!({ "remoteCwd": "~/work", "autoReconnect": false }));
    assert_eq!(reloaded.get("a").unwrap().name, "renamed");
    reloaded.update_settings("a", &json!({})).await.unwrap();
    assert_eq!(reloaded.get("a").unwrap().settings, None);
}

#[tokio::test]
async fn a_damaged_model_login_in_the_file_falls_back_to_this_pcs_logins() {
    let dir = tempfile::tempdir().unwrap();
    let rows = json!({ "version": 1, "hosts": [
        { "id": "own", "name": "a", "target": "root@10.0.0.1", "lastConnectedAt": 1, "settings": { "modelLogin": "server" } },
        { "id": "odd", "name": "c", "target": "root@10.0.0.3", "lastConnectedAt": 1, "settings": { "modelLogin": "cloud" } },
    ] });
    write(dir.path().join("ssh-hosts.json"), rows.to_string());
    let store = SshHostStore::load(&paths(dir.path()), io()).await;
    assert_eq!(serde_json::to_value(store.get("own").unwrap().settings).unwrap(), json!({ "modelLogin": "server" }));
    assert_eq!(store.get("odd").unwrap().settings, None);
    store.update_settings("own", &json!({ "modelLogin": "pc", "remoteCwd": "~" })).await.unwrap();
    let reloaded = SshHostStore::load(&paths(dir.path()), io()).await;
    assert_eq!(serde_json::to_value(reloaded.get("own").unwrap().settings).unwrap(), json!({ "remoteCwd": "~" }));
}
#[tokio::test]
async fn damaged_file_kept_aside() {
    let dir = tempfile::tempdir().unwrap();
    let store = SshHostStore::load(&paths(dir.path()), io()).await;
    store.save(host("a", "vps", "root@vps.example.com", 10)).await.unwrap();
    store.save(host("b", "gpu-box", "gpu-box", 20)).await.unwrap();
    write(dir.path().join("ssh-hosts.json"), "\0\0\0\0\0\0");
    let reloaded = SshHostStore::load(&paths(dir.path()), io()).await;
    assert_eq!(ids(&reloaded.list()), ["a"], "the copy kept before the last write is restored");
    let kept = aside(dir.path(), "ssh-hosts.json");
    assert_eq!(kept.len(), 1);
    assert_eq!(read_string(dir.path().join(&kept[0])), "\0\0\0\0\0\0");
    assert_eq!(stored(dir.path(), "ssh-hosts.json")["hosts"][0]["id"], "a");
}
#[tokio::test]
async fn a_damaged_list_with_no_backup_starts_empty_but_keeps_its_bytes() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path().join("ssh-hosts.json"), "{\"hosts\": [");
    let store = SshHostStore::load(&paths(dir.path()), io()).await;
    assert!(store.list().is_empty());
    store.save(host("n", "new", "new-box", 1)).await.unwrap();
    assert_eq!(ids(&SshHostStore::load(&paths(dir.path()), io()).await.list()), ["n"]);
    assert!(!aside(dir.path(), "ssh-hosts.json").is_empty());
}
#[tokio::test]
async fn a_nul_filled_or_truncated_forward_file_loads_none_is_kept_aside_and_later_saves_persist() {
    for (damage, bytes) in [("nul-filled", vec![0u8; 90]), ("truncated", b"{\"version\":1,\"hosts\":{\"box\":[{\"remotePo".to_vec())] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path().join("port-forwards.json"), bytes);
        let store = PortForwardStore::new(&paths(dir.path()), io());
        assert!(store.get("box").await.unwrap().is_empty(), "{damage}");
        assert!(!aside(dir.path(), "port-forwards.json").is_empty(), "{damage}");
        store.set("box", &[forward(3000)]).await.unwrap();
        assert_eq!(PortForwardStore::new(&paths(dir.path()), io()).get("box").await.unwrap(), [forward(3000)], "{damage}");
    }
}
#[tokio::test]
async fn a_forward_save_keeps_the_replaced_list_which_a_damaged_file_is_restored_from() {
    let dir = tempfile::tempdir().unwrap();
    let store = PortForwardStore::new(&paths(dir.path()), io());
    store.set("box", &[forward(3000)]).await.unwrap();
    store.set("box", &[forward(3000), forward(5173)]).await.unwrap();
    write(dir.path().join("port-forwards.json"), vec![0u8; 90]);
    assert_eq!(PortForwardStore::new(&paths(dir.path()), io()).get("box").await.unwrap(), [forward(3000)]);
}
#[tokio::test]
async fn a_forward_read_that_fails_is_not_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("port-forwards.json");
    // A directory where the file belongs cannot be read as a file.
    mixdog_testkit::create_dir(&file);
    let store = PortForwardStore::new(&paths(dir.path()), io());
    assert!(store.get("box").await.is_err());
    mixdog_testkit::remove_dir_all(&file);
    write(&file, json!({ "version": 1, "hosts": { "box": [{ "remotePort": 8080, "localPort": 8080 }] } }).to_string());
    assert_eq!(store.get("box").await.unwrap(), [forward(8080)]);
}
#[tokio::test]
async fn a_nul_filled_or_truncated_restore_list_reads_as_the_defaults_and_later_changes_persist() {
    for (damage, bytes) in [("nul-filled", vec![0u8; 120]), ("truncated", b"{\"version\":1,\"enabled\":false,\"op".to_vec())] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path().join("server-windows.json"), bytes);
        let restore = WindowRestoreStore::new(&paths(dir.path()), io());
        assert!(restore.enabled().await.unwrap(), "{damage}");
        assert!(!aside(dir.path(), "server-windows.json").is_empty(), "{damage}");
        restore.remember("box").await.unwrap();
        assert_eq!(stored(dir.path(), "server-windows.json"), json!({ "version": 1, "enabled": true, "open": ["box"] }), "{damage}");
        assert!(WindowRestoreStore::new(&paths(dir.path()), io()).enabled().await.unwrap(), "{damage}");
    }
}
#[tokio::test]
async fn a_restore_read_that_fails_is_not_remembered() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("server-windows.json");
    mixdog_testkit::create_dir(&file);
    let restore = WindowRestoreStore::new(&paths(dir.path()), io());
    assert!(restore.enabled().await.is_err());
    mixdog_testkit::remove_dir_all(&file);
    write(&file, json!({ "version": 1, "enabled": false, "open": [] }).to_string());
    assert!(!restore.enabled().await.unwrap());
}
#[tokio::test]
async fn remote_hosts_are_saved_renamed_touched_and_forgotten() {
    let dir = tempfile::tempdir().unwrap();
    let store = RemoteHostStore::load(&paths(dir.path()), io()).await;
    let link = parse_remote_host_link(&format!("https://relay.example.com/d/{DEVICE}/")).unwrap();
    let added = store.add(&link, "").await.unwrap();
    assert_eq!(added.name, "relay.example.com \u{b7} 01234567");
    assert_eq!(added.id, remote_host_id(&link.url));
    assert_eq!(store.add(&link, "Desk PC").await.unwrap().name, "Desk PC");
    assert_eq!(store.list().len(), 1);
    store.rename(&added.id, "  Mine  ").await.unwrap();
    assert_eq!(store.get(&added.id).unwrap().name, "Mine");
    assert_eq!(stored(dir.path(), "remote-hosts.json")["hosts"][0]["name"], "Desk PC");
    store.rename(&added.id, "").await.unwrap();
    assert_eq!(store.get(&added.id).unwrap().name, "Desk PC");
    store.touch(&added.id).await.unwrap();
    assert!(store.get(&added.id).unwrap().last_connected_at.is_some());
    assert_eq!(RemoteHostStore::load(&paths(dir.path()), io()).await.list().len(), 1);
    store.forget(&added.id).await.unwrap();
    assert!(store.list().is_empty());
}

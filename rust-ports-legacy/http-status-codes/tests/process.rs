use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
};

const ID: &str = "com.tezbar.native.http-status-codes";

struct Host {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    next: u32,
}

impl Host {
    fn start() -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_tezbar-http-status-codes"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let output = BufReader::new(child.stdout.take().unwrap());
        let mut host = Self {
            child,
            input,
            output,
            next: 0,
        };
        let hello = host.read();
        assert_eq!(hello["id"], ID);
        assert_eq!(hello["protocol"], 1);
        host
    }

    fn read(&mut self) -> Value {
        let mut line = String::new();
        assert_ne!(self.output.read_line(&mut line).unwrap(), 0);
        serde_json::from_str(&line).unwrap()
    }

    fn send(&mut self, frame: Value) {
        writeln!(self.input, "{frame}").unwrap();
        self.input.flush().unwrap();
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        effect: Option<(&str, Value, Value)>,
    ) -> Value {
        self.next += 1;
        let id = format!("h:00000000-0000-4000-8000-{:012x}", self.next);
        self.send(json!({"type":"request","id":id,"method":method,"params":params}));
        if let Some((method, params, result)) = effect {
            let call = self.read();
            assert_eq!(call["type"], "request");
            assert_eq!(call["method"], method);
            assert_eq!(call["params"], params);
            self.send(json!({"type":"response","id":call["id"],"result":result}));
        }
        let response = self.read();
        assert_eq!(response["id"], id);
        response
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn real_executable_opens_docs_copies_and_rejects_stale_actions() {
    let folder = tempfile::tempdir().unwrap();
    let mut host = Host::start();
    let ready = host.request(
        "initialize",
        json!({
            "protocol":1,"extensionId":ID,"platform":std::env::consts::OS,
            "dataDir":folder.path(),"tempDir":folder.path(),"packageDir":folder.path(),
            "grantedCapabilities":["shell.open","clipboard.write","clipboard.writeFiles"]
        }),
        None,
    );
    assert_eq!(ready["result"]["ready"], true, "{ready}");
    let view = host.request("session.open", json!({
        "sessionId":"status","commandName":"index","preferences":{"typeOfPerson":"dog"},"argumentValues":{}
    }), None);
    assert_eq!(
        view["result"]["root"]["props"]["isShowingDetail"], true,
        "{view}"
    );
    let stale = view["result"]["actions"][0]["id"].clone();
    let searched = host.request("session.call", json!({
        "sessionId":"status","operation":"extension:search-text-changed","payload":{"searchText":"207"}
    }), None);
    let actions = searched["result"]["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 3);
    let invoke = |action: &Value| {
        json!({
            "sessionId":"status","operation":"extension:invoke-action","payload":{"actionId":action}
        })
    };
    let rejected = host.request("session.call", invoke(&stale), None);
    assert_eq!(
        rejected["error"]["message"], "Action is no longer available",
        "{rejected}"
    );
    let docs = host.request(
        "session.call",
        invoke(&actions[0]["id"]),
        Some((
            "host.shell.open",
            json!({"target":"https://developer.mozilla.org/en-US/docs/Web/HTTP/Status"}),
            json!({"ok":true}),
        )),
    );
    assert_eq!(docs["result"]["mode"], "unchanged");
    let failed = host.request(
        "session.call",
        invoke(&actions[1]["id"]),
        Some(("host.clipboard.write", json!({"text":"207"}), json!(false))),
    );
    assert_eq!(
        failed["error"]["message"],
        "Tezbar could not complete the action"
    );
    let copied = host.request(
        "session.call",
        invoke(&actions[1]["id"]),
        Some((
            "host.clipboard.write",
            json!({"text":"207"}),
            json!({"ok":true}),
        )),
    );
    assert_eq!(copied["result"]["mode"], "unchanged");
    host.request("shutdown", json!({}), None);
    assert!(host.child.wait().unwrap().success());
}

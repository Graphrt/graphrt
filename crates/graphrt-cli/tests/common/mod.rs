//! Helpers shared by integration tests: a fake model endpoint and a local,
//! signed skill catalog.
#![allow(dead_code, clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// One answer of a [`FakeModel`].
#[derive(Clone, Debug)]
pub enum Reply {
    /// A text answer.
    Text(String),
    /// A turn that calls tools: `(name, arguments)` per call, the name as the
    /// model sees it (`read` for `files/read`). Call ids are `call_1`,
    /// `call_2` and so on across the whole conversation.
    Calls(Vec<(String, serde_json::Value)>),
}

impl Reply {
    pub fn text(text: &str) -> Self {
        Self::Text(text.to_owned())
    }

    /// A turn with one tool call.
    pub fn call(name: &str, arguments: serde_json::Value) -> Self {
        Self::Calls(vec![(name.to_owned(), arguments)])
    }
}

/// The API a [`FakeModel`] speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialect {
    /// OpenAI chat completions, streamed.
    OpenAi,
    /// Anthropic messages, streamed.
    Anthropic,
}

/// An OpenAI compatible endpoint on a local port (or an Anthropic one, from
/// [`FakeModel::anthropic`]). It answers each chat request with the next
/// answer (then with `ok`), and keeps what it was sent.
#[derive(Clone, Debug)]
pub struct FakeModel {
    /// The value for `OPENAI_BASE_URL` (`ANTHROPIC_BASE_URL` for [`FakeModel::anthropic`]).
    pub url: String,
    dialect: Dialect,
    requests: Arc<Mutex<Vec<String>>>,
}

impl FakeModel {
    pub fn start(answers: &[&str]) -> Self {
        Self::serve(Dialect::OpenAi, answers.iter().map(|answer| Reply::text(answer)).collect(), None)
    }

    /// [`FakeModel::start`], with a final usage chunk of `tokens` total tokens
    /// on every answer, as OpenAI sends with `stream_options.include_usage`.
    pub fn with_usage(answers: &[&str], tokens: u64) -> Self {
        Self::serve(Dialect::OpenAi, answers.iter().map(|answer| Reply::text(answer)).collect(), Some(tokens))
    }

    /// [`FakeModel::start`] with answers that may call tools.
    pub fn script(replies: Vec<Reply>) -> Self {
        Self::serve(Dialect::OpenAi, replies, None)
    }

    /// [`FakeModel::script`] as the Anthropic messages API.
    pub fn anthropic(replies: Vec<Reply>) -> Self {
        Self::serve(Dialect::Anthropic, replies, None)
    }

    fn serve(dialect: Dialect, answers: Vec<Reply>, usage: Option<u64>) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let url = match dialect {
            Dialect::OpenAi => format!("http://{address}/v1"),
            Dialect::Anthropic => format!("http://{address}"),
        };
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        let mut answers: VecDeque<Reply> = answers.into();
        let mut calls_made = 0usize;
        // The thread ends with the test process.
        std::thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { continue };
                let request = read_request(&mut socket);
                seen.lock().unwrap().push(request);
                let answer = answers.pop_front().unwrap_or_else(|| Reply::text("ok"));
                let body = match dialect {
                    Dialect::OpenAi => openai_stream(answer, usage, &mut calls_made),
                    Dialect::Anthropic => anthropic_stream(answer, &mut calls_made),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(head.as_bytes()).and_then(|()| socket.write_all(body.as_bytes()));
            }
        });
        Self { url, dialect, requests }
    }

    /// The requests received so far, oldest first, as raw HTTP text.
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// The JSON bodies of the requests received so far, oldest first.
    pub fn bodies(&self) -> Vec<serde_json::Value> {
        self.requests()
            .iter()
            .map(|request| {
                let body = request.split_once("\r\n\r\n").map_or("", |(_, body)| body);
                serde_json::from_str(body).unwrap_or(serde_json::Value::Null)
            })
            .collect()
    }

    /// The `(name, value)` pairs that point the `openai` provider at this endpoint.
    pub fn env(&self) -> Vec<(String, String)> {
        let (key, base) = match self.dialect {
            Dialect::OpenAi => ("OPENAI_API_KEY", "OPENAI_BASE_URL"),
            Dialect::Anthropic => ("ANTHROPIC_API_KEY", "ANTHROPIC_BASE_URL"),
        };
        vec![(key.to_owned(), "test-key".to_owned()), (base.to_owned(), self.url.clone())]
    }
}

/// An OpenAI chat completions stream of `answer`, with a usage chunk of
/// `usage` total tokens when given.
fn openai_stream(answer: Reply, usage: Option<u64>, calls_made: &mut usize) -> String {
    let (chunk, finish) = match answer {
        Reply::Text(answer) => (serde_json::json!({"choices": [{"index": 0, "delta": {"content": answer}}]}), "stop"),
        Reply::Calls(calls) => {
            let calls: Vec<serde_json::Value> = calls
                .into_iter()
                .enumerate()
                .map(|(index, (name, arguments))| {
                    *calls_made += 1;
                    serde_json::json!({"index": index, "id": format!("call_{calls_made}"), "type": "function",
                        "function": {"name": name, "arguments": arguments.to_string()}})
                })
                .collect();
            (serde_json::json!({"choices": [{"index": 0, "delta": {"tool_calls": calls}}]}), "tool_calls")
        }
    };
    let done = serde_json::json!({"choices": [{"index": 0, "delta": {}, "finish_reason": finish}]});
    let usage = usage.map_or_else(String::new, |total| {
        let completion = total / 2;
        let chunk = serde_json::json!({"choices": [], "usage": {
            "prompt_tokens": total - completion, "completion_tokens": completion, "total_tokens": total}});
        format!("data: {chunk}\n\n")
    });
    format!("data: {chunk}\n\ndata: {done}\n\n{usage}data: [DONE]\n\n")
}

/// An Anthropic messages stream of `answer`.
fn anthropic_stream(answer: Reply, calls_made: &mut usize) -> String {
    let event = |name: &str, data: serde_json::Value| format!("event: {name}\ndata: {data}\n\n");
    let mut body = event(
        "message_start",
        serde_json::json!({"type": "message_start", "message": {"usage": {"input_tokens": 10, "output_tokens": 1}}}),
    );
    let stop = match answer {
        Reply::Text(text) => {
            body += &event(
                "content_block_start",
                serde_json::json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
            );
            body += &event(
                "content_block_delta",
                serde_json::json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": text}}),
            );
            body += &event("content_block_stop", serde_json::json!({"type": "content_block_stop", "index": 0}));
            "end_turn"
        }
        Reply::Calls(calls) => {
            for (index, (name, arguments)) in calls.into_iter().enumerate() {
                *calls_made += 1;
                body += &event(
                    "content_block_start",
                    serde_json::json!({"type": "content_block_start", "index": index, "content_block":
                        {"type": "tool_use", "id": format!("call_{calls_made}"), "name": name, "input": {}}}),
                );
                body += &event(
                    "content_block_delta",
                    serde_json::json!({"type": "content_block_delta", "index": index, "delta":
                        {"type": "input_json_delta", "partial_json": arguments.to_string()}}),
                );
                body += &event("content_block_stop", serde_json::json!({"type": "content_block_stop", "index": index}));
            }
            "tool_use"
        }
    };
    body += &event(
        "message_delta",
        serde_json::json!({"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 20}}),
    );
    body + &event("message_stop", serde_json::json!({"type": "message_stop"}))
}

/// Read one HTTP request with its body.
fn read_request(socket: &mut std::net::TcpStream) -> String {
    let mut received = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = socket.read(&mut buffer).unwrap_or(0);
        if read == 0 {
            break;
        }
        received.extend_from_slice(&buffer[..read]);
        let seen = String::from_utf8_lossy(&received);
        let Some(head_end) = seen.find("\r\n\r\n") else { continue };
        let length = seen
            .lines()
            .find_map(|line| {
                line.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))
            })
            .unwrap_or(0usize);
        if received.len() >= head_end + 4 + length {
            break;
        }
    }
    String::from_utf8_lossy(&received).into_owned()
}

/// Plugin options that load nothing from the machine the tests run on.
#[cfg(feature = "serve")]
pub fn no_plugins() -> graphrt_cli::extensions::PluginOptions {
    graphrt_cli::extensions::PluginOptions {
        dirs: Vec::new(),
        no_default: true,
        trusted: Vec::new(),
        sandbox: None,
        pool: Default::default(),
        allow_private_network: false,
        env: Default::default(),
        #[cfg(feature = "plugin-env")]
        prepare_environments: false,
        #[cfg(feature = "plugin-env")]
        bundle_process_plugins: false,
    }
}

#[cfg(all(feature = "skills", feature = "plugins"))]
pub mod catalog {
    //! A skill catalog in a scratch directory: `index-v2.json` and archives
    //! behind `file://` URLs, signed with a throwaway minisign key.

    use std::io::Write;
    use std::path::{Path, PathBuf};
    use std::sync::OnceLock;

    use sha2::{Digest, Sha256};

    pub const SKILL: &str = "---\nname: kebijakan-refund\ndescription: Menilai permintaan refund. Gunakan saat pelanggan meminta uang kembali.\nmetadata:\n  version: \"1.0.0\"\n  display_name: Kebijakan Refund dan Retur\nallowed-tools: shopify/get_order\n---\n# Menilai permintaan refund\n\n1. Kumpulkan nomor pesanan.\n";

    pub struct Catalog {
        pub root: PathBuf,
    }

    impl Drop for Catalog {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    /// The key the tests name as the trusted catalog key.
    pub fn key_pair() -> &'static minisign::KeyPair {
        static KEY_PAIR: OnceLock<minisign::KeyPair> = OnceLock::new();
        KEY_PAIR.get_or_init(|| minisign::KeyPair::generate_unencrypted_keypair().expect("test key pair"))
    }

    pub fn sign_with(key: &minisign::KeyPair, file: &Path) {
        let bytes = std::fs::read(file).unwrap();
        let comment = "graphrt-plugins index-v2.json plugins=0 generated_at=test";
        let signature =
            minisign::sign(Some(&key.pk), &key.sk, std::io::Cursor::new(bytes), Some(comment), None).unwrap();
        std::fs::write(format!("{}.minisig", file.display()), signature.into_string()).unwrap();
    }

    pub fn sha256_hex(bytes: &[u8]) -> String {
        Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect()
    }

    /// A `.tar.gz` of regular files (`type_flag` `0`) and, for one test, a link (`2`).
    pub fn tar_gz(entries: &[(&str, u8, &[u8], &str)]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (path, type_flag, content, link) in entries {
            let mut header = [0u8; 512];
            header[..path.len()].copy_from_slice(path.as_bytes());
            let octal = |field: &mut [u8], value: u64| {
                let text = format!("{value:0width$o}\0", width = field.len() - 1);
                field.copy_from_slice(text.as_bytes());
            };
            octal(&mut header[100..108], 0o644);
            octal(&mut header[108..116], 0);
            octal(&mut header[116..124], 0);
            octal(&mut header[124..136], content.len() as u64);
            octal(&mut header[136..148], 0);
            header[156] = *type_flag;
            header[157..157 + link.len()].copy_from_slice(link.as_bytes());
            header[257..263].copy_from_slice(b"ustar\0");
            header[263..265].copy_from_slice(b"00");
            header[148..156].copy_from_slice(b"        ");
            let checksum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
            header[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
            tar.extend_from_slice(&header);
            tar.extend_from_slice(content);
            tar.resize(tar.len().div_ceil(512) * 512, 0);
        }
        tar.resize(tar.len() + 1024, 0);
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(&tar).unwrap();
        encoder.finish().unwrap()
    }

    pub fn skill_archive(skill_md: &str) -> Vec<u8> {
        tar_gz(&[
            ("kebijakan-refund/SKILL.md", b'0', skill_md.as_bytes(), ""),
            ("kebijakan-refund/references/matriks.md", b'0', b"| hari | keputusan |\n", ""),
        ])
    }

    impl Catalog {
        pub fn new() -> Self {
            Self { root: graphrt_core::private_fs::create_fresh_temp_dir("graphrt-skill-catalog").unwrap() }
        }

        pub fn file_url(&self, name: &str) -> String {
            let path = self.root.join("catalog").join(name);
            let text = path.to_string_lossy().replace('\\', "/");
            if text.starts_with('/') { format!("file://{text}") } else { format!("file:///{text}") }
        }

        /// Write an archive and return its catalog entry.
        pub fn publish(&self, version: &str, archive: &[u8]) -> serde_json::Value {
            let name = format!("skill-kebijakan-refund-{version}.tar.gz");
            std::fs::create_dir_all(self.root.join("catalog")).unwrap();
            std::fs::write(self.root.join("catalog").join(&name), archive).unwrap();
            serde_json::json!({
                "name": "kebijakan-refund", "display_name": "Kebijakan Refund dan Retur", "version": version,
                "description": "Menilai permintaan refund.", "tarball_url": self.file_url(&name),
                "sha256": sha256_hex(archive), "size_bytes": archive.len(), "publisher": "graphrt",
            })
        }

        /// Write `index-v2.json` with `skills` (unsigned) and return its path.
        pub fn write_index(&self, skills: &[serde_json::Value]) -> PathBuf {
            let index = serde_json::json!({
                "schema": 2, "generated_at": "2026-11-27T10:00:00Z", "plugins": [], "skills": skills,
            });
            let path = self.root.join("catalog/index-v2.json");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, serde_json::to_vec(&index).unwrap()).unwrap();
            path
        }

        pub fn signed_index(&self, skills: &[serde_json::Value]) -> PathBuf {
            let path = self.write_index(skills);
            sign_with(key_pair(), &path);
            path
        }
    }
}

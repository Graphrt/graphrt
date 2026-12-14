//! End-to-end tests of the `graphrt` binary on the offline examples.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::PathBuf;
use std::process::{Command, Output};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_graphrt"))
}

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../examples").join(name)
}

fn run(args: &[&str]) -> Output {
    bin().args(args).output().expect("spawn graphrt")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn temp_path(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("graphrt-cli-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir.join(name)
}

#[test]
fn version_lists_features() {
    let out = run(&["version"]);
    assert!(out.status.success());
    assert!(stdout(&out).starts_with("graphrt "));
}

#[test]
fn validate_all_examples() {
    let mut names = vec!["hello.yaml", "branching.yaml", "approval.yaml"];
    if cfg!(feature = "code") {
        names.push("iteration.yaml");
    }
    if cfg!(feature = "http") {
        names.push("http.yaml");
    }
    if cfg!(feature = "llm") {
        names.extend(["chatbot.yaml", "research-agent.yaml", "supabase-chatbot/agent.yaml"]);
    }
    for name in names {
        let path = example(name);
        let out = run(&["validate", path.to_str().expect("utf8 path")]);
        assert!(out.status.success(), "{name}: {}", stderr(&out));
    }
}

#[test]
fn validate_rejects_invalid_workflow() {
    let path = temp_path("bad.yaml");
    std::fs::write(
        &path,
        "graph:\n  nodes:\n    - {id: a, type: start}\n  edges:\n    - {source: a, target: missing}\n",
    )
    .expect("write");
    let out = run(&["validate", path.to_str().expect("utf8")]);
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("missing"), "{}", stderr(&out));
}

#[test]
fn inspect_shows_inputs() {
    let path = example("hello.yaml");
    let out = run(&["inspect", path.to_str().expect("utf8")]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(text.contains("name") && text.contains("required"), "{text}");
    assert!(text.contains("status: valid"), "{text}");
}

#[test]
fn run_hello_json() {
    let path = example("hello.yaml");
    let out =
        run(&["run", path.to_str().expect("utf8"), "--input", "name=Ada", "--input", "excited:=true", "-o", "json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json output");
    assert_eq!(json["status"], "succeeded");
    assert_eq!(json["outputs"]["greeting"], "Hello, Ada!!!");
}

#[test]
fn run_missing_required_input_fails() {
    let path = example("hello.yaml");
    let out = run(&["run", path.to_str().expect("utf8")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stderr(&out).contains("name"), "{}", stderr(&out));
}

#[test]
fn run_branching_text_streams_answer() {
    let path = example("branching.yaml");
    let out = run(&["run", path.to_str().expect("utf8"), "--input", "priority:=9", "--input", "subject=DB down"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "URGENT: paging on-call for 'DB down' (priority 9)");

    let out = run(&["run", path.to_str().expect("utf8"), "--input", "priority=5", "--input", "subject=Typo"]);
    assert_eq!(stdout(&out).trim(), "Queued 'Typo' for the support team (priority 5)");
}

#[test]
fn run_events_is_ndjson() {
    let path = example("hello.yaml");
    let out = run(&["run", path.to_str().expect("utf8"), "--input", "name=Ada", "-o", "events"]);
    assert!(out.status.success());
    let types: Vec<String> = stdout(&out)
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).expect("ndjson line")["type"].as_str().unwrap_or("").to_owned()
        })
        .collect();
    assert_eq!(types.first().map(String::as_str), Some("run_started"));
    assert_eq!(types.last().map(String::as_str), Some("run_succeeded"));
    assert!(types.iter().any(|t| t == "node_succeeded"));
}

#[test]
#[cfg(feature = "code")]
fn run_iteration_with_code() {
    let path = example("iteration.yaml");
    let out = run(&[
        "run",
        path.to_str().expect("utf8"),
        "--input",
        r#"orders=[{"sku":"A","qty":2,"price":3.5},{"sku":"B","qty":1,"price":10}]"#,
        "-o",
        "json",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json["outputs"]["lines"][1]["total"], 10);
    assert!(json["outputs"]["summary"].as_str().unwrap_or_default().contains("Grand total: 17"));
}

/// An iteration whose code body fails for every item above 1.
#[cfg(feature = "code")]
fn failing_iteration(extra: &str) -> PathBuf {
    let path = temp_path(&format!("failing-iteration{}.yaml", extra.len()));
    let workflow = format!(
        r#"version: 1
graph:
  nodes:
    - {{ id: start, type: start, variables: [{{ variable: items, type: "array[number]" }}] }}
    - id: each
      type: iteration
      iterator_selector: [start, items]
      output_selector: [work, r]
      error_handle_mode: continue-on-error
{extra}
    - {{ id: each_start, type: iteration-start, parent: each }}
    - id: work
      type: code
      parent: each
      code: |
        function main({{ n }}) {{ if (n > 1) throw new Error("bad item " + n); return {{ r: n * 2 }}; }}
      variables: [{{ variable: n, value_selector: [each, item] }}]
      outputs: {{ r: {{ type: number }} }}
    - {{ id: end, type: end, outputs: [{{ variable: out, value_selector: [each, output] }}] }}
  edges:
    - {{ source: start, target: each }}
    - {{ source: each_start, target: work }}
    - {{ source: each, target: end }}
"#
    );
    std::fs::write(&path, workflow).expect("write workflow");
    path
}

#[test]
#[cfg(feature = "code")]
fn run_json_lists_the_errors_of_failed_iteration_items() {
    let path = failing_iteration("");
    let out = run(&["run", path.to_str().expect("utf8"), "-i", "items=[1,2,3]", "-o", "json"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json["outputs"]["out"], serde_json::json!([2, null, null]));
    let errors = json["errors"].as_array().expect("errors");
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(errors[0]["node_id"], "work");
    assert_eq!(errors[0]["frame"], "each[1]");
    assert_eq!(errors[0]["error_type"], "code_error");
    assert_eq!(errors[0]["error"], "Error: bad item 2");
    assert_eq!(errors[0]["handled"], false);

    let text = run(&["run", path.to_str().expect("utf8"), "-i", "items=[1,2,3]"]);
    assert!(text.status.success(), "{}", stderr(&text));
    assert!(stderr(&text).contains("warning: node `work` failed in `each[2]`: Error: bad item 3"), "{}", stderr(&text));
}

#[test]
#[cfg(feature = "code")]
fn run_json_has_no_errors_key_when_no_node_failed() {
    let path = failing_iteration("");
    let out = run(&["run", path.to_str().expect("utf8"), "-i", "items=[1]", "-o", "json"]);
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json["status"], "succeeded");
    assert!(json.get("errors").is_none(), "{json}");
}

#[test]
#[cfg(feature = "code")]
fn iteration_above_max_failed_ratio_fails_the_run() {
    let path = failing_iteration("      max_failed_ratio: 0.5");
    let out = run(&["run", path.to_str().expect("utf8"), "-i", "items=[1,2,3]", "-o", "json"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json["status"], "failed");
    assert_eq!(json["error_type"], "failed_ratio_exceeded");
    assert!(json["error"].as_str().unwrap_or_default().contains("bad item"), "{json}");

    let within = run(&["run", path.to_str().expect("utf8"), "-i", "items=[1,0,2]", "-o", "json"]);
    assert!(within.status.success(), "{}", stdout(&within));
}

#[test]
fn run_approval_pauses_and_writes_snapshot() {
    let path = example("approval.yaml");
    let snap = temp_path("approval-pause.snapshot.json");
    let out = run(&[
        "run",
        path.to_str().expect("utf8"),
        "--input",
        "amount:=1200",
        "--input",
        "reason=Laptop",
        "--snapshot-out",
        snap.to_str().expect("utf8"),
    ]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stderr(&out).contains("human_input"));
    let snapshot: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&snap).expect("snapshot")).expect("json");
    assert_eq!(snapshot["root"]["nodes"]["review"]["status"], "paused");
}

#[test]
fn run_approval_resume_completes() {
    let path = example("approval.yaml");
    let snap = temp_path("approval-resume.snapshot.json");
    let wf = path.to_str().expect("utf8");
    let snap_s = snap.to_str().expect("utf8");
    let out = run(&["run", wf, "--input", "amount:=50", "--input", "reason=Lunch", "--snapshot-out", snap_s]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));

    let out = run(&[
        "run",
        wf,
        "--resume",
        snap_s,
        "--resume-input",
        r#"review={"action":"approve","values":{"note":"fine"}}"#,
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).trim(), "Approved 50 (fine)");
}

#[test]
#[cfg(not(feature = "llm"))]
fn inspect_reports_missing_node_kinds() {
    let path = example("chatbot.yaml");
    let out = run(&["inspect", path.to_str().expect("utf8")]);
    assert!(out.status.success());
    assert!(stdout(&out).contains("not available: missing plugin or build feature"), "{}", stdout(&out));
}

#[test]
fn resume_input_requires_snapshot() {
    let path = example("approval.yaml");
    let out = run(&["run", path.to_str().expect("utf8"), "--resume-input", "review={}"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn nodes_lists_the_catalog() {
    let out = run(&["nodes"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("if-else"));
    let out = run(&["nodes", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("json");
    assert!(json.as_array().expect("array").iter().any(|d| d["kind"] == "start"));
    let out = run(&["nodes", "--kind", "loop", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("json");
    assert_eq!(json["container"], true);
    let out = run(&["nodes", "--kind", "nope"]);
    assert_eq!(out.status.code(), Some(2));
}

/// `run` of a workflow with a python `code` node and `--allow-python-subprocess`, once more when (and only
/// when) the first run failed with exactly the 10000 ms time limit of the code node.
///
/// `python_code_requires_explicit_opt_in` checks the opt in and the answer, not how fast python starts. A
/// Windows runner stalls a process start for about 10 s at times: the test took 0.2 s in every green job and
/// 11.1 to 11.4 s in the red ones (queue runs 48221055772, 48224585122 and 48243668798), and the limit is the
/// product's (a workflow can only lower it), so the test cannot raise it. Any other error, and a second time
/// limit, fail the test at once.
fn run_allowing_python_once_more_on_a_start_stall(workflow: &str) -> Output {
    const TIME_LIMIT: &str = "python code exceeded the 10000 ms time limit";
    let args = ["run", workflow, "--input", "n:=7", "--output", "json", "--allow-python-subprocess"];
    let first = run(&args);
    if !first.status.success() && format!("{}{}", stdout(&first), stderr(&first)).contains(TIME_LIMIT) {
        eprintln!("python hit the 10 s limit at its start, running once more");
        return run(&args);
    }
    first
}

/// What tells a hung python from a starved one, for the Windows runs where the code node's python hit its
/// 10 s limit twice (queue run 48252320192, 20.7 s, while `python3 --version` took 0.4 s a moment later).
/// Called only when the test is about to fail. The product's child gets `env_clear` plus `PATH`,
/// `PYTHONIOENCODING` and `SYSTEMROOT` (crates/graphrt-code/src/python.rs), so each variant below times the
/// same command line with another environment: the interpreter with the whole environment, the product's
/// (with and without `SYSTEMROOT`) and the product's plus `TEMP`, `TMP` and `USERPROFILE`. Then it runs the
/// workflow once more, and 6 s into the run reports the python processes: their threads and wait reasons,
/// CPU times and parents, which say whether they sit in a wait (the pipe, stdin) or run.
#[cfg(windows)]
fn python_start_diagnostics(workflow: &str) -> String {
    use std::fmt::Write as _;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const PROBE: [&str; 4] = ["-I", "-S", "-c", "import io, json, sys, traceback; print(1)"];
    let path = std::env::var("PATH").unwrap_or_default();
    let mut report = String::new();
    let _ = writeln!(
        report,
        "diagnostics: PATH has {} entries, first: {:?}; SYSTEMROOT={:?} TEMP={:?} USERPROFILE={:?}",
        path.split(';').count(),
        path.split(';').take(8).collect::<Vec<_>>(),
        std::env::var_os("SYSTEMROOT"),
        std::env::var_os("TEMP"),
        std::env::var_os("USERPROFILE")
    );
    let where_python = Command::new("where").arg("python3").output().ok();
    let _ = writeln!(
        report,
        "where python3: {}",
        where_python.map(|o| String::from_utf8_lossy(&o.stdout).replace("\r\n", " | ")).unwrap_or_default()
    );
    let tasks = Command::new("tasklist").args(["/FO", "CSV", "/NH"]).output().ok();
    let tasks = tasks.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let _ = writeln!(
        report,
        "processes: {} in all, {} python, {} graphrt",
        tasks.lines().count(),
        tasks.lines().filter(|line| line.to_lowercase().contains("python")).count(),
        tasks.lines().filter(|line| line.to_lowercase().contains("graphrt")).count()
    );

    // The same spawn with four environments, each given 12 s.
    type Configure = fn(&mut Command, &str);
    let variants: [(&str, Configure); 4] = [
        ("whole environment", |_, _| {}),
        ("env_clear + PATH + PYTHONIOENCODING (no SYSTEMROOT)", |command, path| {
            command.env_clear().env("PATH", path).env("PYTHONIOENCODING", "utf-8");
        }),
        ("the product's: + SYSTEMROOT", |command, path| {
            command.env_clear().env("PATH", path).env("PYTHONIOENCODING", "utf-8");
            if let Some(root) = std::env::var_os("SYSTEMROOT") {
                command.env("SYSTEMROOT", root);
            }
        }),
        ("the product's + TEMP, TMP, USERPROFILE", |command, path| {
            command.env_clear().env("PATH", path).env("PYTHONIOENCODING", "utf-8");
            for name in ["SYSTEMROOT", "TEMP", "TMP", "USERPROFILE"] {
                if let Some(value) = std::env::var_os(name) {
                    command.env(name, value);
                }
            }
        }),
    ];
    for (label, configure) in variants {
        let mut command = Command::new("python3");
        command.args(PROBE).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        configure(&mut command, &path);
        let started = Instant::now();
        let outcome = match command.spawn() {
            Err(error) => format!("cannot start: {error}"),
            Ok(mut child) => loop {
                match child.try_wait() {
                    Ok(Some(status)) => break format!("exited {status} in {:?}", started.elapsed()),
                    Ok(None) if started.elapsed() > Duration::from_secs(12) => {
                        let _ = child.kill();
                        break "still running after 12 s, killed".to_owned();
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                    Err(error) => break format!("wait failed: {error}"),
                }
            },
        };
        let _ = writeln!(report, "python3 {label}: {outcome}");
    }

    // The workflow once more, with the python processes looked at 6 s in.
    let started = Instant::now();
    let mut run = bin();
    run.args(["run", workflow, "--input", "n:=7", "--output", "json", "--allow-python-subprocess"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match run.spawn() {
        Err(error) => {
            let _ = writeln!(report, "graphrt run: cannot start: {error}");
        }
        Ok(mut child) => {
            let mut inspected = false;
            let outcome = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break format!("exited {status} in {:?}", started.elapsed()),
                    Ok(None) if started.elapsed() > Duration::from_secs(14) => {
                        let _ = child.kill();
                        break "still running after 14 s, killed".to_owned();
                    }
                    Ok(None) => {
                        if !inspected && started.elapsed() > Duration::from_secs(6) {
                            inspected = true;
                            let script = "Get-CimInstance Win32_Process | Where-Object { $_.Name -like 'python*' -or $_.Name -like 'graphrt*' } | \
                                 ForEach-Object { $p = Get-Process -Id $_.ProcessId -ErrorAction SilentlyContinue; \
                                 '{0} pid {1} parent {2} threads {3} handles {4} cpu {5} kernel {6} user {7} waits: {8}' -f \
                                 $_.Name, $_.ProcessId, $_.ParentProcessId, $_.ThreadCount, $_.HandleCount, \
                                 $(if ($p) { $p.CPU } else { '?' }), $_.KernelModeTime, $_.UserModeTime, \
                                 $(if ($p) { ($p.Threads | ForEach-Object { '' + $_.ThreadState + '/' + $_.WaitReason }) -join ',' } else { '?' }) }";
                            let seen = Command::new("powershell").args(["-NoProfile", "-Command", script]).output();
                            let _ = writeln!(
                                report,
                                "6 s into a run of the workflow:\n{}",
                                seen.map(|o| format!(
                                    "{}{}",
                                    String::from_utf8_lossy(&o.stdout),
                                    String::from_utf8_lossy(&o.stderr)
                                ))
                                .unwrap_or_default()
                            );
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    Err(error) => break format!("wait failed: {error}"),
                }
            };
            let _ = writeln!(report, "graphrt run of the workflow: {outcome}");
        }
    }
    report
}

#[cfg(not(windows))]
fn python_start_diagnostics(_workflow: &str) -> String {
    String::new()
}

#[test]
#[cfg(feature = "python")]
fn python_code_requires_explicit_opt_in() {
    let wf = temp_path("python.yaml");
    std::fs::write(
        &wf,
        "graph:\n  nodes:\n    - {id: start, type: start, variables: [{variable: n, type: number, required: true}]}\n    \
         - id: py\n      type: code\n      code_language: python3\n      code: \"def main(n):\\n    return {'sq': n * n}\"\n      \
         variables: [{variable: n, value_selector: [start, n]}]\n    \
         - {id: end, type: end, outputs: [{variable: sq, value_selector: [py, sq]}]}\n  \
         edges: [{source: start, target: py}, {source: py, target: end}]\n",
    )
    .expect("write workflow");
    let wf = wf.to_str().expect("utf8");
    let out = run(&["run", wf, "--input", "n:=7", "--output", "json"]);
    assert_eq!(out.status.code(), Some(1), "{}", stdout(&out));
    assert!(stdout(&out).contains("sandbox"), "{}", stdout(&out));

    let started = std::time::Instant::now();
    let out = run_allowing_python_once_more_on_a_start_stall(wf);
    let elapsed = started.elapsed();
    let python = ["python3", "python"].iter().find_map(|name| {
        let started = std::time::Instant::now();
        let probe = Command::new(name).arg("--version").output().ok()?;
        Some(format!("{name}: {} in {:?}", String::from_utf8_lossy(&probe.stdout).trim(), started.elapsed()))
    });
    assert!(
        out.status.success(),
        "{} {}\nrun took {elapsed:?}, interpreter probe: {python:?}\n{}",
        stdout(&out),
        stderr(&out),
        python_start_diagnostics(wf)
    );
    let json: serde_json::Value = serde_json::from_str(&stdout(&out)).expect("json");
    assert_eq!(json["outputs"]["sq"], 49);
}

/// A provider is built when something uses it: a file that lists a provider whose
/// key is unset still runs a workflow that does not use it, and a node (here
/// `--model`) that does use it fails naming the variable.
#[test]
#[cfg(feature = "llm")]
fn providers_file_with_an_unset_key_fails_only_where_the_provider_is_used() {
    let providers = temp_path("providers.yaml");
    std::fs::write(
        &providers,
        "providers:\n  - name: x\n    kind: openai\n    base_url: http://127.0.0.1:9/v1\n    api_key_env: GRAPHRT_TEST_MISSING_KEY\n",
    )
    .expect("write providers");
    let providers = providers.to_str().expect("utf8");
    let out =
        run(&["run", example("hello.yaml").to_str().expect("utf8"), "--input", "name=A", "--providers", providers]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("Hello, A."), "{}", stdout(&out));

    let out = run(&[
        "run",
        example("chatbot.yaml").to_str().expect("utf8"),
        "--input",
        "message=hi",
        "--model",
        "x/some-model",
        "--providers",
        providers,
    ]);
    assert!(!out.status.success(), "{}", stdout(&out));
    let output = format!("{}{}", stdout(&out), stderr(&out));
    assert!(output.contains("GRAPHRT_TEST_MISSING_KEY"), "{output}");
}

#[test]
#[cfg(feature = "llm")]
fn model_override_is_validated() {
    let out = run(&["run", example("chatbot.yaml").to_str().expect("utf8"), "--model", "no-slash"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("provider/name"), "{}", stderr(&out));
}

/// The chatbot example's start inputs: a bounded message and the JWT as a secret
/// (required by `--input-header` / `--verify-jwt`).
#[cfg(feature = "llm")]
#[test]
fn supabase_chatbot_declares_its_contract() {
    let path = example("supabase-chatbot/agent.yaml");
    let out = run(&["inspect", path.to_str().expect("utf8")]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    for expected in ["message", "paragraph", "session_id", "user_jwt", "secret", "status: valid"] {
        assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
    }
}

/// User tokens only open run starts and feedback, so a `--verify-jwt` server must
/// have an API key closing everything else, on loopback too: a same-host reverse
/// proxy would make a keyless loopback server public.
#[cfg(feature = "jwt")]
#[test]
fn verify_jwt_needs_an_api_key_on_every_address() {
    let path = example("supabase-chatbot/agent.yaml");
    for addr in ["0.0.0.0:0", "127.0.0.1:0"] {
        let out = bin()
            .args(["serve", path.to_str().expect("utf8"), "--addr", addr, "--no-default-plugins"])
            .args(["--input-header", "user_jwt=X-User-Authorization", "--verify-jwt", "user_jwt"])
            .args(["--jwt-secret-env", "TEST_JWT_SECRET"])
            .env("TEST_JWT_SECRET", "a-secret-for-the-startup-check-only")
            .env_remove("GRAPHRT_API_KEY")
            .output()
            .expect("spawn graphrt");
        assert_eq!(out.status.code(), Some(2), "{addr}: {}", stderr(&out));
        assert!(stderr(&out).contains("needs $GRAPHRT_API_KEY"), "{addr}: {}", stderr(&out));
    }
}

/// Without an API key, anyone who reaches a network address could start runs
/// with the server's credentials: such a server does not start unless the
/// operator says so with `--insecure-open`. Loopback needs neither.
#[test]
fn serve_refuses_a_network_address_without_an_api_key() {
    let path = example("hello.yaml");
    let out = bin()
        .args(["serve", path.to_str().expect("utf8"), "--addr", "0.0.0.0:0", "--no-default-plugins"])
        .env_remove("GRAPHRT_API_KEY")
        .output()
        .expect("spawn graphrt");
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let report = stderr(&out);
    assert!(report.contains("no API key on 0.0.0.0:0") && report.contains("--insecure-open"), "{report}");
    // The operator's choice: it starts, and says what it means.
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_graphrt"))
        .args(["serve", path.to_str().expect("utf8"), "--addr", "0.0.0.0:0", "--no-default-plugins"])
        .arg("--insecure-open")
        .env_remove("GRAPHRT_API_KEY")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn graphrt");
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(child.stderr.take().expect("stderr")));
    let warned = lines.by_ref().take(20).map_while(Result::ok).any(|line| line.contains("warning: --insecure-open"));
    let _ = child.kill();
    let _ = child.wait();
    assert!(warned, "an open server warns at startup");
}

#[test]
fn serve_refuses_an_invalid_deployment_name() {
    let path = example("hello.yaml");
    let out = bin()
        .args(["serve", path.to_str().expect("utf8"), "--addr", "127.0.0.1:0", "--no-default-plugins"])
        .args(["--deployment", "shop/eu"])
        .output()
        .expect("spawn graphrt");
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("invalid deployment name `shop/eu`"), "{}", stderr(&out));
}

#[cfg(feature = "plugins")]
#[test]
fn serve_refuses_a_plugin_idle_timeout_without_a_pool_and_an_oversized_pool() {
    let path = example("hello.yaml");
    let serve = |extra: &[&str]| {
        bin()
            .args(["serve", path.to_str().expect("utf8"), "--addr", "127.0.0.1:0", "--no-default-plugins"])
            .args(extra)
            .output()
            .expect("spawn graphrt")
    };
    let out = serve(&["--plugin-idle", "30s"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("`--plugin-idle` needs `--plugin-pool 1` or more"), "{}", stderr(&out));
    let out = serve(&["--plugin-pool", "33"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    assert!(stderr(&out).contains("--plugin-pool"), "{}", stderr(&out));
}

#[cfg(feature = "subagents")]
fn lead_listing(dir: &std::path::Path, listed: &str) -> PathBuf {
    std::fs::create_dir_all(dir).expect("dir");
    let lead = dir.join("lead.yaml");
    let doc = format!(
        "graph:\n  nodes:\n    - id: start\n      type: start\n    - id: lead\n      type: agent\n      model: {{provider: openai, name: m}}\n      query: go\n      subagents:\n        - workflow: {listed}\n          description: Helps\n    - id: end\n      type: end\n      outputs:\n        - {{variable: text, value_selector: [lead, text]}}\n  edges:\n    - {{source: start, target: lead}}\n    - {{source: lead, target: end}}\n"
    );
    std::fs::write(&lead, doc).expect("write");
    lead
}

#[cfg(feature = "subagents")]
#[test]
fn a_listed_subagent_needs_its_workflow_file_before_the_run_starts() {
    let dir = temp_path("subagents-missing");
    let lead = lead_listing(&dir, "research");
    let lead = lead.to_str().expect("utf8");
    let out = run(&["run", lead]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--workflows DIR"), "{}", stderr(&out));
    let out = run(&["run", lead, "--workflows", dir.to_str().expect("utf8")]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("lists subagent `research`"), "{}", stderr(&out));
}

#[cfg(feature = "subagents")]
#[test]
fn workflows_skip_snapshots_and_mcp_configurations() {
    let dir = temp_path("subagents-folder");
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::copy(example("hello.yaml"), dir.join("hello.yaml")).expect("copy");
    std::fs::write(dir.join("hello.snapshot.json"), "{\"format\": 1}").expect("write");
    std::fs::write(dir.join("mcp.json"), "{\"mcpServers\": {}}").expect("write");
    let path = example("hello.yaml");
    let out = run(&[
        "run",
        path.to_str().expect("utf8"),
        "--workflows",
        dir.to_str().expect("utf8"),
        "--input",
        "name=Ada",
        "-o",
        "json",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
}

#[test]
fn run_inputs_json_takes_inline_json_a_file_and_flags_over_both() {
    let path = example("hello.yaml");
    let workflow = path.to_str().expect("utf8");
    let inline = run(&["run", workflow, "--inputs-json", r#"{"name": "Ada"}"#, "-o", "json"]);
    assert!(inline.status.success(), "{}", stderr(&inline));
    assert!(stdout(&inline).contains("Hello, Ada."), "{}", stdout(&inline));

    let file = temp_path("inputs.json");
    std::fs::write(&file, r#"{"name": "Grace"}"#).expect("write");
    let from_file = run(&["run", workflow, "--inputs-json", file.to_str().expect("utf8"), "-o", "json"]);
    assert!(stdout(&from_file).contains("Hello, Grace."), "{}", stdout(&from_file));

    let overridden = run(&["run", workflow, "--inputs-json", r#"{"name": "Ada"}"#, "-i", "name=Lin", "-o", "json"]);
    assert!(stdout(&overridden).contains("Hello, Lin."), "{}", stdout(&overridden));

    let bad = run(&["run", workflow, "--inputs-json", r#"{"name": "#]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(stderr(&bad).contains("invalid inputs JSON"), "{}", stderr(&bad));
}

//! `graphrt plugin check`: the offline security scan of a plugin on the publisher's machine.
//!
//! A folder is packed exactly as `graphrt plugin publish` packs it (the files git tracks, without `node_modules`
//! and dotfiles), so the check sees what the marketplace would receive. A `.tar.gz` is scanned as it is. The
//! rules are those of the plugin marketplace scanner (crate `graphrt-plugin-scan`) that need no feed: ClamAV
//! and OSV are not asked. Nothing is uploaded and no plugin code runs.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use graphrt_plugin_scan::{Capabilities, Limits, Options, Profile, Verdict, scan};

use crate::args::{CheckFormat, CheckProfile};
use crate::error::{CliError, EXIT_FAILED, EXIT_OK};

/// What `graphrt plugin check` was asked to do.
#[derive(Debug, Clone)]
pub struct CheckRequest {
    /// A plugin folder or a `.tar.gz`.
    pub target: PathBuf,
    /// The rule set.
    pub profile: CheckProfile,
    /// The report format.
    pub format: CheckFormat,
    /// A file with the capabilities of the last published version.
    pub baseline: Option<PathBuf>,
    /// Where to write the capabilities of this version.
    pub write_baseline: Option<PathBuf>,
    /// Exit with 1 for `review` too.
    pub strict: bool,
}

/// Runs `graphrt plugin check` and prints the report.
///
/// # Errors
/// A usage error when the target or the baseline cannot be read or the folder cannot be packed.
pub fn check(request: &CheckRequest, out: &mut impl Write) -> Result<u8, CliError> {
    let limits = Limits::default();
    let bytes = archive_bytes(&request.target, limits.max_archive_bytes)?;
    let baseline = match &request.baseline {
        Some(path) => Some(read_baseline(path)?),
        None => None,
    };
    let profile = match request.profile {
        CheckProfile::Publish => Profile::Publish,
        CheckProfile::FirstParty => Profile::FirstParty,
        CheckProfile::BuiltTree => Profile::BuiltTree,
    };
    let report = scan(&bytes, &Options { profile, limits, baseline });
    let io = |error: std::io::Error| CliError::failed(error.to_string());
    match request.format {
        CheckFormat::Text => {
            write!(out, "{}", report.to_text()).map_err(io)?;
            writeln!(
                out,
                "\nThis check reads the files and does not run the plugin, so a clean result is not a guarantee."
            )
            .map_err(io)?;
        }
        CheckFormat::Json => {
            let json = report.to_json().map_err(|error| CliError::failed(error.to_string()))?;
            writeln!(out, "{json}").map_err(io)?;
        }
        CheckFormat::Md => write!(out, "{}", report.to_markdown()).map_err(io)?,
    }
    if let Some(path) = &request.write_baseline {
        if report.verdict == Verdict::Reject {
            return Err(CliError::failed(format!(
                "not writing {}: the plugin is rejected, a baseline must come from a version that passes",
                path.display()
            )));
        }
        let json =
            serde_json::to_string_pretty(&report.capabilities).map_err(|error| CliError::failed(error.to_string()))?;
        std::fs::write(path, format!("{json}\n"))
            .map_err(|error| CliError::failed(format!("cannot write {}: {error}", path.display())))?;
    }
    let failed = match report.verdict {
        Verdict::Reject => true,
        Verdict::Review => request.strict,
        Verdict::Clean => false,
    };
    Ok(if failed { EXIT_FAILED } else { EXIT_OK })
}

/// The archive to scan: the packed folder, or the bytes of the file (at most one byte over the limit, so the scan
/// reports it as too large instead of this reading a huge file into memory).
fn archive_bytes(target: &Path, max: u64) -> Result<Vec<u8>, CliError> {
    let metadata =
        std::fs::metadata(target).map_err(|error| CliError::usage(format!("{}: {error}", target.display())))?;
    if metadata.is_dir() {
        let name = plugin_name(target);
        return Ok(crate::plugin_pack::pack_dir(target, &name)?.bytes);
    }
    let file =
        std::fs::File::open(target).map_err(|error| CliError::usage(format!("{}: {error}", target.display())))?;
    let mut bytes = Vec::new();
    file.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| CliError::usage(format!("{}: {error}", target.display())))?;
    Ok(bytes)
}

/// The name the folder is packed under: the `name` of its manifest, else the folder's own name.
fn plugin_name(dir: &Path) -> String {
    let from_manifest = std::fs::read(dir.join("graphrt-plugin.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|manifest| manifest.get("name").and_then(serde_json::Value::as_str).map(str::to_owned));
    from_manifest.filter(|name| !name.is_empty() && !name.contains('/')).unwrap_or_else(|| {
        std::fs::canonicalize(dir)
            .ok()
            .and_then(|path| path.file_name().map(|name| name.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "plugin".to_owned())
    })
}

/// The capabilities in a file written by `--write-baseline`, or in the JSON report of an earlier check.
fn read_baseline(path: &Path) -> Result<Capabilities, CliError> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| CliError::usage(format!("cannot read the baseline {}: {error}", path.display())))?;
    let mut value: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| CliError::usage(format!("the baseline {} is not JSON: {error}", path.display())))?;
    if let Some(capabilities) = value.get_mut("capabilities") {
        value = capabilities.take();
    }
    serde_json::from_value(value).map_err(|error| {
        CliError::usage(format!("the baseline {} is not a capabilities file: {error}", path.display()))
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"{"name": "acme-crm", "version": "1.2.0", "description": "Acme", "runtime": "process", "command": "node", "args": ["plugin.mjs"], "permissions": {"network": false, "secrets": false, "env": []}, "nodes": [{"kind": "acme-crm.ping", "title": "Ping"}]}"#;

    fn plugin_dir(label: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("graphrt-check-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("graphrt-plugin.json"), MANIFEST).unwrap();
        std::fs::write(dir.join("plugin.mjs"), "export const run = () => 1;\n").unwrap();
        for (path, text) in files {
            let target = dir.join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, text).unwrap();
        }
        dir
    }

    fn request(target: &Path) -> CheckRequest {
        CheckRequest {
            target: target.to_path_buf(),
            profile: CheckProfile::Publish,
            format: CheckFormat::Json,
            baseline: None,
            write_baseline: None,
            strict: false,
        }
    }

    fn run(request: &CheckRequest) -> (u8, serde_json::Value) {
        let mut out = Vec::new();
        let code = check(request, &mut out).unwrap();
        let report = serde_json::from_slice(&out).unwrap_or(serde_json::Value::Null);
        (code, report)
    }

    #[test]
    fn a_clean_folder_passes() {
        let dir = plugin_dir("clean", &[]);
        let (code, report) = run(&request(&dir));
        assert_eq!((code, report["verdict"].as_str(), report["plugin"].as_str()), (0, Some("clean"), Some("acme-crm")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_folder_is_scanned_as_publish_would_pack_it() {
        // `.env` and `node_modules` are not uploaded, so they are not scanned either.
        let dir = plugin_dir("packed", &[(".env", "A=1\n"), ("node_modules/x/index.js", "eval(x)\n")]);
        let (code, report) = run(&request(&dir));
        assert_eq!((code, report["verdict"].as_str()), (0, Some("clean")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_block_finding_exits_with_one_and_names_the_file() {
        let token = format!("{}{}", "ghp", "_aB3dE6gH9jK2mN5pQ8sT1vW4yZ7bC0eF3hJ6");
        let dir = plugin_dir("block", &[("lib/config.mjs", &format!("export const t = '{token}';\n"))]);
        let (code, report) = run(&request(&dir));
        assert_eq!((code, report["verdict"].as_str()), (1, Some("reject")));
        let finding = &report["findings"][0];
        assert_eq!(
            (finding["code"].as_str(), finding["file"].as_str(), finding["line"].as_u64()),
            (Some("secret.github"), Some("lib/config.mjs"), Some(1))
        );
        assert!(!serde_json::to_string(&report).unwrap().contains(&token));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn review_passes_unless_strict() {
        let dir = plugin_dir("review", &[("plugin.mjs", "export const run = (i) => eval(i.code);\n")]);
        let mut asked = request(&dir);
        let (code, report) = run(&asked);
        assert_eq!((code, report["verdict"].as_str()), (0, Some("review")));
        asked.strict = true;
        assert_eq!(run(&asked).0, 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_archive_file_is_scanned_as_it_is() {
        let dir = plugin_dir("archive", &[]);
        let packed = crate::plugin_pack::pack_dir(&dir, "acme-crm").unwrap();
        let file = dir.join("acme-crm.tar.gz");
        std::fs::write(&file, &packed.bytes).unwrap();
        let (code, report) = run(&request(&file));
        assert_eq!((code, report["verdict"].as_str(), report["stats"]["files"].as_u64()), (0, Some("clean"), Some(2)));
        std::fs::write(&file, b"not an archive").unwrap();
        let (code, report) = run(&request(&file));
        assert_eq!((code, report["verdict"].as_str()), (1, Some("reject")));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_target_is_a_usage_error() {
        let mut out = Vec::new();
        let error = check(&request(Path::new("/nonexistent/plugin")), &mut out).unwrap_err();
        assert_eq!(error.code, crate::error::EXIT_INVALID);
    }

    #[test]
    fn a_baseline_finds_what_a_new_version_adds_and_is_written_from_a_passing_one() {
        let old = plugin_dir("baseline-old", &[]);
        let baseline = old.join("capabilities.json");
        let mut write = request(&old);
        write.write_baseline = Some(baseline.clone());
        assert_eq!(run(&write).0, 0);
        assert!(std::fs::read_to_string(&baseline).unwrap().contains("\"observed\""));

        let new = plugin_dir(
            "baseline-new",
            &[("plugin.mjs", "export const r = () => fetch('https://api.example-host.io/v1');\n")],
        );
        let manifest = MANIFEST.replace("\"network\": false", "\"network\": true");
        std::fs::write(new.join("graphrt-plugin.json"), manifest).unwrap();
        let mut compare = request(&new);
        compare.baseline = Some(baseline.clone());
        let (code, report) = run(&compare);
        assert_eq!(
            (code, report["verdict"].as_str(), report["baseline_compared"].as_bool()),
            (0, Some("review"), Some(true))
        );
        let added: Vec<&str> =
            report["permissions_added"].as_array().unwrap().iter().filter_map(|a| a["item"].as_str()).collect();
        assert!(added.contains(&"permissions.network") && added.contains(&"example-host.io"), "{added:?}");

        // The JSON report of an earlier check works as a baseline too.
        let mut report_file = request(&old);
        report_file.format = CheckFormat::Json;
        let mut text = Vec::new();
        check(&report_file, &mut text).unwrap();
        let earlier = old.join("report.json");
        std::fs::write(&earlier, text).unwrap();
        compare.baseline = Some(earlier);
        assert_eq!(run(&compare).1["baseline_compared"].as_bool(), Some(true));

        // No baseline is written for a rejected plugin.
        let rejected = plugin_dir("baseline-bad", &[(".npmrc", "x\n"), ("lib/a.node", "x")]);
        let mut write_bad = request(&rejected);
        write_bad.write_baseline = Some(rejected.join("baseline.json"));
        assert!(check(&write_bad, &mut Vec::new()).is_err());
        assert!(!rejected.join("baseline.json").exists());
        for dir in [old, new, rejected] {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn text_and_markdown_reports_print() {
        let dir = plugin_dir("formats", &[("plugin.mjs", "eval(x);\n")]);
        let mut asked = request(&dir);
        asked.format = CheckFormat::Text;
        let mut out = Vec::new();
        check(&asked, &mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("REVIEW") && text.contains("code.eval") && text.contains("does not run the plugin"),
            "{text}"
        );
        asked.format = CheckFormat::Md;
        let mut out = Vec::new();
        check(&asked, &mut out).unwrap();
        assert!(String::from_utf8(out).unwrap().contains("| review | `code.eval` |"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

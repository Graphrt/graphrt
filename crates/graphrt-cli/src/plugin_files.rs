//! Where files returned by plugin nodes (`permissions.files: [write]`) are
//! kept: the `--workspace`, under `outputs/`, in the run user's own directory
//! when the workspace has one per user.

use futures::future::BoxFuture;
use graphrt_core::file::{FileError, FileResolver};
use graphrt_core::value::File;
use graphrt_files::{Workspace, WorkspaceResolver, sniff};
use graphrt_plugin::PluginFileStore;

/// A [`PluginFileStore`] over the served workspace.
#[derive(Clone, Debug)]
pub struct WorkspacePluginFiles {
    workspace: Workspace,
    per_user: bool,
}

impl WorkspacePluginFiles {
    /// Files go to `workspace`; with `per_user`, to the directory of the run's user.
    pub fn new(workspace: Workspace, per_user: bool) -> Self {
        Self { workspace, per_user }
    }
}

impl PluginFileStore for WorkspacePluginFiles {
    fn store<'a>(
        &'a self,
        scope: Option<&'a str>,
        name: &'a str,
        mime_type: Option<&'a str>,
        bytes: Vec<u8>,
    ) -> BoxFuture<'a, Result<File, FileError>> {
        Box::pin(async move {
            let view = match (self.per_user, scope) {
                (false, _) => self.workspace.clone(),
                (true, Some(scope)) => self.workspace.scoped(scope),
                (true, None) => {
                    return Err(FileError::Denied {
                        name: name.to_owned(),
                        reason: "the workspace has one directory per user and the run has no `sys.user_id`".into(),
                    });
                }
            };
            // The type is judged from the bytes: a file that is not what the
            // plugin says it is is refused, and its name gets the extension of
            // what it really is.
            let media = sniff(&bytes, extension(name));
            if let Some(declared) = mime_type
                && !declared_type_fits(declared, media.mime)
            {
                return Err(FileError::Invalid {
                    name: name.to_owned(),
                    message: format!("the plugin says it is `{declared}` but the content is `{}`", media.mime),
                });
            }
            let name = with_extension_of(name, media.mime);
            WorkspaceResolver::new(view).store(&name, Some(media.mime), bytes).await
        })
    }
}

fn extension(name: &str) -> Option<&str> {
    name.rsplit_once('.').filter(|(stem, _)| !stem.is_empty()).map(|(_, extension)| extension)
}

/// Whether a declared media type agrees with the one found in the bytes. A
/// generic finding (`application/octet-stream`, `text/plain`) accepts any
/// declared type of the same top level type.
fn declared_type_fits(declared: &str, found: &str) -> bool {
    let declared = declared.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
    let declared = if declared == "image/jpg" { "image/jpeg".to_owned() } else { declared };
    if declared == found {
        return true;
    }
    let top = |mime: &str| mime.split('/').next().unwrap_or_default().to_owned();
    matches!(found, "application/octet-stream" | "text/plain") && top(&declared) == top(found)
}

/// `name` with the extension an image of type `mime` has (`cut.png` holding
/// JPEG bytes becomes `cut.jpg`). Other types keep their name.
fn with_extension_of(name: &str, mime: &str) -> String {
    let wanted: &[&str] = match mime {
        "image/png" => &["png"],
        "image/jpeg" => &["jpg", "jpeg"],
        "image/webp" => &["webp"],
        "image/gif" => &["gif"],
        _ => return name.to_owned(),
    };
    let current = extension(name).map(str::to_ascii_lowercase);
    if current.as_deref().is_some_and(|e| wanted.contains(&e)) {
        return name.to_owned();
    }
    let stem = match extension(name) {
        Some(e) => name.get(..name.len() - e.len() - 1).unwrap_or(name),
        None => name,
    };
    format!("{stem}.{}", wanted.first().copied().unwrap_or("bin"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use graphrt_files::{WorkspaceLimits, WorkspacePath};

    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    const JPEG: &[u8] = b"\xff\xd8\xff\xe0\0\x10JFIF\0";

    #[test]
    fn declared_types_are_checked_against_the_bytes() {
        assert!(declared_type_fits("image/png", "image/png"));
        assert!(declared_type_fits("image/jpg", "image/jpeg"));
        assert!(declared_type_fits("text/csv; charset=utf-8", "text/plain"));
        assert!(!declared_type_fits("image/png", "image/jpeg"));
        assert!(!declared_type_fits("image/png", "text/plain"));
        assert!(!declared_type_fits("image/png", "application/octet-stream"));
        assert_eq!(with_extension_of("cut.png", "image/jpeg"), "cut.jpg");
        assert_eq!(with_extension_of("cut.JPEG", "image/jpeg"), "cut.JPEG");
        assert_eq!(with_extension_of("cut", "image/png"), "cut.png");
        assert_eq!(with_extension_of("notes.md", "text/markdown"), "notes.md");
    }

    #[tokio::test]
    async fn files_go_to_the_run_users_directory() {
        let root = Workspace::in_memory(WorkspaceLimits::default());
        let store = WorkspacePluginFiles::new(root.clone(), true);
        let file = store.store(Some("ana"), "cut.png", Some("image/png"), PNG.to_vec()).await.unwrap();
        assert_eq!((file.name.as_str(), file.mime_type.as_deref()), ("cut.png", Some("image/png")));
        let ana = root.scoped("ana");
        let path = WorkspacePath::parse("outputs/cut.png").unwrap();
        assert_eq!(ana.read_all(&path, 100).await.unwrap(), PNG);
        assert!(root.scoped("bob").stat(&path).await.unwrap().is_none());
        // No user, no place to keep it.
        let refused = store.store(None, "cut.png", None, PNG.to_vec()).await;
        assert!(matches!(refused, Err(FileError::Denied { .. })));
        // A file that is not what the plugin says.
        let wrong = store.store(Some("ana"), "cut.png", Some("image/png"), JPEG.to_vec()).await;
        assert!(matches!(wrong, Err(FileError::Invalid { .. })));
        // Unlabelled, it gets the name of what it is.
        let jpeg = store.store(Some("ana"), "cut.png", None, JPEG.to_vec()).await.unwrap();
        assert_eq!(jpeg.name, "cut.jpg");
    }

    #[tokio::test]
    async fn a_shared_workspace_ignores_the_user() {
        let root = Workspace::in_memory(WorkspaceLimits::default());
        let store = WorkspacePluginFiles::new(root.clone(), false);
        let file = store.store(None, "../../x.png", None, PNG.to_vec()).await.unwrap();
        assert_eq!(file.reference.as_deref(), Some("workspace:outputs/x.png"));
    }
}

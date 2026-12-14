//! The display server a plugin with `permissions.display` may talk to, worked out from the host's own
//! environment: the X11 socket `$DISPLAY` names and its authority file, or the Wayland socket of
//! `$WAYLAND_DISPLAY`. Nothing the manifest says picks a path: the person who starts graphrt does, with the
//! session they run it in (`DISPLAY=:99` for a dedicated Xvfb).

use std::path::{Path, PathBuf};

/// Where X servers keep their sockets on Linux.
const X11_DIR: &str = "/tmp/.X11-unix";

/// What the plugin gets for its display.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Display {
    /// The Unix sockets the plugin may connect to.
    pub sockets: Vec<PathBuf>,
    /// The files the plugin may read: the X authority file (the cookie the server asks for).
    pub read: Vec<PathBuf>,
    /// The variables the plugin starts with, so its toolkit finds the server.
    pub env: Vec<(String, String)>,
    /// Why part of the display is not available, for the person who runs graphrt.
    pub notes: Vec<String>,
}

/// The display of the session `host_env` describes. `exists` tells whether a file is there (the authority file is
/// granted only when it is).
pub fn resolve(host_env: &dyn Fn(&str) -> Option<String>, exists: &dyn Fn(&Path) -> bool) -> Display {
    let mut display = Display::default();
    if let Some(value) = host_env("DISPLAY").filter(|v| !v.is_empty()) {
        match x11_socket(&value) {
            Ok(socket) => {
                display.sockets.push(socket);
                display.env.push(("DISPLAY".to_owned(), value));
                let authority = host_env("XAUTHORITY")
                    .filter(|path| Path::new(path).is_absolute())
                    .or_else(|| host_env("HOME").map(|home| format!("{}/.Xauthority", home.trim_end_matches('/'))))
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute() && exists(path));
                if let Some(path) = authority {
                    display.env.push(("XAUTHORITY".to_owned(), path.display().to_string()));
                    display.read.push(path);
                }
            }
            Err(why) => display.notes.push(why),
        }
    }
    if let Some(name) = host_env("WAYLAND_DISPLAY").filter(|v| !v.is_empty()) {
        match wayland_socket(&name, host_env("XDG_RUNTIME_DIR").as_deref()) {
            Ok(socket) => {
                display.sockets.push(socket);
                display.env.push(("WAYLAND_DISPLAY".to_owned(), name));
                if let Some(runtime) = host_env("XDG_RUNTIME_DIR").filter(|dir| Path::new(dir).is_absolute()) {
                    display.env.push(("XDG_RUNTIME_DIR".to_owned(), runtime));
                }
            }
            Err(why) => display.notes.push(why),
        }
    }
    if display.sockets.is_empty() && display.notes.is_empty() {
        display.notes.push(
            "`permissions.display` is declared and graphrt has no DISPLAY or WAYLAND_DISPLAY in its environment: \
             the plugin has no display to open a window on (start graphrt in a session, or under `xvfb-run`)"
                .to_owned(),
        );
    }
    display
}

/// The socket of the local X server `display` names: `:99`, `:0.1` or `unix:0`. A remote server (`host:0`) is TCP,
/// which a plugin reaches only through its declared domains, and X does not go through the proxy.
fn x11_socket(display: &str) -> Result<PathBuf, String> {
    let local = display.strip_prefix("unix").unwrap_or(display);
    let Some(rest) = local.strip_prefix(':') else {
        return Err(format!(
            "DISPLAY=`{display}` is not a local X server: only `:N` displays (a Unix socket) can be allowed"
        ));
    };
    let number = rest.split('.').next().unwrap_or_default();
    if number.is_empty() || number.len() > 6 || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("DISPLAY=`{display}` is not of the form `:N` or `:N.S`"));
    }
    Ok(Path::new(X11_DIR).join(format!("X{number}")))
}

/// The socket of the Wayland compositor `name` is: an absolute path, or a file in `$XDG_RUNTIME_DIR`.
fn wayland_socket(name: &str, runtime_dir: Option<&str>) -> Result<PathBuf, String> {
    let path = Path::new(name);
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    if name.contains('/') || name == ".." || name == "." {
        return Err(format!("WAYLAND_DISPLAY=`{name}` is neither a socket name nor an absolute path"));
    }
    match runtime_dir.filter(|dir| Path::new(dir).is_absolute()) {
        Some(dir) => Ok(Path::new(dir).join(name)),
        None => {
            Err(format!("WAYLAND_DISPLAY=`{name}` is a name and graphrt has no absolute XDG_RUNTIME_DIR to find it in"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| pairs.iter().find(|(key, _)| *key == name).map(|(_, value)| (*value).to_owned())
    }

    fn all_exist(_: &Path) -> bool {
        true
    }

    #[test]
    fn a_local_x_display_names_its_socket_and_the_variables_the_plugin_gets() {
        for (value, socket) in
            [(":99", "/tmp/.X11-unix/X99"), (":0.1", "/tmp/.X11-unix/X0"), ("unix:3", "/tmp/.X11-unix/X3")]
        {
            let display = resolve(&host(&[("DISPLAY", value)]), &all_exist);
            assert_eq!(display.sockets, [PathBuf::from(socket)], "{value}");
            assert_eq!(display.env, [("DISPLAY".to_owned(), value.to_owned())]);
            assert!(display.notes.is_empty(), "{value}: {:?}", display.notes);
        }
    }

    #[test]
    fn the_authority_file_is_the_one_xauthority_names_or_the_one_in_home_and_only_when_it_exists() {
        let named = resolve(&host(&[("DISPLAY", ":1"), ("XAUTHORITY", "/run/user/1000/gdm/Xauthority")]), &all_exist);
        assert_eq!(named.read, [PathBuf::from("/run/user/1000/gdm/Xauthority")]);
        assert!(named.env.contains(&("XAUTHORITY".to_owned(), "/run/user/1000/gdm/Xauthority".to_owned())));
        let home = resolve(&host(&[("DISPLAY", ":1"), ("HOME", "/home/ana/")]), &all_exist);
        assert_eq!(home.read, [PathBuf::from("/home/ana/.Xauthority")]);
        let missing = resolve(&host(&[("DISPLAY", ":1"), ("HOME", "/home/ana")]), &|_| false);
        assert!(missing.read.is_empty() && !missing.env.iter().any(|(name, _)| name == "XAUTHORITY"));
        // A relative XAUTHORITY is not a file graphrt can name: the one in home is used.
        let relative = resolve(&host(&[("DISPLAY", ":1"), ("XAUTHORITY", "x/y"), ("HOME", "/home/ana")]), &all_exist);
        assert_eq!(relative.read, [PathBuf::from("/home/ana/.Xauthority")]);
    }

    #[test]
    fn a_display_that_is_not_a_local_socket_gives_nothing_and_says_why() {
        for value in ["server:0", "10.0.0.5:0.0", ":", ":x", ":1/../../etc", ":1234567", "unixish:0"] {
            let display = resolve(&host(&[("DISPLAY", value)]), &all_exist);
            assert!(display.sockets.is_empty() && display.env.is_empty() && display.read.is_empty(), "{value}");
            assert!(display.notes.iter().any(|note| note.contains(value)), "{value}: {:?}", display.notes);
        }
    }

    #[test]
    fn wayland_is_a_name_in_the_runtime_directory_or_an_absolute_path() {
        let named =
            resolve(&host(&[("WAYLAND_DISPLAY", "wayland-0"), ("XDG_RUNTIME_DIR", "/run/user/1000")]), &all_exist);
        assert_eq!(named.sockets, [PathBuf::from("/run/user/1000/wayland-0")]);
        assert!(named.env.contains(&("XDG_RUNTIME_DIR".to_owned(), "/run/user/1000".to_owned())));
        let absolute = resolve(&host(&[("WAYLAND_DISPLAY", "/run/wl/w1")]), &all_exist);
        assert_eq!(absolute.sockets, [PathBuf::from("/run/wl/w1")]);
        for (name, runtime) in [("../x", Some("/run/user/1")), ("wayland-0", None), ("wayland-0", Some("rel"))] {
            let pairs: Vec<(&str, &str)> =
                [("WAYLAND_DISPLAY", name)].into_iter().chain(runtime.map(|dir| ("XDG_RUNTIME_DIR", dir))).collect();
            let display = resolve(&host(&pairs), &all_exist);
            assert!(display.sockets.is_empty(), "{name} {runtime:?}");
            assert!(!display.notes.is_empty(), "{name} {runtime:?}");
        }
    }

    #[test]
    fn both_servers_can_be_allowed_and_no_display_at_all_is_explained() {
        let both = resolve(
            &host(&[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0"), ("XDG_RUNTIME_DIR", "/run/user/1000")]),
            &all_exist,
        );
        assert_eq!(both.sockets.len(), 2);
        assert!(!both.sockets.is_empty());
        let none = resolve(&host(&[]), &all_exist);
        assert!(none.sockets.is_empty());
        assert!(none.notes[0].contains("no DISPLAY or WAYLAND_DISPLAY"), "{:?}", none.notes);
    }
}

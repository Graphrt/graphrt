//! The sandbox mode of a plugin host, shared by the plugin host and the CLI.

use std::fmt;
use std::str::FromStr;

/// What a host does with the permissions a process plugin declares.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SandboxMode {
    /// No sandbox: declarations are ignored and nothing is reported.
    Off,
    /// A plugin that declares permissions is sandboxed when the host can. One
    /// that declares none (a plugin from before sandboxes), or one the host
    /// cannot sandbox, still runs, with a warning that says so.
    #[default]
    Warn,
    /// A process plugin runs only sandboxed: one that declares no permissions,
    /// or one the host cannot sandbox, is refused when it loads.
    Enforce,
}

impl SandboxMode {
    /// The name used on the command line.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Warn => "warn",
            Self::Enforce => "enforce",
        }
    }
}

impl fmt::Display for SandboxMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SandboxMode {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Self::Off),
            "warn" => Ok(Self::Warn),
            "enforce" => Ok(Self::Enforce),
            other => Err(format!("unknown sandbox mode `{other}`: use off, warn or enforce")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_parse_and_print_their_names() {
        for mode in [SandboxMode::Off, SandboxMode::Warn, SandboxMode::Enforce] {
            assert_eq!(mode.to_string().parse::<SandboxMode>(), Ok(mode));
        }
        assert_eq!(" ENFORCE ".parse::<SandboxMode>(), Ok(SandboxMode::Enforce));
        assert!("strict".parse::<SandboxMode>().is_err());
        assert_eq!(SandboxMode::default(), SandboxMode::Warn);
    }
}

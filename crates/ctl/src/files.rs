//! System files embedded at build time, and where they go.

pub struct SystemFile {
    pub path: &'static str,
    pub contents: &'static str,
}

pub const NETNS_UNIT: &str = "sluice-netns.service";
pub const DAEMON_UNIT: &str = "sluiced.service";

/// Everything `install` writes besides the binaries, mode `0644`.
pub const SYSTEM_FILES: &[SystemFile] = &[
    SystemFile {
        path: "/etc/sysusers.d/sluice.conf",
        contents: include_str!("../../../packaging/sysusers.conf"),
    },
    SystemFile {
        path: "/etc/tmpfiles.d/sluice.conf",
        contents: include_str!("../../../packaging/tmpfiles.conf"),
    },
    SystemFile {
        path: "/etc/systemd/system/sluice-netns.service",
        contents: include_str!("../../../packaging/sluice-netns.service"),
    },
    SystemFile {
        path: "/etc/systemd/system/sluiced.service",
        contents: include_str!("../../../packaging/sluiced.service"),
    },
    SystemFile {
        path: "/usr/share/polkit-1/actions/local.sluice.policy",
        contents: include_str!("../../../packaging/local.sluice.policy"),
    },
];

pub const SYSUSERS: &str = "/etc/sysusers.d/sluice.conf";
pub const TMPFILES: &str = "/etc/tmpfiles.d/sluice.conf";

/// Written by `netns` into its runtime directory and bound over
/// `/etc/nsswitch.conf` for the daemon.
pub const NSSWITCH: &str = include_str!("../../../packaging/nsswitch.conf");

#[cfg(test)]
mod tests {
    use super::*;
    use sluice_proto::paths;

    #[test]
    fn units_match_the_paths_in_proto() {
        let unit = |name: &str| SYSTEM_FILES.iter().find(|f| f.path.ends_with(name)).unwrap().contents;
        let netns = unit(NETNS_UNIT);
        let daemon = unit(DAEMON_UNIT);
        assert!(netns.contains(&format!("ExecStart={} netns\n", paths::SLUICECTL_BIN)));
        assert!(daemon.contains(&format!("ExecStart={}\n", paths::SLUICED_BIN)));
        assert!(daemon.contains(&format!("NetworkNamespacePath={}\n", paths::NETNS_PATH)));
        assert!(daemon.contains(&format!("ReadWritePaths={}\n", paths::DATA_DIR)));
        assert!(daemon.contains("BindsTo=sluice-netns.service\n"));
        // The socket directory is /run/sluiced.
        assert!(paths::DEFAULT_SOCKET.starts_with("/run/sluiced/"));
        assert!(daemon.contains("RuntimeDirectory=sluiced\n"));
        let netns_dir = std::path::Path::new(paths::NETNS_STATUS).parent().unwrap();
        assert_eq!(netns_dir, std::path::Path::new("/run/sluice-netns"));
        assert!(netns.contains("RuntimeDirectory=sluice-netns\n"));
        let policy = SYSTEM_FILES.iter().find(|f| f.path.ends_with(".policy")).unwrap().contents;
        assert!(policy.contains(paths::SLUICECTL_BIN));
    }
}

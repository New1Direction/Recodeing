//! Tables: directories, disks and programs the guard knows by name, and options that take a value.

/// Directories whose loss breaks the machine.
pub(super) const SYSTEM_DIRS: &[&str] = &[
    "/bin",
    "/sbin",
    "/usr",
    "/usr/bin",
    "/usr/sbin",
    "/usr/lib",
    "/usr/local",
    "/usr/share",
    "/etc",
    "/var",
    "/lib",
    "/lib64",
    "/boot",
    "/dev",
    "/proc",
    "/sys",
    "/opt",
    "/root",
    "/home",
    "/Users",
    "/System",
    "/Library",
    "/Applications",
    "/private",
    "/private/etc",
    "/private/var",
];

/// How the rest of a disk's device name looks after its prefix.
pub(super) enum DiskShape {
    Letters,
    Numbered,
    Any,
}

/// Names under `/dev` that are whole disks or partitions. A positive list, so that writing to a
/// serial port or `/dev/null` is never mistaken for wiping a disk.
pub(super) const DISK_NAMES: &[(&str, DiskShape)] = &[
    ("sd", DiskShape::Letters),
    ("hd", DiskShape::Letters),
    ("vd", DiskShape::Letters),
    ("xvd", DiskShape::Letters),
    ("nvme", DiskShape::Numbered),
    ("mmcblk", DiskShape::Numbered),
    ("disk", DiskShape::Numbered),
    ("rdisk", DiskShape::Numbered),
    ("dm-", DiskShape::Numbered),
    ("md", DiskShape::Numbered),
    ("loop", DiskShape::Numbered),
    ("sr", DiskShape::Numbered),
    ("zd", DiskShape::Numbered),
    ("nbd", DiskShape::Numbered),
    ("mapper/", DiskShape::Any),
];

/// System directories that people do, now and then, change the owner of on purpose. Recursive
/// `chown` or `chmod` there is not treated as catastrophic.
pub(super) const OWNABLE_SYSTEM_DIRS: &[&str] = &[
    "/usr/local",
    "/usr/share",
    "/opt",
    "/home",
    "/Users",
    "/root",
    "/Applications",
];

pub(super) const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash", "fish"];

/// Programs that run whatever arrives on standard input when given no script to run.
pub(super) const INTERPRETERS: &[&str] =
    &["python", "python3", "perl", "ruby", "node", "php", "lua"];

/// Programs that fetch from the network.
pub(super) const FETCHERS: &[&str] = &[
    "curl",
    "wget",
    "fetch",
    "http",
    "https",
    "xh",
    "aria2c",
    "nc",
    "ncat",
    "netcat",
    "socat",
    "telnet",
    "ftp",
    "lwp-request",
];

pub(super) const DB_CLIENTS: &[&str] = &[
    "psql",
    "mysql",
    "mariadb",
    "sqlite3",
    "sqlcmd",
    "sqlplus",
    "clickhouse-client",
    "clickhouse",
    "duckdb",
    "cockroach",
    "mongosh",
    "mongo",
    "cqlsh",
    "bq",
    "snowsql",
    "pgcli",
    "mycli",
    "litecli",
    "usql",
];

/// Options that take a separate value in many command-line tools. When one appears before a
/// subcommand, its value is skipped so that `pnpm --filter web publish` is still read as
/// `pnpm publish`.
pub(super) const VALUE_FLAGS: &[&str] = &[
    "-n",
    "--namespace",
    "--context",
    "--kubeconfig",
    "--kube-context",
    "--project",
    "--profile",
    "--region",
    "--filter",
    "-F",
    "-C",
    "--dir",
    "--prefix",
    "--cwd",
    "--config",
    "--token",
    "--scope",
    "--app",
    "-a",
    "--env",
    "--account",
    "--configuration",
    "--endpoint-url",
    "--output",
    "-w",
    "--workspace",
    "-R",
    "--repo",
    "-H",
    "--host",
    "--log-level",
    "--manifest-path",
    "-p",
    "--package",
    "-i",
    "--inventory",
];

/// Programs of GNU that have a `g` before their name where the system has its own: `grm`, `gcp`.
pub(super) const GNU: [&str; 25] = [
    "chgrp", "chmod", "chown", "cp", "dd", "env", "find", "install", "ln", "mkdir", "mv", "nice",
    "nohup", "rm", "rmdir", "sed", "shred", "stdbuf", "tar", "tee", "timeout", "touch", "truncate",
    "unlink", "xargs",
];

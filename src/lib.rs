use std::{
    io::{Read, read_to_string},
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    thread::{self, sleep},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use rustix::process::{Pid, Signal, kill_process};

pub struct Guard {
    pub(crate) child: Option<Child>,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };

        if child.try_wait().ok().flatten().is_some() {
            return;
        }

        if let Ok(pid) = i32::try_from(child.id())
            && let Some(pid) = Pid::from_raw(pid)
        {
            let _ = kill_process(pid, Signal::TERM);
        };

        let start = Instant::now();

        while start.elapsed() < Duration::from_secs(5) {
            if child.try_wait().ok().flatten().is_some() {
                return;
            }
            sleep(Duration::from_millis(100));
        }

        let _ = child.kill();
        let _ = child.wait();
    }
}

#[derive(clap::Parser)]
#[command(
    version,
    about = "Mount a local directory on a remote VM via rclone + SSH, with automatic cleanup",
    long_about = "mount-guard mounts a local directory inside a remote VM using \
        rclone serve webdav (local) + ssh -R reverse tunnel + rclone mount (remote). \
        No sshfs, no bucket, no sync. On Ctrl+C it kills the children, \
        retries umount and leaves no orphan processes or stale mounts.",
    author
)]
pub struct Args {
    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommand)]
pub enum Commands {
    /// Unmount a remote path on the VM
    Umount {
        /// Remote path to unmount (e.g. /home/ubuntu/mnt/mount-guard)
        #[arg(short, long, default_value = "/home/ubuntu/mnt/mount-guard")]
        path: String,

        /// SSH host from ~/.ssh/config (e.g. oracle-vm)
        #[arg(short, long, default_value = "oracle-vm")]
        ssh_host: String,
    },
    /// Mount a local directory on the remote VM
    Mount {
        /// Local directory to mount (e.g. ./src)
        #[arg(required = true, value_name = "LOCAL_PATH")]
        local_path: PathBuf,

        /// Mount as read-only on both server and client
        #[arg(long)]
        read_only: bool,

        /// Remote mount point on the VM
        #[arg(
            short,
            long,
            default_value = "/home/ubuntu/mnt/mount-guard",
            value_name = "REMOTE_PATH"
        )]
        mount_path: String,

        /// SSH host from ~/.ssh/config (e.g. oracle-vm)
        #[arg(short, long, default_value = "oracle-vm")]
        ssh_host: String,

        /// Extra flags passed to `rclone serve webdav` (e.g. "--vfs-cache-mode minimal")
        #[arg(long, allow_hyphen_values = true, value_name = "FLAGS")]
        server_flags: Option<String>,

        /// Extra flags passed to remote `rclone mount` (e.g. "--read-only --vfs-cache-mode minimal")
        #[arg(long, allow_hyphen_values = true, value_name = "FLAGS")]
        mount_flags: Option<String>,
    },
}

pub fn umount(path: &str, ssh_host: &str) -> Result<Output> {
    let mut ssh_cmd = Command::new("ssh");
    let ssh_umount_output = ssh_cmd
        .arg(ssh_host)
        .arg(format!("fusermount -u {}", quote(path)))
        .output()?;

    if !ssh_umount_output.status.success()
        && !String::from_utf8_lossy(&ssh_umount_output.stderr).contains("not found in /etc/mtab")
    {
        let stderr_text = String::from_utf8_lossy(&ssh_umount_output.stderr);
        let code = ssh_umount_output
            .status
            .code()
            .context("no exit code from ssh umount")?;
        bail!(
            "SSH umount error!\nExit code: {}\nStderr: {}",
            code,
            stderr_text.trim()
        );
    } else if !ssh_umount_output.status.success()
        && String::from_utf8_lossy(&ssh_umount_output.stderr).contains("not found in /etc/mtab")
    {
        println!("Already unmounted!");
        return Ok(ssh_umount_output);
    }

    println!("\nUnmounted successfully!");
    Ok(ssh_umount_output)
}

pub fn rclone_server(
    url: &str,
    addr: &str,
    server_flags: Option<String>,
    local_path: &PathBuf,
    read_only: bool,
) -> Result<Guard> {
    let mut rclone_cmd_builder = Command::new("rclone");
    let rclone_cmd = rclone_cmd_builder
        .args(["serve", "webdav"])
        .arg(local_path)
        .args(["--addr", addr, "--log-level", "ERROR"])
        .stderr(Stdio::piped());

    if read_only {
        rclone_cmd.arg("--read-only");
    }

    if let Some(flags) = server_flags {
        for flag in flags.split_whitespace() {
            rclone_cmd.arg(flag);
        }
    }

    let mut rclone_child = rclone_cmd.spawn()?;

    let start = Instant::now();

    loop {
        if let Some(status) = rclone_child.try_wait()? {
            let stderr_text = read_to_string(rclone_child.stderr.context("No stderr output")?)?;
            bail!("rclone died:\nCode: {:?}\nOutput: {}", status, stderr_text);
        }

        if let Ok(resp) = minreq::get(url).with_timeout(1).send()
            && resp.status_code == 200
        {
            println!("rclone is up!");
            break;
        } else if start.elapsed() > Duration::from_secs(5) {
            rclone_child.kill()?;
            rclone_child.wait()?;

            if let Some(stderr) = rclone_child.stderr.take()
                && let Ok(stderr_text) = read_to_string(stderr)
            {
                bail!("rclone did not start in time!\nError: {}", stderr_text);
            }

            bail!("rclone did not start in time!\nNo message from rclone...");
        }

        thread::sleep(Duration::from_millis(100));
    }

    if let Some(mut s) = rclone_child.stderr.take() {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
        });
    }

    println!("Rclone server at: {}", url);

    Ok(Guard {
        child: Some(rclone_child),
    })
}

pub fn ssh_check(ssh_host: &str, mount_path: &str) -> Result<()> {
    let ssh_check_output = Command::new("ssh")
        .arg(ssh_host)
        .arg(format!(
            "[ -L {} ] && echo symlink:y || echo symlink:n; mkdir -p {} || exit 1; mountpoint -q {} && echo mounted:y || echo mounted:n; [ -z \"$(ls -A {})\" ] && echo empty:y || echo empty:n",
            quote(mount_path), quote(mount_path), quote(mount_path), quote(mount_path)
        ))
        .output()?;

    let stdout_text = String::from_utf8_lossy(&ssh_check_output.stdout);

    if !ssh_check_output.status.success() {
        let stderr_text = String::from_utf8_lossy(&ssh_check_output.stderr);
        let code = ssh_check_output
            .status
            .code()
            .context("no exit code from ssh")?;
        bail!(
            "SSH error!\nExit code: {}\nStderr: {}",
            code,
            stderr_text.trim()
        );
    }

    if stdout_text.contains("symlink:y") {
        bail!("aborting: '{}' is a symlink...", mount_path);
    }

    if stdout_text.contains("mounted:y") {
        bail!("aborting: '{}' is already mounted...", mount_path);
    }

    if stdout_text.contains("empty:n") {
        bail!("aborting: '{}' is not empty...", mount_path);
    }

    if !stdout_text.contains("symlink:")
        || !stdout_text.contains("empty:")
        || !stdout_text.contains("mounted:")
    {
        bail!("unexpected response: '{}'", stdout_text.trim());
    }

    Ok(())
}

pub fn ssh_mount(
    port: u16,
    ssh_host: &str,
    mount_path: &str,
    mount_flags: Option<String>,
    url: &str,
) -> Result<Guard> {
    let mut cmd = format!(
        "rclone mount ':webdav,url=\"{}\":' {} --log-level ERROR",
        url,
        quote(mount_path)
    );

    if let Some(flags) = mount_flags {
        for flag in flags.split_whitespace() {
            cmd.push(' ');
            cmd.push_str(flag);
        }
    }

    let mut ssh_cmd = Command::new("ssh");
    let ssh_mount_cmd = ssh_cmd
        .arg("-o")
        .arg("ExitOnForwardFailure=yes")
        .arg("-o")
        .arg("ServerAliveInterval=30")
        .arg("-o")
        .arg("ServerAliveCountMax=3")
        .arg("-R")
        .arg(format!("{}:127.0.0.1:{}", port, port))
        .arg(ssh_host)
        .arg(&cmd)
        .stderr(Stdio::piped());

    let mut ssh_mount_child = ssh_mount_cmd.spawn()?;

    if let Some(status) = ssh_mount_child.try_wait()? {
        // process died early
        let stderr_text =
            read_to_string(ssh_mount_child.stderr.take().context("No stderr output")?)?;
        bail!(
            "ssh mount command died prematurely:\nCode: {:?}\nOutput: {}",
            status,
            stderr_text
        );
    }

    if let Some(mut s) = ssh_mount_child.stderr.take() {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
        });
    }

    Ok(Guard {
        child: Some(ssh_mount_child),
    })
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

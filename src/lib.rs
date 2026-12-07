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
pub struct Args {
    #[command(subcommand)]
    pub comando: Option<Comandos>,
}

#[derive(Subcommand)]
pub enum Comandos {
    Umount {
        #[arg(short, long, default_value = "/home/ubuntu/mnt/mount-guard")]
        path: String,

        #[arg(short, long, default_value = "oracle-vm")]
        ssh_host: String,
    },
    Mount {
        #[arg(required = true)]
        local_path: PathBuf,

        #[arg(long)]
        read_only: bool,

        #[arg(default_value = "/home/ubuntu/mnt/mount-guard", long)]
        mount_path: String,

        #[arg(long, default_value = "oracle-vm")]
        ssh_host: String,

        #[arg(long, allow_hyphen_values = true)]
        server_flags: Option<String>,

        #[arg(long, allow_hyphen_values = true)]
        mount_flags: Option<String>,
    },
}

pub fn umount(path: &str, ssh_host: &str) -> Result<Output> {
    let mut ssh_bind = Command::new("ssh");
    let ssh_umount_cmd = ssh_bind
        .arg(ssh_host)
        .arg(format!("fusermount -u {}", quote(path)))
        .output()?;

    if !ssh_umount_cmd.status.success()
        && !String::from_utf8_lossy(&ssh_umount_cmd.stderr).contains("not found in /etc/mtab")
    {
        let stderr_texto = String::from_utf8_lossy(&ssh_umount_cmd.stderr);
        let code = ssh_umount_cmd
            .status
            .code()
            .context("sem exit code do ssh umount")?;
        bail!(
            "Erro no ssh umount!\nExit code: {}\nSaida de erro: {}",
            code,
            stderr_texto.trim()
        );
    } else if !ssh_umount_cmd.status.success()
        && String::from_utf8_lossy(&ssh_umount_cmd.stderr).contains("not found in /etc/mtab")
    {
        println!("Já está desmontado!");
        return Ok(ssh_umount_cmd);
    }

    println!("\nDesmontado com sucesso!");
    Ok(ssh_umount_cmd)
}

pub fn rclone_server(
    url: &str,
    addr: &str,
    server_flags: Option<String>,
    local_path: &PathBuf,
    read_only: bool,
) -> Result<Guard> {
    let mut rclone_cmd_binding = Command::new("rclone");
    let rclone_cmd = rclone_cmd_binding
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

    let mut rclone_server_child = rclone_cmd.spawn()?;

    let start = Instant::now();

    loop {
        if let Some(status) = rclone_server_child.try_wait()? {
            let stderr_texto =
                read_to_string(rclone_server_child.stderr.context("Sem saida de erro")?)?;
            bail!(
                "rclone morreu:\nCode: {:?}\nSaida: {}",
                status,
                stderr_texto
            );
        }

        if let Ok(resp) = minreq::get(url).with_timeout(1).send()
            && resp.status_code == 200
        {
            println!("rclone esta up!");
            break; // subiu!
        } else if start.elapsed() > Duration::from_secs(5) {
            rclone_server_child.kill()?;
            rclone_server_child.wait()?;

            if let Some(stderr) = rclone_server_child.stderr.take()
                && let Ok(stderr_txt) = read_to_string(stderr)
            {
                bail!("rclone não subiu a tempo!\nError: {}", stderr_txt);
            }

            bail!("rclone não subiu a tempo!\nSem mensagem de pelo rclone...");
        }

        thread::sleep(Duration::from_millis(100));
    }

    if let Some(mut s) = rclone_server_child.stderr.take() {
        thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
        });
    }

    println!("Rclone server em: {}", url);

    Ok(Guard {
        child: Some(rclone_server_child),
    })
}

pub fn ssh_check(ssh_host: &str, mount_path: &str) -> Result<()> {
    let ssh_mp_check = Command::new("ssh")
        .arg(ssh_host)
        .arg(format!(
            "[ -L {} ] && echo symlink:y || echo symlink:n; mkdir -p {} || exit 1; mountpoint -q {} && echo mounted:y || echo mounted:n; [ -z \"$(ls -A {})\" ] && echo empty:y || echo empty:n",
            quote(mount_path), quote(mount_path), quote(mount_path), quote(mount_path)
        ))
        .output()?;

    let stdout_texto = String::from_utf8_lossy(&ssh_mp_check.stdout);

    if !ssh_mp_check.status.success() {
        let stderr_texto = String::from_utf8_lossy(&ssh_mp_check.stderr);
        let code = ssh_mp_check.status.code().context("sem exit code do ssh")?;
        bail!(
            "Erro no ssh!\nExit code: {}\nSaida de erro: {}",
            code,
            stderr_texto.trim()
        );
    }

    if stdout_texto.contains("symlink:y") {
        bail!("abortando: '{}' é symlink...", mount_path);
    }

    if stdout_texto.contains("mounted:y") {
        bail!("abortando: '{}' já está montado...", mount_path);
    }

    if stdout_texto.contains("empty:n") {
        bail!("abortando: '{}' não está vazio...", mount_path);
    }

    if !stdout_texto.contains("symlink:")
        || !stdout_texto.contains("empty:")
        || !stdout_texto.contains("mounted:")
    {
        bail!("resposta inesperada: '{}'", stdout_texto.trim());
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

    let mut ssh_bind = Command::new("ssh");
    let ssh_mount = ssh_bind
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

    let mut ssh_mount_child = ssh_mount.spawn()?;

    if let Some(status) = ssh_mount_child.try_wait()? {
        // processo morreu
        let stderr_texto =
            read_to_string(ssh_mount_child.stderr.take().context("Sem saida de erro")?)?;
        bail!(
            "o comando ssh de montagem morreu de forma prematura:\nCode: {:?}\nSaida: {}",
            status,
            stderr_texto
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

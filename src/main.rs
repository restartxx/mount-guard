use std::{sync::mpsc, thread::sleep, time::Duration};

use anyhow::{Context, Result, ensure};
use clap::{CommandFactory, Parser};
use mount_guard::{Args, Commands, rclone_server, ssh_check, ssh_mount, umount};
use rand::random_range;
use which::which;

fn main() -> Result<()> {
    let cli = Args::parse();

    which("rclone").context("'rclone' command not found on system! Install it and try again.")?;
    which("ssh").context("'ssh' command not found on system! Install it and try again.")?;

    match cli.command {
        Some(Commands::Umount { path, ssh_host }) => {
            umount(path.trim(), &ssh_host)?;
            return Ok(());
        }

        Some(Commands::Mount {
            local_path,
            read_only,
            mount_path,
            ssh_host,
            server_flags,
            mount_flags,
        }) => {
            ensure!(
                local_path.is_dir(),
                "Provided path {} is not a valid directory!",
                local_path.display()
            );

            let (tx, rx) = mpsc::channel();
            ctrlc::set_handler(move || {
                let _ = tx.send(());
            })?;

            let port: u16 = random_range(2000..65000);
            let addr = format!("127.0.0.1:{}", port);
            let url = format!("http://{addr}");

            ssh_check(&ssh_host, &mount_path)?;

            let rclone_guard = rclone_server(&url, &addr, server_flags, &local_path, read_only)?;

            let ssh_mount_guard = ssh_mount(port, &ssh_host, &mount_path, mount_flags, &url)?;

            println!("Press ctrl + c to close the process cleanly.");

            if let Err(e) = rx.recv() {
                drop(ssh_mount_guard);
                drop(rclone_guard);
                let _ = umount(&mount_path, &ssh_host);
                return Err(e.into());
            }

            drop(ssh_mount_guard);
            drop(rclone_guard);
            for i in 0..3 {
                if umount(&mount_path, &ssh_host).ok().is_some() {
                    break;
                }
                if i < 2 {
                    sleep(Duration::from_millis(300));
                }
            }
            println!("\nExiting...");
        }
        None => {
            Args::command().print_long_help()?;
        }
    }

    Ok(())
}

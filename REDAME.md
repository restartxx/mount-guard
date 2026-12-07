# mount-guard

[![Rust](https://img.shields.io/badge/rust-1.88%2B-orange?logo=rust)](https://www.rust-lang.org)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)
[![Built with](https://img.shields.io/badge/built%20with-Rust%20%2B%20rclone-blue)](https://github.com/rclone/rclone)

Mount a local directory on a remote VM via **rclone WebDAV + SSH reverse tunnel**, with automatic cleanup — no orphan processes, no stale mounts.

> No `sshfs` on the remote. No bucket. No sync. Just `rclone` on both sides and an SSH tunnel.

## Why?

You have files locally (e.g. in Termux) and you want them **mounted** inside a VM, as if they were local files there — without copying, without `sshfs`, without setting up a bucket.

`mount-guard` does:

1. `rclone serve webdav` locally, on `127.0.0.1` with a random port
2. `ssh -R` reverse tunnel to forward that port to the VM
3. `rclone mount` on the VM, mounting the WebDAV endpoint

When you hit `Ctrl+C`, it kills the children, retries `umount`, and leaves nothing behind.

## How it works

```mermaid
flowchart LR
    A[Local dir<br/>./src] --> B[rclone serve webdav<br/>127.0.0.1:PORT]
    B --> C[ssh -R PORT:127.0.0.1:PORT<br/>oracle-vm]
    C --> D[rclone mount<br/>:webdav,url=... on VM]
    D --> E[/home/ubuntu/mnt/mount-guard<br/>on VM]
```

## Features

- **RAII `Guard`** — `TERM` → wait 5s → `KILL`. No orphan `rclone` / `ssh` processes
- **Fail-fast `ssh_check`** — checks symlink, already mounted, non-empty dir *before* starting `rclone`
- **`ExitOnForwardFailure=yes`** — fails immediately if the reverse tunnel can't be established
- **Retry `umount`** — handles double `Ctrl+C` with delay + lazy unmount as last resort
- **Shell quoting** — `mount_path` is safely quoted for the remote shell
- **Drained `stderr`** — background drain so long-running children never block on a full pipe
- **Readiness poll** — waits for `rclone serve` to return `200` before mounting, with timeout

## Requirements

- Rust 1.88+ (let-chains, edition 2024)
- `rclone` installed **locally and on the VM**
- `ssh` with access to the VM (e.g. `oracle-vm` in `~/.ssh/config`)
- FUSE on the VM (`fusermount`)

## Install

```bash
git clone https://github.com/restartxx/mount-guard.git
cd mount-guard
cargo build --release
```

The binary will be at `./target/release/mount-guard`.

## Usage

### Mount

```bash
mount-guard mount ./src
```

Mounts `./src` to `/home/ubuntu/mnt/mount-guard` on the VM (default).

Custom path, host and flags:

```bash
mount-guard mount ./src \
  --mount-path /home/ubuntu/mnt/my-project \
  --ssh-host oracle-vm \
  --read-only \
  --server-flags "--vfs-cache-mode minimal" \
  --mount-flags "--read-only --vfs-cache-mode minimal"
```

Press `Ctrl+C` to unmount cleanly. Even a second `Ctrl+C` during `umount` is handled with retries.

### Umount manually

```bash
mount-guard umount --path /home/ubuntu/mnt/mount-guard --ssh-host oracle-vm
```

If it's already unmounted, it prints `Já está desmontado!` and exits cleanly.

### Help

```bash
mount-guard --help
mount-guard mount --help
```

## Defaults

| Flag | Default |
|------|---------|
| `--mount-path` | `/home/ubuntu/mnt/mount-guard` |
| `--ssh-host` | `oracle-vm` |

> Defaults are personal (my VM + my layout). Change them with flags or fork and edit `src/lib.rs`.

## Safety / Cleanup

- `Guard` implements `Drop`: on error, on `Ctrl+C`, or on panic, children get `SIGTERM`, then `SIGKILL` after 5s.
- `umount` is retried 3x with 300ms delay. Last try uses `fusermount -uz` (lazy).
- If `ssh_check` fails, `rclone` is never started.

## Limitations

- Linux target on the VM (uses `fusermount` / `mountpoint`)
- Requires `rclone` + FUSE on the VM
- Default paths are personal, not generic config (yet)
- No `--exec` after mount (planned)

## Development

```bash
cargo fmt
cargo clippy -- -D warnings
cargo test
```

## License

MIT — see [LICENSE](LICENSE).
```

### Depois é só LICENSE + commit

Cria um `LICENSE` com MIT também, rapidinho:

```bash
# no GitHub, quando tu criar o repo, ele tem botão de Add LICENSE -> MIT
# ou cria local com teu nome e ano
```

Aí commita os 2 juntos:

```bash
git add README.md LICENSE
git commit -m "docs: add README and LICENSE"
git push
```

//! One-shot password delivery to OpenSSH; the environment carries only a private socket path.
use rand::{rngs::OsRng, RngCore};
use std::{io::{self, Read, Write}, os::unix::fs::DirBuilderExt, path::{Path, PathBuf}, time::Duration};
use tokio::{io::AsyncWriteExt, net::UnixListener, process::Command};

pub(super) const SOCKET_ENV: &str = "UU_RELAY_ASKPASS_SOCKET";
const MAX_PASSWORD: usize = 1023;

pub(super) fn valid_password(password: &str) -> bool {
    !password.is_empty() && password.len() <= MAX_PASSWORD && !password.contains(['\0', '\n', '\r'])
}

struct PrivateDir(PathBuf);
impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.0.join("ask"));
        let _ = std::fs::remove_dir(&self.0);
    }
}

pub(super) struct Askpass {
    listener: UnixListener,
    _dir: PrivateDir,
}

impl Askpass {
    pub(super) fn new(command: &mut Command) -> io::Result<Self> {
        // A short pathname fits Unix socket limits even when the config directory is long.
        let nonce = OsRng.next_u64();
        let dir = Path::new("/tmp").join(format!("uu-ask-{}-{nonce:016x}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let dir = PrivateDir(dir);
        let socket = dir.0.join("ask");
        let listener = UnixListener::bind(&socket)?;
        command.env(SOCKET_ENV, &socket).env("SSH_ASKPASS_REQUIRE", "force")
            .env("SSH_ASKPASS", std::env::current_exe()?);
        Ok(Self { listener, _dir: dir })
    }

    pub(super) async fn send(self, password: &str) -> io::Result<()> {
        let (mut stream, _) = self.listener.accept().await?;
        if stream.peer_cred()?.uid() != unsafe { libc::geteuid() } {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        // Drop the listener after this one delivery. A second prompt cannot reuse the credential.
        stream.write_all(password.as_bytes()).await?;
        stream.shutdown().await
    }
}

fn read_reply(path: &Path, mut output: impl Write) -> io::Result<()> {
    let socket = std::os::unix::net::UnixStream::connect(path)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut secret = Vec::new();
    socket.take((MAX_PASSWORD + 1) as u64).read_to_end(&mut secret)?;
    let password = std::str::from_utf8(&secret).map_err(|_| io::ErrorKind::InvalidData)?;
    if !valid_password(password) { return Err(io::ErrorKind::InvalidData.into()); }
    // OpenSSH reads the helper's stdout from a private pipe. Never log it or use an argument.
    output.write_all(password.as_bytes())?;
    output.write_all(b"\n")?;
    output.flush()
}

pub(crate) fn run_if_requested() {
    let Some(socket) = std::env::var_os(SOCKET_ENV) else { return; };
    // ssh passes exactly one prompt. No normal host startup or config access in helper mode.
    let ok = std::env::args_os().len() == 2 && read_reply(Path::new(&socket), io::stdout().lock()).is_ok();
    std::process::exit(if ok { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn askpass_uses_a_private_one_shot_socket_and_preserves_password_bytes() {
        let mut cmd = Command::new("ssh");
        let listener = Askpass::new(&mut cmd).unwrap();
        let dir = listener._dir.0.clone();
        let socket = dir.join("ask");
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        let fixture = "  p a$s'测试  ";
        let send = tokio::spawn(async move { listener.send(fixture).await.unwrap(); });
        let reply = socket.clone();
        let output = tokio::task::spawn_blocking(move || {
            let mut output = Vec::new();
            read_reply(&reply, &mut output).unwrap();
            output
        }).await.unwrap();
        send.await.unwrap();
        assert!(output == format!("{fixture}\n").as_bytes());
        assert!(read_reply(&socket, io::sink()).is_err());
        assert!(!dir.exists());
    }
}

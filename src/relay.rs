//! Optional SSH forwarding for the account host. Passwords stay in the local private config.
mod askpass;
pub(crate) use askpass::run_if_requested as run_askpass_if_requested;

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use tokio::process::{Child, Command};

#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
struct Settings {
    host: String,
    user: String,
    port: u16,
    #[serde(default)]
    identity_file: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    password: String,
}

impl Settings {
    fn valid(&self) -> bool {
        let host = &self.host;
        let dns = host.len() <= 253 && host.trim_end_matches('.').split('.').all(|label| {
            !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-')
                && label.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        });
        let user = self.user.as_bytes();
        let identity = &self.identity_file;
        self.port != 0 && (host.parse::<IpAddr>().is_ok() || dns)
            && (1..=64).contains(&user.len()) && user[0] != b'-'
            && user.iter().all(|c| c.is_ascii_alphanumeric() || matches!(*c, b'_' | b'-' | b'.'))
            && (identity.is_empty() || (identity.len() <= 1023 && Path::new(identity).is_absolute()
                && !identity.chars().any(char::is_control)))
            && (self.password.is_empty() || (identity.is_empty() && askpass::valid_password(&self.password)))
    }

    #[cfg(any(uu_gtk, test))]
    fn saved_password(&self, previous: Settings) -> Option<String> {
        (self.host == previous.host && self.user == previous.user && self.port == previous.port
            && !previous.password.is_empty()).then_some(previous.password)
    }
}

fn path() -> PathBuf { crate::config::path().with_file_name("relay.json") }

fn load(path: &Path) -> Result<Option<Settings>, ()> {
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(()),
    };
    let meta = file.metadata().map_err(|_| ())?;
    let mut bytes = Vec::new();
    file.by_ref().take(16 * 1024).read_to_end(&mut bytes).map_err(|_| ())?;
    let config: Settings = serde_json::from_slice(&bytes).map_err(|_| ())?;
    if !config.valid() || (!config.password.is_empty()
        && (meta.mode() & 0o077 != 0 || meta.uid() != unsafe { libc::geteuid() })) { return Err(()); }
    Ok(Some(config))
}

#[cfg(any(uu_gtk, test))]
fn save(path: &Path, config: Option<&Settings>) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let Some(config) = config else {
        return match std::fs::remove_file(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    };
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = (|| {
        serde_json::to_writer_pretty(&mut file, config)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    result
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct Routes {
    pub room: Option<u16>,
    pub signaling: Option<u16>,
}

// Outer None = permit the saved relay; an explicit invalid/zero override disables just that route.
fn parse_override(value: Option<&str>) -> Option<Option<u16>> {
    value.map(|v| v.parse::<u16>().ok().filter(|p| *p != 0))
}

fn port_override(key: &str) -> Option<Option<u16>> {
    let v = std::env::var_os(key);
    parse_override(v.as_deref().map(|v| v.to_str().unwrap_or("")))
}

struct Tunnel {
    settings: Settings,
    routes: Routes,
    child: Child,
}

#[derive(Default)]
pub(crate) struct Relay {
    active: Option<Tunnel>,
    retry_after: Option<tokio::time::Instant>,
    last_failed: Option<Settings>,
}

impl Relay {
    /// Call only before a new room so saving a setting can't kill a live signaling socket.
    pub async fn prepare(&mut self, default_api: bool) -> Routes {
        let room = if default_api { port_override("UU_ROOM_TUNNEL_PORT") } else { Some(None) };
        let signaling = port_override("UU_SIGNALING_TUNNEL_PORT");
        let direct = Routes { room: room.flatten(), signaling: signaling.flatten() };
        if room.is_some() && signaling.is_some() { self.stop().await; return direct; }
        let settings = match load(&path()) {
            Ok(Some(settings)) => settings,
            Ok(None) => { self.stop().await; return direct; }
            Err(()) => { self.stop().await; log::warn!("Ignoring unreadable or invalid relay settings"); return direct; }
        };
        let room_needed = room.is_none();
        let signaling_needed = signaling.is_none();
        if self.active.as_mut().is_some_and(|t| t.settings == settings
            && t.routes.room.is_some() == room_needed && t.routes.signaling.is_some() == signaling_needed
            && matches!(t.child.try_wait(), Ok(None)))
        {
            return merge_routes(direct, self.active.as_ref().unwrap().routes);
        }
        self.stop().await;
        if self.last_failed.as_ref() == Some(&settings) && self.retry_after.is_some_and(|t| t > tokio::time::Instant::now()) {
            return direct;
        }
        match start(&settings, room_needed, signaling_needed).await {
            Ok(tunnel) => {
                log::info!("SSH relay is ready for new account signaling traffic");
                let selected = merge_routes(direct, tunnel.routes);
                self.active = Some(tunnel);
                self.last_failed = None;
                self.retry_after = None;
                selected
            }
            Err(()) => {
                log::warn!("SSH relay unavailable; using the original route for unforwarded traffic");
                self.last_failed = Some(settings);
                self.retry_after = Some(tokio::time::Instant::now() + Duration::from_secs(5));
                direct
            }
        }
    }

    async fn stop(&mut self) {
        if let Some(mut tunnel) = self.active.take() { let _ = tunnel.child.kill().await; }
    }
}

fn merge_routes(external: Routes, managed: Routes) -> Routes {
    Routes { room: external.room.or(managed.room), signaling: external.signaling.or(managed.signaling) }
}

fn ssh_command(config: &Settings, routes: Routes) -> Command {
    let mut command = Command::new("ssh");
    // Trust on first use; never send credentials to a host whose saved key changed.
    command.args(["-F", "/dev/null", "-NT", "-o", "StrictHostKeyChecking=accept-new",
        "-o", "ExitOnForwardFailure=yes", "-o", "ConnectTimeout=10", "-o", "ServerAliveInterval=15",
        "-o", "ServerAliveCountMax=3", "-o", "KbdInteractiveAuthentication=no",
        "-o", "ForwardAgent=no", "-o", "ForwardX11=no"])
        .env_remove(askpass::SOCKET_ENV).env_remove("SSH_ASKPASS").env_remove("SSH_ASKPASS_REQUIRE")
        .arg("-p").arg(config.port.to_string()).arg("-l").arg(&config.user);
    if config.password.is_empty() {
        command.args(["-o", "BatchMode=yes", "-o", "PreferredAuthentications=publickey", "-o", "PasswordAuthentication=no"]);
        if !config.identity_file.is_empty() { command.args(["-o", "IdentitiesOnly=yes", "-i", &config.identity_file]); }
    } else {
        command.args(["-o", "BatchMode=no", "-o", "PreferredAuthentications=password", "-o", "PasswordAuthentication=yes",
            "-o", "PubkeyAuthentication=no", "-o", "NumberOfPasswordPrompts=1"]);
    }
    if let Some(port) = routes.room { command.arg("-L").arg(format!("127.0.0.1:{port}:api.nrd.nie.163.com:443")); }
    if let Some(port) = routes.signaling { command.arg("-D").arg(format!("127.0.0.1:{port}")); }
    command.arg("--").arg(&config.host).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    command
}

async fn start(settings: &Settings, room: bool, signaling: bool) -> Result<Tunnel, ()> {
    let bind = || TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|_| ());
    let room_socket = room.then(bind).transpose()?;
    let signaling_socket = signaling.then(bind).transpose()?;
    let port = |socket: &Option<TcpListener>| -> Result<Option<u16>, ()> {
        socket.as_ref().map(|s| s.local_addr().map(|a| a.port()).map_err(|_| ())).transpose()
    };
    let routes = Routes { room: port(&room_socket)?, signaling: port(&signaling_socket)? };
    let mut command = ssh_command(settings, routes);
    let askpass = (!settings.password.is_empty()).then(|| askpass::Askpass::new(&mut command))
        .transpose().map_err(|_| ())?;
    drop((room_socket, signaling_socket)); // SSH has to bind the two distinct loopback ports itself.
    let mut child = command.spawn().map_err(|_| ())?;
    // The SOCKS listener is opened after the fixed listener; probing it avoids a speculative API TCP request.
    let ready_port = routes.signaling.or(routes.room).ok_or(())?;
    let wait_ready = async {
        loop {
            if child.try_wait().map_err(|_| ())?.is_some() { return Err(()); }
            if tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, ready_port)).await.is_ok() {
                // Allow ExitOnForwardFailure to report a conflicting listener before using the port.
                tokio::time::sleep(Duration::from_millis(80)).await;
                return if matches!(child.try_wait(), Ok(None)) { Ok(()) } else { Err(()) };
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let deliver = async {
        if let Some(askpass) = askpass { askpass.send(&settings.password).await.map_err(|_| ())?; }
        Ok(())
    };
    let result = tokio::time::timeout(Duration::from_secs(12), async { tokio::try_join!(wait_ready, deliver) }).await;
    if !matches!(result, Ok(Ok(_))) { let _ = child.kill().await; return Err(()); }
    Ok(Tunnel { settings: settings.clone(), routes, child })
}

#[cfg(uu_gtk)]
mod ui {
    use super::*;
    use std::ffi::CStr;

    // The C caller supplies writable, NUL-terminated field buffers with the declared lengths.
    #[no_mangle]
    unsafe extern "C" fn uu_relay_read(host: *mut libc::c_char, host_size: usize, user: *mut libc::c_char,
        user_size: usize, identity: *mut libc::c_char, identity_size: usize,
        port: *mut libc::c_int, has_password: *mut libc::c_int) -> libc::c_int
    {
        let settings = match load(&path()) { Ok(Some(s)) => s, Ok(None) => return 0, Err(()) => return 1 };
        unsafe fn copy(out: *mut libc::c_char, size: usize, text: &str) {
            if out.is_null() || text.len() >= size { return; }
            std::ptr::copy_nonoverlapping(text.as_ptr().cast(), out, text.len());
            *out.add(text.len()) = 0;
        }
        copy(host, host_size, &settings.host);
        copy(user, user_size, &settings.user);
        copy(identity, identity_size, &settings.identity_file);
        if !port.is_null() { *port = i32::from(settings.port); }
        if !has_password.is_null() { *has_password = i32::from(!settings.password.is_empty()); }
        0
    }

    #[no_mangle]
    unsafe extern "C" fn uu_relay_write(host: *const libc::c_char, user: *const libc::c_char,
        identity: *const libc::c_char, port: libc::c_int, password_mode: libc::c_int, password: *const libc::c_char) -> libc::c_int
    {
        if host.is_null() || user.is_null() || identity.is_null() || password.is_null() { return 1; }
        let (Ok(host), Ok(user), Ok(identity), Ok(port), Ok(password)) = (CStr::from_ptr(host).to_str(),
            CStr::from_ptr(user).to_str(), CStr::from_ptr(identity).to_str(), u16::try_from(port), CStr::from_ptr(password).to_str()) else { return 1; };
        let host = host.trim();
        let mut settings = Settings { host: host.into(), user: user.trim().into(), port, identity_file: String::new(), password: String::new() };
        if !host.is_empty() {
            if password_mode != 0 {
                settings.password = if password.is_empty() {
                    let Some(saved) = load(&path()).ok().flatten().and_then(|old| settings.saved_password(old)) else { return 3; };
                    saved
                } else { password.to_owned() };
            } else { settings.identity_file = identity.trim().into(); }
            if !settings.valid() { return 1; }
        }
        if save(&path(), (!host.is_empty()).then_some(&settings)).is_ok() { 0 } else { 2 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Settings {
        Settings { host: "relay.example.invalid".into(), user: "relay-user".into(), port: 2222,
            identity_file: "/home/test/my key".into(), password: String::new() }
    }
    #[test]
    fn validation_and_ssh_arguments_allow_only_local_forwards() {
        let good = fixture();
        assert!(good.valid());
        for host in ["", "-option", "ssh://relay.example", "user@server", "relay.example:22", "server\nextra", "server;command"] {
            assert!(!Settings { host: host.into(), ..good.clone() }.valid());
        }
        for host in ["relay.example", "127.0.0.1", "::1"] { assert!(Settings { host: host.into(), ..good.clone() }.valid()); }
        assert!(!Settings { user: "user@host".into(), ..good.clone() }.valid());
        assert!(!Settings { port: 0, ..good.clone() }.valid());
        assert!(!Settings { identity_file: "relative-key".into(), ..good.clone() }.valid());
        let cmd = ssh_command(&good, Routes { room: Some(38143), signaling: Some(38144) });
        let args: Vec<_> = cmd.as_std().get_args().map(|v| v.to_str().unwrap()).collect();
        assert!(args.windows(2).any(|w| w == ["-L", "127.0.0.1:38143:api.nrd.nie.163.com:443"]));
        assert!(args.windows(2).any(|w| w == ["-D", "127.0.0.1:38144"]));
        assert!(args.windows(2).any(|w| w == ["-i", "/home/test/my key"]));
        assert!(args.ends_with(&["--", "relay.example.invalid"]));
        assert!(args.contains(&"StrictHostKeyChecking=accept-new") && args.contains(&"BatchMode=yes"));
    }
    #[test]
    fn overrides_and_settings_round_trip() {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(parse_override(None), None);
        for invalid in ["", "0", "-1", "65536", "bad"] { assert_eq!(parse_override(Some(invalid)), Some(None)); }
        assert_eq!(parse_override(Some("38143")), Some(Some(38143)));
        let dir = std::env::temp_dir().join(format!("uu-relay-test-{}", std::process::id()));
        let path = dir.join("relay.json");
        assert!(load(&path).unwrap().is_none());
        let first = fixture();
        save(&path, Some(&first)).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(load(&path).unwrap().as_ref() == Some(&first));
        let second = Settings { host: "new.example.invalid".into(), ..first };
        save(&path, Some(&second)).unwrap();
        assert!(load(&path).unwrap().as_ref() == Some(&second));
        save(&path, None).unwrap();
        assert!(load(&path).unwrap().is_none());
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn password_is_not_an_argument_or_environment_value_and_is_bound_to_saved_destination() {
        use std::os::unix::fs::PermissionsExt;
        let secret = "  test password $'  ";
        let config = Settings { password: secret.into(), identity_file: String::new(), ..fixture() };
        assert!(config.valid());
        assert!(!Settings { password: "two\nlines".into(), ..config.clone() }.valid());
        assert!(!Settings { password: secret.into(), ..fixture() }.valid());
        assert!(config.saved_password(config.clone()).as_deref() == Some(secret));
        for changed in [Settings { port: 22, ..config.clone() }, Settings { user: "new-user".into(), ..config.clone() },
            Settings { host: "new.example.invalid".into(), ..config.clone() }] {
            assert!(changed.saved_password(config.clone()).is_none());
        }
        let command = ssh_command(&config, Routes { room: Some(38143), signaling: Some(38144) });
        let args: Vec<_> = command.as_std().get_args().map(|v| v.to_str().unwrap()).collect();
        assert!(args.contains(&"StrictHostKeyChecking=accept-new") && args.contains(&"PreferredAuthentications=password"));
        assert!(args.contains(&"PasswordAuthentication=yes") && args.contains(&"NumberOfPasswordPrompts=1"));
        assert!(!args.contains(&"-i") && !args.iter().any(|arg| arg.contains(secret)));
        assert!(!command.as_std().get_envs().filter_map(|(_, value)| value).any(|value| value.to_string_lossy().contains(secret)));
        let dir = std::env::temp_dir().join(format!("uu-relay-pass-test-{}-{:016x}", std::process::id(), rand::random::<u64>()));
        let path = dir.join("relay.json");
        save(&path, Some(&config)).unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(load(&path).unwrap().as_ref() == Some(&config));
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(load(&path).is_err());
        save(&path, Some(&fixture())).unwrap();
        assert!(load(&path).unwrap().unwrap().password.is_empty());
        assert!(!std::fs::read_to_string(&path).unwrap().contains("\"password\""));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

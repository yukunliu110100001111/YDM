//! Per-launch Windows named pipe credentials. Keep the two proofs in the
//! current user's app data directory. No browser messages are written there.
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

#[cfg(windows)]
pub(crate) fn system_tool(name: &str) -> io::Result<std::process::Command> {
    use std::{os::windows::process::CommandExt, path::PathBuf};
    let root = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .ok_or_else(|| io::Error::other("SystemRoot is missing"))?;
    let mut cmd = std::process::Command::new(root.join("System32").join(name));
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    Ok(cmd)
}

/// Restrict the newly created, still empty discovery file to the current
/// Windows identity even when a custom data directory inherits broader ACLs.
#[cfg(windows)]
fn restrict_session_file(path: &Path) -> io::Result<()> {
    let output = system_tool(r"WindowsPowerShell\v1.0\powershell.exe")?
        .env("YDM_SESSION_FILE", path)
        .args(["-NoProfile", "-NonInteractive", "-Command", r"
            $ErrorActionPreference='Stop'
            $user=[Security.Principal.WindowsIdentity]::GetCurrent().User
            $acl=New-Object System.Security.AccessControl.FileSecurity
            $acl.SetAccessRuleProtection($true,$false)
            $rule=[Security.AccessControl.FileSystemAccessRule]::new($user,'FullControl','Allow')
            $acl.AddAccessRule($rule)
            [IO.File]::SetAccessControl($env:YDM_SESSION_FILE,$acl)
            if (![IO.File]::GetAccessControl($env:YDM_SESSION_FILE).AreAccessRulesProtected) { exit 1 }
        "])
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(
            "could not restrict YDM IPC session permissions",
        ));
    }
    Ok(())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Session {
    pid: u32,
    secret: String,
}

impl Session {
    #[cfg(windows)]
    pub fn generate() -> io::Result<Self> {
        // Use the OS RNG through the built-in .NET API. No script files,
        // profiles or user input. If unavailable, keep integration disabled.
        let output = system_tool(r"WindowsPowerShell\v1.0\powershell.exe")?
            .args(["-NoProfile", "-NonInteractive", "-Command",
                "$ErrorActionPreference='Stop'; $b=New-Object byte[] 32; [Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($b); [BitConverter]::ToString($b).Replace('-','')"])
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(
                "Windows could not create the browser IPC session",
            ));
        }
        let value = Self {
            pid: std::process::id(),
            secret: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
        };
        value.validate()?;
        Ok(value)
    }

    fn validate(&self) -> io::Result<()> {
        if self.pid == 0
            || self.secret.len() != 64
            || !self.secret.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "invalid YDM IPC session",
            ));
        }
        Ok(())
    }

    pub fn pipe_name(&self) -> String {
        format!(r"\\.\pipe\app.ydm.desktop.{}", self.pid)
    }

    pub fn client_proof(&self) -> &[u8] {
        &self.secret.as_bytes()[..32]
    }

    pub fn server_proof(&self) -> &[u8] {
        &self.secret.as_bytes()[32..]
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() || !path.symlink_metadata()?.is_file() {
            return Err(io::Error::other("invalid YDM IPC session path"));
        }
        let file = File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("invalid YDM IPC session file"));
        }
        let value: Self = serde_json::from_reader(file.take(1024))?;
        value.validate()?;
        Ok(value)
    }

    pub fn publish(&self, path: &Path) -> io::Result<()> {
        let parent = path
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or_else(|| io::Error::other("no absolute user directory for YDM IPC"))?;
        fs::create_dir_all(parent)?;
        match path.symlink_metadata() {
            Ok(meta) if !meta.is_file() || Self::read(path).is_err() => {
                return Err(io::Error::other("refusing to replace unrelated IPC path"));
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let tmp = parent.join(format!("ydm-session-{}.tmp", self.pid));
        let mut file = File::create_new(&tmp)?;
        let result = (|| {
            #[cfg(windows)]
            restrict_session_file(&tmp)?;
            file.write_all(&serde_json::to_vec(self)?)?;
            drop(file);
            fs::rename(&tmp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        result
    }

    /// Check the server before sending any browser payload, including cookies.
    pub fn authenticate(&self, stream: &mut (impl Read + Write)) -> io::Result<()> {
        stream.write_all(self.client_proof())?;
        let mut proof = [0; 32];
        stream.read_exact(&mut proof)?;
        if proof != self.server_proof() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "incorrect YDM IPC session",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_matching_server_gets_a_request() {
        let s = Session {
            pid: 4321,
            secret: format!("{}{}", "a".repeat(32), "b".repeat(32)),
        };
        assert_eq!(s.pipe_name(), r"\\.\pipe\app.ydm.desktop.4321");
        let mut good =
            io::Cursor::new(format!("{}{}", " ".repeat(32), "b".repeat(32)).into_bytes());
        s.authenticate(&mut good).unwrap();
        assert_eq!(&good.into_inner()[..32], s.client_proof());
        let mut wrong = io::Cursor::new(vec![b'a'; 64]);
        assert_eq!(
            s.authenticate(&mut wrong).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
    }

    #[test]
    fn session_rotation_preserves_unrelated_files() {
        let dir = std::env::temp_dir().join(format!("ydm-session-test-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("browser-session.json");
        let mut s = Session {
            pid: 125,
            secret: "1".repeat(64),
        };
        s.publish(&path).unwrap();
        s.secret = "2".repeat(64);
        s.publish(&path).unwrap();
        assert_eq!(Session::read(&path).unwrap().secret, s.secret);
        fs::write(&path, "other file").unwrap();
        assert!(s.publish(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "other file");
        fs::remove_dir_all(dir).unwrap();
    }
}

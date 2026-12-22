//! A git server over HTTP, which serves one repository through `git http-backend`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

pub struct GitServer {
    pub url: String,
    root: TempDir,
    credentials: Arc<Mutex<Vec<String>>>,
}

impl GitServer {
    /// `writers` and `readers` are `user:password` pairs. A reader that pushes gets a 403, and
    /// anyone else a 401.
    pub fn start(writers: &[&str], readers: &[&str]) -> Self {
        let root = TempDir::new().unwrap();
        let repository = root.path().join("owner/repo.git");
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .arg("-C")
                .arg(root.path())
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        let repository = repository.to_str().unwrap();
        git(&["init", "--quiet", "--bare", repository]);
        git(&["-C", repository, "config", "http.receivepack", "true"]);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let access = Access {
            writers: writers.iter().map(|pair| pair.to_string()).collect(),
            readers: readers.iter().map(|pair| pair.to_string()).collect(),
            seen: Arc::clone(&seen),
        };
        let project_root = root.path().to_path_buf();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                access.answer(&project_root, stream);
            }
        });
        Self {
            url,
            root,
            credentials: seen,
        }
    }

    pub fn remote(&self) -> String {
        format!("{}/owner/repo.git", self.url)
    }

    pub fn remote_as(&self, credentials: &str) -> String {
        self.remote()
            .replacen("http://", &format!("http://{credentials}@"), 1)
    }

    /// Pushes the `main` branch of `checkout` without going through HTTP.
    pub fn seed(&self, checkout: &Path) {
        let status = Command::new("git")
            .current_dir(checkout)
            .args(["push", "--quiet"])
            .arg(self.repository())
            .arg("main")
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// The bare repository it serves.
    pub fn repository(&self) -> PathBuf {
        self.root.path().join("owner/repo.git")
    }

    pub fn refs(&self, prefix: &str) -> String {
        let output = Command::new("git")
            .current_dir(self.repository())
            .args(["for-each-ref", "--format=%(refname:lstrip=2)", prefix])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// The content of `path` at the tip of `branch`.
    pub fn file(&self, branch: &str, path: &str) -> String {
        let output = Command::new("git")
            .current_dir(self.repository())
            .args(["show", &format!("{branch}:{path}")])
            .output()
            .unwrap();
        assert!(output.status.success(), "{branch}:{path}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// The distinct credentials it was sent, in order.
    pub fn credentials(&self) -> Vec<String> {
        self.credentials.lock().unwrap().clone()
    }
}

struct Access {
    writers: Vec<String>,
    readers: Vec<String>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl Access {
    fn answer(&self, project_root: &Path, mut stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut request = String::new();
        reader.read_line(&mut request).unwrap();
        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
            }
        }
        let header = |name: &str| {
            headers
                .iter()
                .find(|(key, _)| key == name)
                .map_or("", |(_, value)| value.as_str())
        };
        let mut body = vec![0; header("content-length").parse().unwrap_or(0)];
        reader.read_exact(&mut body).unwrap();

        let refusal = self.refuse(header("authorization"), request.contains("receive-pack"));
        if let Some(status) = refusal {
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nWWW-Authenticate: Basic realm=\"git\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            return;
        }

        let mut words = request.split_whitespace();
        let method = words.next().unwrap();
        let target = words.next().unwrap();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let mut backend = Command::new("git")
            .arg("http-backend")
            .env("GIT_PROJECT_ROOT", project_root)
            .env("GIT_HTTP_EXPORT_ALL", "1")
            .env("REQUEST_METHOD", method)
            .env("PATH_INFO", path)
            .env("QUERY_STRING", query)
            .env("CONTENT_TYPE", header("content-type"))
            .env("CONTENT_LENGTH", body.len().to_string())
            .env("HTTP_CONTENT_ENCODING", header("content-encoding"))
            .env("GIT_PROTOCOL", header("git-protocol"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        backend.stdin.take().unwrap().write_all(&body).unwrap();
        let response = backend.wait_with_output().unwrap().stdout;
        let status = response
            .strip_prefix(b"Status: ")
            .and_then(|rest| rest.split(|byte| *byte == b'\r').next())
            .map_or("200 OK".into(), String::from_utf8_lossy);
        let _ = write!(stream, "HTTP/1.1 {status}\r\nConnection: close\r\n");
        let _ = stream.write_all(&response);
    }

    /// The status that refuses the request, if any.
    fn refuse(&self, authorization: &str, push: bool) -> Option<&'static str> {
        let Some((_, sent)) = authorization.split_once(' ') else {
            return Some("401 Unauthorized");
        };
        let is_sent = |pair: &&String| base64(pair) == sent;
        let writer = self.writers.iter().find(is_sent);
        let reader = self.readers.iter().find(is_sent);
        let name = writer
            .or(reader)
            .map_or_else(|| format!("unknown: {sent}"), String::clone);
        let mut seen = self.seen.lock().unwrap();
        if !seen.contains(&name) {
            seen.push(name);
        }
        match (writer, reader) {
            (Some(_), _) => None,
            (None, Some(_)) => push.then_some("403 Forbidden"),
            (None, None) => Some("401 Unauthorized"),
        }
    }
}

pub fn base64(text: &str) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    text.as_bytes()
        .chunks(3)
        .flat_map(|chunk| {
            let bits = (0..3).fold(0u32, |bits, i| {
                bits << 8 | u32::from(*chunk.get(i).unwrap_or(&0))
            });
            (0..4).map(move |i| {
                if i > chunk.len() {
                    '='
                } else {
                    ALPHABET[(bits >> (18 - 6 * i) & 63) as usize] as char
                }
            })
        })
        .collect()
}

//! The process that finds formulas (`gpui/islands/pdf-latex`): the bundled
//! Node, allowed to read its own folder and nothing else, given the PDF on
//! its standard input. One thread talks to it, a request at a time, and a
//! request that does not answer in time ends the process.

use std::{
    io::{BufRead as _, BufReader, Read as _, Write as _},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, OnceLock, mpsc},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use futures::{
    FutureExt as _,
    channel::oneshot,
    future::{BoxFuture, Shared},
};
use serde::Deserialize;

use super::PageFormulas;

/// What one page may take, and what handing a document over may, which
/// includes starting the process.
pub const PAGE_TIMEOUT: Duration = Duration::from_secs(1);
const OPEN_TIMEOUT: Duration = Duration::from_secs(5);
/// The process leaves after 90 s without a request (`helper.mjs`), so one
/// that has idled near that long is replaced before it is asked anything.
const STALE: Duration = Duration::from_secs(60);
const LARGEST_PDF: u64 = 256 << 20;
const LARGEST_REPLY: u64 = 16 << 20;

/// A PDF on disk, and the digest of the bytes the viewer shows: a rebuilt
/// file is not read against the old pages.
#[derive(Debug, PartialEq)]
pub struct Document {
    pub path: PathBuf,
    pub digest: String,
}

/// One page's formulas, when they are known; `None` when they cannot be.
pub type Reading = Shared<BoxFuture<'static, Option<Arc<PageFormulas>>>>;

struct Job {
    document: Arc<Document>,
    page: usize,
    deadline: Instant,
    reply: oneshot::Sender<Option<Arc<PageFormulas>>>,
}

/// Asks for a page's (0-based) formulas, known by `deadline` or not at all.
/// A reading nobody holds any longer is never asked.
pub fn recognize(document: Arc<Document>, page: usize, deadline: Instant) -> Reading {
    static JOBS: OnceLock<mpsc::Sender<Job>> = OnceLock::new();
    let jobs = JOBS.get_or_init(|| {
        let (jobs, queue) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("pdf-latex".into())
            .spawn(move || {
                let mut helper = Helper::new(Launch::find());
                for job in queue {
                    if job.reply.is_canceled() {
                        continue;
                    }
                    let found = in_time(&mut helper, &job.document, job.page, job.deadline);
                    job.reply.send(found.map(Arc::new)).ok();
                }
            })
            .expect("a thread");
        jobs
    });
    let (reply, found) = oneshot::channel();
    jobs.send(Job {
        document,
        page,
        deadline,
        reply,
    })
    .ok();
    found.map(|found| found.ok().flatten()).boxed().shared()
}

/// A page's formulas, if they are read by `deadline`: judged here, where the
/// reading ends, so that no copy takes a late one for one that was ready.
fn in_time(
    helper: &mut Helper,
    document: &Arc<Document>,
    page: usize,
    deadline: Instant,
) -> Option<PageFormulas> {
    if Instant::now() >= deadline {
        return None;
    }
    let found = helper
        .page(document, page)
        .map_err(|error| log::warn!("formulas on page {}: {error:#}", page + 1))
        .ok()?;
    (Instant::now() <= deadline).then_some(found)
}

/// The Node to run and the bundled helper it runs.
pub struct Launch {
    pub node: PathBuf,
    pub script: PathBuf,
}

impl Launch {
    /// The app's own Node; only a checkout without the bundled runtime takes
    /// the developer's, so that a packaged app hands a PDF to nothing else.
    fn find() -> Option<Self> {
        let bundled = crate::structured::resources::agent_bundle()
            .join("synara-runtime/bin")
            .join(if cfg!(windows) { "node.exe" } else { "node" });
        let node = if bundled.is_file() {
            bundled
        } else {
            crate::structured::resources::checkout_gpui()?;
            crate::plugins::development_node()?.0
        };
        let script = crate::structured::resources::islands_dir()?.join("pdf-latex/helper.mjs");
        Some(Self { node, script })
    }

    fn command(&self) -> Result<Command> {
        let script = absolute(&self.script)?;
        let folder = script.parent().context("the helper has no folder")?;
        let mut allowed = std::ffi::OsString::from("--allow-fs-read=");
        allowed.push(folder);
        let mut command = Command::new(&self.node);
        command
            // Without this flag the helper must not run at all: a Node that
            // does not know it refuses to start.
            .arg("--permission")
            .arg(allowed)
            .arg("--max-old-space-size=1024")
            // The permission model lets it open connections, so a PDF must
            // not be able to run text as code.
            .arg("--disallow-code-generation-from-strings")
            .arg(&script)
            .current_dir(folder)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            // Node does not start without it.
            if let Some(root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", root);
            }
            // CREATE_NO_WINDOW
            command.creation_flags(0x0800_0000);
        }
        Ok(command)
    }
}

/// Node's permission check compares real paths; on Windows the canonical
/// form is one Node does not take.
fn absolute(path: &Path) -> Result<PathBuf> {
    Ok(if cfg!(windows) {
        std::path::absolute(path)?
    } else {
        path.canonicalize()?
    })
}

struct Process {
    child: Child,
    /// Written from a thread of its own, so that a helper that stops reading
    /// cannot hold up the wait for its answer.
    input: mpsc::Sender<Vec<u8>>,
    replies: mpsc::Receiver<Vec<u8>>,
    /// The document handed over, and whether it could be opened.
    holds: Option<(Arc<Document>, bool)>,
    used: Instant,
    asked: u64,
}

impl Drop for Process {
    fn drop(&mut self) {
        self.child.kill().ok();
        self.child.wait().ok();
    }
}

#[derive(Deserialize)]
struct Reply {
    id: u64,
    ok: bool,
    #[serde(default)]
    error: String,
    #[serde(flatten)]
    found: PageFormulas,
}

impl Process {
    fn start(launch: &Launch) -> Result<Self> {
        let mut child = launch.command()?.spawn().context("Node did not start")?;
        let mut stdin = child.stdin.take().context("no stdin")?;
        let stdout = child.stdout.take().context("no stdout")?;
        let (input, to_write) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for bytes in to_write {
                if stdin
                    .write_all(&bytes)
                    .and_then(|()| stdin.flush())
                    .is_err()
                {
                    break;
                }
            }
        });
        let (answered, replies) = mpsc::channel();
        std::thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            loop {
                let mut line = Vec::new();
                let read = (&mut stdout)
                    .take(LARGEST_REPLY)
                    .read_until(b'\n', &mut line);
                // A line cut short by the limit ends the conversation.
                if read.is_err() || line.last() != Some(&b'\n') || answered.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            input,
            replies,
            holds: None,
            used: Instant::now(),
            asked: 0,
        })
    }

    fn ask(
        &mut self,
        mut request: serde_json::Value,
        body: Vec<u8>,
        timeout: Duration,
    ) -> Result<Reply> {
        self.asked += 1;
        request["id"] = self.asked.into();
        let mut header = serde_json::to_vec(&request)?;
        header.push(b'\n');
        self.input.send(header).context("the helper is gone")?;
        if !body.is_empty() {
            self.input.send(body).context("the helper is gone")?;
        }
        let line = self
            .replies
            .recv_timeout(timeout)
            .map_err(|error| anyhow!("no answer: {error}"))?;
        let reply: Reply = serde_json::from_slice(&line).context("an answer that is not one")?;
        ensure!(reply.id == self.asked, "an answer to another request");
        self.used = Instant::now();
        Ok(reply)
    }
}

pub struct Helper {
    launch: Option<Launch>,
    process: Option<Process>,
}

impl Helper {
    pub fn new(launch: Option<Launch>) -> Self {
        Self {
            launch,
            process: None,
        }
    }

    pub fn page(&mut self, document: &Arc<Document>, page: usize) -> Result<PageFormulas> {
        let found = self.ask_page(document, page);
        match found {
            // The helper answered that it cannot: it goes on.
            Ok(Err(refused)) => Err(anyhow!("{refused}")),
            Ok(Ok(found)) => Ok(found),
            // Anything else leaves it in an unknown state.
            Err(error) => {
                self.process = None;
                Err(error)
            }
        }
    }

    fn ask_page(
        &mut self,
        document: &Arc<Document>,
        page: usize,
    ) -> Result<Result<PageFormulas, String>> {
        if self
            .process
            .as_ref()
            .is_some_and(|process| process.used.elapsed() > STALE)
        {
            self.process = None;
        }
        let process = match &mut self.process {
            Some(process) => process,
            empty => {
                let launch = self.launch.as_ref().context("no Node to run")?;
                empty.insert(Process::start(launch)?)
            }
        };
        let opened = match &process.holds {
            Some((held, opened)) if held == document => *opened,
            _ => {
                let bytes = read(document)?;
                let request = serde_json::json!({ "op": "open", "length": bytes.len() });
                let opened = process.ask(request, bytes, OPEN_TIMEOUT)?.ok;
                process.holds = Some((document.clone(), opened));
                opened
            }
        };
        if !opened {
            return Ok(Err("the helper cannot read this PDF".into()));
        }
        let request = serde_json::json!({ "op": "page", "page": page + 1 });
        let reply = process.ask(request, Vec::new(), PAGE_TIMEOUT)?;
        Ok(if reply.ok {
            Ok(reply.found)
        } else {
            Err(reply.error)
        })
    }
}

/// The document's bytes, if they are still the ones shown.
fn read(document: &Document) -> Result<Vec<u8>> {
    let length = std::fs::metadata(&document.path)?.len();
    ensure!(
        length <= LARGEST_PDF,
        "a PDF of {length} bytes is too large"
    );
    let bytes = std::fs::read(&document.path)?;
    if lattice_core::review_pdf::digest(&bytes) != document.digest {
        bail!("the PDF changed on disk");
    }
    Ok(bytes)
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    /// A stand-in for Node that speaks the helper's protocol, or fails as
    /// `mode` beside the script says.
    const STAND_IN: &str = r#"#!/bin/sh
id=0
while IFS= read -r line; do
    id=$((id + 1))
    mode=$(cat mode)
    case "$line" in
    *'"op":"open"'*)
        stage=open
        length=$(printf '%s' "$line" | sed 's/.*"length":\([0-9]*\).*/\1/')
        head -c "$length" >/dev/null
        ;;
    *) stage=page ;;
    esac
    case "$mode" in
    "$stage is late") sleep 0.3; echo "{\"id\":$id,\"ok\":true,\"formulas\":[],\"unsure\":[]}" ;;
    "$stage exits") exit 1 ;;
    "$stage is silent") exec sleep 30 ;;
    "$stage answers garbage") echo 'not json' ;;
    "$stage answers another request") echo '{"id":999,"ok":true}' ;;
    "$stage is cut short") printf '{"id":%s,"ok":tr' "$id"; exit 0 ;;
    "$stage refuses") echo "{\"id\":$id,\"ok\":false,\"error\":\"no\"}" ;;
    *) echo "{\"id\":$id,\"ok\":true,\"formulas\":[],\"unsure\":[]}" ;;
    esac
done
"#;

    // The ask: a copy never fails. Every way the process can fail, at either
    // request, gives an error in bounded time (the copy then keeps the
    // page's characters), and the next page is read all the same.
    #[test]
    fn every_way_the_helper_fails_is_an_error_it_recovers_from() {
        let folder = tempfile::tempdir().unwrap();
        let node = folder.path().join("node");
        let script = folder.path().join("helper.mjs");
        let pdf = folder.path().join("paper.pdf");
        std::fs::write(&node, STAND_IN).unwrap();
        std::fs::set_permissions(&node, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(&script, "").unwrap();
        std::fs::write(&pdf, "%PDF-1.4 stand-in\n").unwrap();
        let document = Arc::new(Document {
            path: pdf.clone(),
            digest: lattice_core::review_pdf::digest(&std::fs::read(&pdf).unwrap()),
        });
        let set = |mode: &str| std::fs::write(folder.path().join("mode"), mode).unwrap();
        let launch = |node: PathBuf| {
            Some(Launch {
                node,
                script: script.clone(),
            })
        };
        for stage in ["open", "page"] {
            for failure in [
                "exits",
                "is silent",
                "answers garbage",
                "answers another request",
                "is cut short",
                "refuses",
            ] {
                let mode = format!("{stage} {failure}");
                set(&mode);
                let mut helper = Helper::new(launch(node.clone()));
                let asked = Instant::now();
                assert!(helper.page(&document, 0).is_err(), "{mode}");
                assert!(asked.elapsed() < OPEN_TIMEOUT + PAGE_TIMEOUT, "{mode}");
                set("works");
                // A refusal is the helper's own answer about this file, which
                // it keeps to; every other failure is tried afresh.
                assert_eq!(
                    helper.page(&document, 0).is_ok(),
                    mode != "open refuses",
                    "{mode}"
                );
            }
        }
        // A page read after its second keeps its characters.
        set("works");
        let mut helper = Helper::new(launch(node.clone()));
        let soon = |wait| Instant::now() + wait;
        assert!(in_time(&mut helper, &document, 0, soon(OPEN_TIMEOUT)).is_some());
        assert!(in_time(&mut helper, &document, 0, Instant::now()).is_none());
        set("page is late");
        let deadline = soon(std::time::Duration::from_millis(100));
        assert!(in_time(&mut helper, &document, 0, deadline).is_none());

        set("works");
        assert!(Helper::new(None).page(&document, 0).is_err());
        assert!(
            Helper::new(launch(folder.path().join("no-such-node")))
                .page(&document, 0)
                .is_err()
        );
        // A file rebuilt since it was shown is not read.
        std::fs::write(&pdf, "%PDF-1.4 rebuilt\n").unwrap();
        assert!(Helper::new(launch(node)).page(&document, 0).is_err());
    }
}

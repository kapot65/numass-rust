use super::{Answer, Caret, Query};
use iced::Task;
use numass_viewer_api::luau::{DEFS, Session};
use std::{env, path::PathBuf, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

#[derive(Default)]
pub struct Client {
    sender: Option<mpsc::Sender<Job>>,
}

struct Job {
    id: usize,
    query: Query,
    text: String,
    at: Caret,
    reply: oneshot::Sender<Answer>,
}

impl Client {
    pub(super) fn send(&mut self, id: usize, query: Query, text: &str, at: Caret) -> Task<Answer> {
        if self.sender.as_ref().is_some_and(mpsc::Sender::is_closed) {
            self.sender = None;
        }
        let mut start = None;
        let sender = self.sender.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel(2);
            start = Some(rx);
            tx
        });
        let (reply, result) = oneshot::channel();
        let job = Job {
            id,
            query,
            text: text.into(),
            at,
            reply,
        };
        if sender.try_send(job).is_err() {
            return Task::done(Answer::Busy);
        }
        Task::perform(
            async move {
                if let Some(rx) = start {
                    tokio::spawn(run(rx));
                }
                result
                    .await
                    .unwrap_or_else(|_| Answer::Info("Luau LSP stopped".into()))
            },
            std::convert::identity,
        )
    }
}

fn binary() -> Option<PathBuf> {
    if let Some(path) = env::var_os("NUMASS_LUAU_LSP") {
        let path = PathBuf::from(path);
        return path.is_absolute().then_some(path);
    }
    let cwd = env::current_dir().ok()?.canonicalize().ok()?;
    let name = if cfg!(windows) {
        "luau-lsp.exe"
    } else {
        "luau-lsp"
    };
    env::split_paths(&env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .filter_map(|dir| dir.canonicalize().ok())
        .filter(|dir| dir != &cwd)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

async fn run(mut rx: mpsc::Receiver<Job>) {
    let mut session: Option<Session> = None;
    loop {
        let job = if session.is_some() {
            match timeout(Duration::from_secs(60), rx.recv()).await {
                Ok(job) => job,
                Err(_) => {
                    stop(session.take()).await;
                    continue;
                }
            }
        } else {
            rx.recv().await
        };
        let Some(job) = job else { break };
        if job.reply.is_closed() {
            continue;
        }
        // Never retry automatically. A later explicit command may start a new session.
        let answer = match timeout(Duration::from_secs(5), execute(&mut session, &job)).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(reason)) => {
                stop(session.take()).await;
                Answer::Info(reason.into())
            }
            Err(_) => {
                drop(session.take());
                Answer::Info("Luau LSP timed out".into())
            }
        };
        let _ = job.reply.send(answer);
    }
    stop(session).await;
}

async fn stop(session: Option<Session>) {
    if let Some(session) = session {
        let _ = timeout(Duration::from_secs(1), session.shutdown()).await;
    }
}

async fn execute(session: &mut Option<Session>, job: &Job) -> Result<Answer, &'static str> {
    const UNAVAILABLE: &str =
        "Luau LSP unavailable. Set NUMASS_LUAU_LSP to an absolute path or use Check Luau.";
    let server =
        match session {
            Some(server) => server,
            None => {
                let path = binary().ok_or(UNAVAILABLE)?;
                session.insert(Session::start(&path, DEFS).await.map_err(
                    |_| "Cannot start luau-lsp. Check NUMASS_LUAU_LSP or use Check Luau.",
                )?)
            }
        };
    server.query(job.id, job.query, &job.text, job.at).await
}

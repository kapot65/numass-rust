use super::{
    Action, Answer, Message, Query,
    server::{DEFS, Session},
};
use iced::{Task, widget::text_editor::Position};
use std::{env, path::PathBuf, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

#[derive(Default)]
pub(in crate::parameters) struct Client {
    sender: Option<mpsc::Sender<Job>>,
}

struct Job {
    id: usize,
    query: Query,
    text: String,
    at: Position,
    reply: oneshot::Sender<Answer>,
}

impl Client {
    pub(super) fn request(
        &mut self,
        id: usize,
        ticket: u64,
        query: Query,
        text: &str,
        at: Position,
    ) -> Task<Message> {
        let message = move |answer| Message::Luau(id, Action::Received(ticket, answer));
        if text.len() > 256 * 1024 {
            return Task::done(message(Answer::Info(
                "Luau LSP: script exceeds 256 KiB".into(),
            )));
        }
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
            return Task::done(message(Answer::Info("Luau LSP busy; try again".into())));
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
            message,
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
    let Job {
        id,
        text,
        at,
        query,
        ..
    } = job;
    match query {
        Query::Complete => server
            .complete(*id, text, *at)
            .await
            .map(Answer::Completions),
        Query::Hover => server.hover(*id, text, *at).await.map(Answer::Info),
        Query::Signature => server.signature(*id, text, *at).await.map(Answer::Info),
        Query::Definition => server
            .definition(*id, text, *at)
            .await
            .map(|target| match target {
                Some(position) => Answer::Locations(vec![(position, "Go to definition".into())]),
                None => Answer::Info("No definition in this script".into()),
            }),
        Query::Diagnostics => server.diagnostics(*id, text).await.map(Answer::Locations),
    }
    .map_err(|_| {
        if server.check_defs().is_err() {
            "Luau LSP failed to load defs.d.luau"
        } else {
            "Luau LSP request failed; retry or use Check Luau."
        }
    })
}

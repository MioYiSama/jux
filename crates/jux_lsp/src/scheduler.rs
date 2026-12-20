//! Priority scheduling. Only workers hold query sessions, never the reply queue.
use crate::Result;
use crossbeam_channel::{Receiver, Sender, select_biased, unbounded};
use jux_ide::Index;
use jux_sema::{AnalysisSession, AnalysisSnapshot};
use lsp_server::RequestId;
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::Instant,
};

pub(crate) type Flag = Arc<AtomicBool>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    pub(crate) revision: u64,
    pub(crate) environment: u64,
}

pub(crate) enum Output {
    Warm(Index),
    Reply(Result<Value>),
    Diagnostics {
        uri: String,
        version: i32,
        generation: u64,
        items: Value,
    },
}
pub(crate) struct Finished {
    pub(crate) stamp: Stamp,
    pub(crate) id: Option<RequestId>,
    pub(crate) output: Option<Output>,
}

type Work = Box<dyn FnOnce(&AnalysisSession<'_>) -> Output + std::panic::UnwindSafe + Send>;
struct Job {
    snapshot: AnalysisSnapshot,
    stamp: Stamp,
    id: Option<RequestId>,
    cancel: Flag,
    revision_cancel: Flag,
    work: Work,
}

impl Job {
    fn execute(self, spent: &AtomicU64) -> Finished {
        let Self {
            snapshot,
            stamp,
            id,
            cancel,
            revision_cancel,
            work,
        } = self;
        let cancelled =
            || cancel.load(Ordering::Acquire) || revision_cancel.load(Ordering::Acquire);
        let start = Instant::now();
        let output = if cancelled() {
            None
        } else {
            let result = snapshot.try_analyze(work).ok();
            if result.is_none() || cancelled() {
                spent.fetch_add(
                    u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX),
                    Ordering::Relaxed,
                );
                None
            } else {
                result
            }
        };
        drop(snapshot);
        Finished { stamp, id, output }
    }
}

pub(crate) struct Pool {
    high: Sender<Job>,
    low: Sender<Job>,
    pub(crate) finished: Receiver<Finished>,
    spent: Arc<AtomicU64>,
    revision_cancel: Flag,
}
impl Pool {
    pub(crate) fn new() -> Self {
        let (high, urgent) = unbounded::<Job>();
        let (low, background) = unbounded::<Job>();
        let (tx, finished) = unbounded();
        let spent = Arc::new(AtomicU64::new(0));
        for _ in 0..thread::available_parallelism()
            .map_or(2, usize::from)
            .clamp(2, 8)
        {
            let (urgent, background, tx, spent) = (
                urgent.clone(),
                background.clone(),
                tx.clone(),
                spent.clone(),
            );
            thread::spawn(move || {
                loop {
                    let job = select_biased! {recv(urgent)->v=>v,recv(background)->v=>v};
                    let Ok(job) = job else { break };
                    if tx.send(job.execute(&spent)).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            high,
            low,
            finished,
            spent,
            revision_cancel: Flag::default(),
        }
    }
    pub(crate) fn cancelled_micros(&self) -> u64 {
        self.spent.load(Ordering::Relaxed)
    }
    pub(crate) fn invalidate(&mut self) {
        self.revision_cancel.store(true, Ordering::Release);
        self.revision_cancel = Flag::default();
    }
    pub(crate) fn submit(
        &self,
        snapshot: AnalysisSnapshot,
        stamp: Stamp,
        id: Option<RequestId>,
        urgent: bool,
        work: impl FnOnce(&AnalysisSession<'_>) -> Output + std::panic::UnwindSafe + Send + 'static,
    ) -> Flag {
        let cancel = Flag::default();
        let queue = if urgent { &self.high } else { &self.low };
        let _ = queue.send(Job {
            snapshot,
            stamp,
            id,
            cancel: cancel.clone(),
            revision_cancel: self.revision_cancel.clone(),
            work: Box::new(work),
        });
        cancel
    }
}

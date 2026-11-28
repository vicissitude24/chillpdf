//! Runs the (single-threaded) PDFium engine on a dedicated thread.
//! Author: Jorge Maravilla

use crate::engine::Engine;
use anyhow::{anyhow, Result};
use std::sync::mpsc;

type Job = Box<dyn FnOnce(&mut Engine) + Send>;

#[derive(Clone)]
pub struct Worker {
    tx: mpsc::Sender<Job>,
}

impl Worker {
    pub fn start<F>(init: F) -> Result<Worker>
    where
        F: FnOnce() -> Result<Engine> + Send + 'static,
    {
        let (tx, rx) = mpsc::channel::<Job>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<()>>();
        std::thread::Builder::new()
            .name("chillpdf-engine".into())
            .stack_size(16 * 1024 * 1024)
            .spawn(move || {
                let mut engine = match init() {
                    Ok(e) => {
                        let _ = ready_tx.send(Ok(()));
                        e
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                };
                while let Ok(job) = rx.recv() {
                    // A panic inside PDFium glue must not take down the app.
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut engine)));
                    if r.is_err() {
                        eprintln!("chillpdf: engine job panicked");
                    }
                }
            })?;
        ready_rx.recv().map_err(|_| anyhow!("Engine thread failed to start"))??;
        Ok(Worker { tx })
    }

    /// Run `f` on the engine thread and wait for its result.
    pub fn run<R, F>(&self, f: F) -> Result<R>
    where
        R: Send + 'static,
        F: FnOnce(&mut Engine) -> R + Send + 'static,
    {
        let (rtx, rrx) = mpsc::channel();
        self.tx
            .send(Box::new(move |e: &mut Engine| {
                let _ = rtx.send(f(e));
            }))
            .map_err(|_| anyhow!("Engine stopped"))?;
        rrx.recv().map_err(|_| anyhow!("Engine job failed (internal error)"))
    }
}

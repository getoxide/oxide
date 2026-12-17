//! The Footer's one reading of the machine: the process table and the listening ports, read at
//! most every three seconds (ADR-0034) and shared by Memory and Local servers.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{AsyncApp, Context, Subscription, Task};
use oxide_core::{LocalServers, MemoryUsage};

use oxide_ui::bridge::CoreGlobal;
use oxide_ui::preferences::{FooterShown, footer_shown};

/// How long after one reading the next one starts.
const REFRESH: Duration = Duration::from_secs(3);

pub(super) struct MachineReading {
    pub(super) memory: Option<MemoryUsage>,
    pub(super) servers: Option<LocalServers>,
    /// How many lists need readings while the Footer is hidden, such as the Local servers dialog.
    holds: usize,
    /// Reads while it is needed; dropping it stops the reads.
    reading: Option<Task<()>>,
    _subscription: Subscription,
}

impl MachineReading {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        let mut reading = Self {
            memory: None,
            servers: None,
            holds: 0,
            reading: None,
            _subscription: cx.observe_global::<FooterShown>(|this, cx| this.sync(cx)),
        };
        reading.sync(cx);
        reading
    }

    /// Keeps reading while the Footer is hidden, until [`Self::release`].
    pub(super) fn hold(&mut self, cx: &mut Context<Self>) {
        self.holds += 1;
        self.sync(cx);
    }

    pub(super) fn release(&mut self, cx: &mut Context<Self>) {
        self.holds = self.holds.saturating_sub(1);
        self.sync(cx);
    }

    fn sync(&mut self, cx: &mut Context<Self>) {
        if !footer_shown(cx) && self.holds == 0 {
            self.reading = None;
            self.memory = None;
            self.servers = None;
            cx.notify();
        } else if self.reading.is_none() {
            self.reading = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                loop {
                    let core = cx.update(|cx| Arc::clone(&CoreGlobal::read(cx).core));
                    let read = cx
                        .background_executor()
                        .spawn(async move { core.footer_reading() })
                        .await;
                    let updated = this.update(cx, |this, cx| {
                        // A failed reading keeps the last one; the next may succeed.
                        let Ok((memory, servers)) = read else {
                            return;
                        };
                        let servers = servers.or_else(|| this.servers.take());
                        if this.memory.as_ref() != Some(&memory) || this.servers != servers {
                            this.memory = Some(memory);
                            this.servers = servers;
                            cx.notify();
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                    cx.background_executor().timer(REFRESH).await;
                }
            }));
        }
    }
}

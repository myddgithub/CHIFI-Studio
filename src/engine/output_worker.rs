//! Dedicated thread that owns the cpal `Stream` (`!Send`).
//! Opening a sticky DAC/ASIO device must never block the engine command loop.

use anyhow::Result;
use crossbeam_channel::{unbounded, Receiver, Sender};
use parking_lot::Mutex;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use super::output::{OutputDevice, SharedBuffer};

#[derive(Clone, Debug)]
pub struct OpenedInfo {
    pub sample_rate: u32,
    pub device_name: String,
    pub exclusive: bool,
    pub backend: String,
    pub fell_back: bool,
}

pub enum OutputRequest {
    Open {
        buffer: Arc<Mutex<SharedBuffer>>,
        /// Empty means the OS default render endpoint.
        preferred_name: Option<String>,
        /// macOS: ask the device for this rate (0 = leave the device default).
        /// Ignored on Windows, where shared mode stays at the mix rate.
        requested_rate: u32,
        /// macOS: try Core Audio hog mode. Ignored on Windows.
        hog: bool,
        reply: Sender<Result<OpenedInfo, String>>,
    },
    /// WASAPI exclusive PCM. The worker owns the session until the next close/open.
    OpenExclusive {
        buffer: Arc<Mutex<SharedBuffer>>,
        preferred_name: Option<String>,
        native_rate: u32,
        reply: Sender<Result<OpenedInfo, String>>,
    },
    Close {
        reply: Sender<()>,
    },
    Shutdown,
}

struct ExclusiveHold {
    #[cfg(windows)]
    inner: Option<super::wasapi::ExclusivePcmSession>,
}

impl ExclusiveHold {
    fn new() -> Self {
        Self {
            #[cfg(windows)]
            inner: None,
        }
    }

    fn stop(&mut self) {
        #[cfg(windows)]
        if let Some(session) = self.inner.take() {
            session.stop();
        }
    }
}

pub struct OutputWorker {
    tx: Sender<OutputRequest>,
    join: Option<thread::JoinHandle<()>>,
}

impl OutputWorker {
    pub fn start() -> Self {
        let (tx, rx) = unbounded();
        let join = thread::Builder::new()
            .name("hifi-output".into())
            .spawn(move || output_loop(rx))
            .ok();
        Self { tx, join }
    }

    pub fn close_timeout(&self, timeout: Duration) {
        let (c_tx, c_rx) = unbounded();
        if self.tx.send(OutputRequest::Close { reply: c_tx }).is_err() {
            return;
        }
        let _ = c_rx.recv_timeout(timeout);
    }

    pub fn open_timeout(
        &self,
        buffer: Arc<Mutex<SharedBuffer>>,
        preferred_name: Option<String>,
        timeout: Duration,
    ) -> Result<OpenedInfo, String> {
        self.open_timeout_ex(buffer, preferred_name, 0, false, timeout)
    }

    pub fn open_timeout_ex(
        &self,
        buffer: Arc<Mutex<SharedBuffer>>,
        preferred_name: Option<String>,
        requested_rate: u32,
        hog: bool,
        timeout: Duration,
    ) -> Result<OpenedInfo, String> {
        // Drop any previous stream first so the device is released.
        self.close_timeout(Duration::from_secs(2));

        let (r_tx, r_rx) = unbounded();
        if self
            .tx
            .send(OutputRequest::Open {
                buffer,
                preferred_name,
                requested_rate,
                hog,
                reply: r_tx,
            })
            .is_err()
        {
            return Err("output thread stopped".into());
        }
        match r_rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(_) => Err(format!(
                "打开音频设备超时（{}s）— 检查默认播放设备，或关闭占用声卡的程序",
                timeout.as_secs().max(1)
            )),
        }
    }

    pub fn open_exclusive_timeout(
        &self,
        buffer: Arc<Mutex<SharedBuffer>>,
        preferred_name: Option<String>,
        native_rate: u32,
        timeout: Duration,
    ) -> Result<OpenedInfo, String> {
        self.close_timeout(Duration::from_secs(2));
        let (r_tx, r_rx) = unbounded();
        if self
            .tx
            .send(OutputRequest::OpenExclusive {
                buffer,
                preferred_name,
                native_rate,
                reply: r_tx,
            })
            .is_err()
        {
            return Err("output thread stopped".into());
        }
        match r_rx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(_) => Err("WASAPI 独占打开超时".into()),
        }
    }

    pub fn shutdown(&mut self) {
        let _ = self.tx.send(OutputRequest::Shutdown);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn output_loop(rx: Receiver<OutputRequest>) {
    // Must keep OutputDevice alive — dropping it stops the cpal stream.
    let mut hold: Option<OutputDevice> = None;
    let mut exclusive = ExclusiveHold::new();
    // The device rate from before this worker changed it. Restored on
    // shutdown so quitting the player does not leave the DAC at the last
    // track's rate.
    #[cfg(target_os = "macos")]
    let mut mac_restore_rate: Option<(String, u32)> = None;
    while let Ok(req) = rx.recv() {
        match req {
            OutputRequest::Shutdown => {
                exclusive.stop();
                #[cfg(target_os = "macos")]
                let last = hold
                    .as_ref()
                    .map(|device| (device.device_name.clone(), device.sample_rate));
                hold = None;
                #[cfg(target_os = "macos")]
                if let (Some((name, original)), Some((opened_name, opened_rate))) =
                    (mac_restore_rate.take(), last)
                {
                    if name.eq_ignore_ascii_case(&opened_name) {
                        if let Some((_, now)) = super::output::current_mac_output(Some(&name)) {
                            if now == opened_rate && original != opened_rate {
                                if let Err(e) =
                                    super::coreaudio_hal::set_nominal_rate_for_name(&name, original)
                                {
                                    eprintln!("Core Audio rate restore failed ({e:#})");
                                }
                            }
                        }
                    }
                }
                break;
            }
            OutputRequest::Close { reply } => {
                exclusive.stop();
                hold = None;
                let _ = reply.send(());
            }
            OutputRequest::OpenExclusive {
                buffer,
                preferred_name,
                native_rate,
                reply,
            } => {
                exclusive.stop();
                hold = None;
                thread::sleep(Duration::from_millis(200));
                let result = open_exclusive_now(
                    buffer,
                    preferred_name.as_deref(),
                    native_rate,
                    &mut exclusive,
                );
                let _ = reply.send(result);
            }
            OutputRequest::Open {
                buffer,
                preferred_name,
                requested_rate,
                hog,
                reply,
            } => {
                #[cfg(target_os = "macos")]
                if mac_restore_rate.is_none() {
                    if let Some((name, rate)) =
                        super::output::current_mac_output(preferred_name.as_deref())
                    {
                        if rate > 0 {
                            mac_restore_rate = Some((name, rate));
                        }
                    }
                }
                exclusive.stop();
                hold = None;
                // Settle after close — some WASAPI/USB stacks need it before
                // a new stream may start on the same device.
                thread::sleep(Duration::from_millis(200));
                let opened = {
                    #[cfg(target_os = "macos")]
                    {
                        OutputDevice::start_macos(
                            buffer,
                            preferred_name.as_deref(),
                            requested_rate,
                            hog,
                        )
                    }
                    #[cfg(not(target_os = "macos"))]
                    {
                        let _ = (requested_rate, hog);
                        OutputDevice::start_shared(buffer, preferred_name.as_deref())
                    }
                };
                let result = match opened {
                    Ok(o) => {
                        let info = OpenedInfo {
                            sample_rate: o.sample_rate,
                            device_name: o.device_name.clone(),
                            exclusive: o.exclusive,
                            backend: o.backend.clone(),
                            fell_back: o.fell_back,
                        };
                        hold = Some(o);
                        Ok(info)
                    }
                    Err(e) => Err(format!("{e:#}")),
                };
                let _ = reply.send(result);
            }
        }
    }
    // Explicit keep-alive until shutdown/close (silence unused warnings without dropping early).
    exclusive.stop();
    drop(hold);
}

fn open_exclusive_now(
    buffer: Arc<Mutex<SharedBuffer>>,
    preferred: Option<&str>,
    native_rate: u32,
    hold: &mut ExclusiveHold,
) -> Result<OpenedInfo, String> {
    #[cfg(not(windows))]
    {
        let _ = (buffer, preferred, native_rate, hold);
        return Err("exclusive pcm is windows only".into());
    }
    #[cfg(windows)]
    {
        match super::wasapi::start_exclusive_pcm(buffer, preferred, native_rate) {
            Ok(session) => {
                let info = OpenedInfo {
                    sample_rate: session.sample_rate,
                    device_name: session.device_name.clone(),
                    exclusive: true,
                    backend: format!("WASAPI Exclusive {}", session.layout_label),
                    fell_back: session.fell_back,
                };
                hold.inner = Some(session);
                Ok(info)
            }
            Err(e) => Err(format!("{e:#}")),
        }
    }
}

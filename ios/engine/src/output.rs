//! Audio output. On iOS the RemoteIO unit has to be initialized on the main
//! thread; opening it from a worker deadlocks inside AudioUnitInitialize.

use crate::player::Shared;
use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use std::sync::Arc;

#[cfg(not(target_os = "ios"))]
use std::sync::mpsc::{self, Receiver, Sender};
#[cfg(not(target_os = "ios"))]
use std::thread::{self, JoinHandle};

pub struct Output {
    rate: u32,
    #[cfg(not(target_os = "ios"))]
    tx: Sender<Command>,
    #[cfg(not(target_os = "ios"))]
    thread: Option<JoinHandle<()>>,
}

#[cfg(not(target_os = "ios"))]
enum Command {
    Open {
        preferred_rate: u32,
        shared: Arc<Shared>,
        reply: Sender<Result<u32, String>>,
    },
    Close,
}

#[cfg(target_os = "ios")]
mod ios_main {
    use super::*;
    use std::ffi::c_void;
    use std::sync::mpsc;

    extern "C" {
        fn pthread_main_np() -> i32;
        static _dispatch_main_q: c_void;
        fn dispatch_sync_f(
            queue: *const c_void,
            context: *mut c_void,
            work: extern "C" fn(*mut c_void),
        );
    }

    static mut STREAM: Option<cpal::Stream> = None;

    struct OpenJob {
        preferred_rate: u32,
        shared: Arc<Shared>,
        reply: mpsc::Sender<Result<u32, String>>,
    }

    pub fn open_on_main(preferred_rate: u32, shared: Arc<Shared>) -> Result<u32> {
        // RemoteIO initialize deadlocks when the main thread is blocked inside
        // the call. Open it on the engine queue while the main run loop stays free.
        let _ = unsafe { pthread_main_np() };
        open_here(preferred_rate, shared)
    }

    extern "C" fn run_open(context: *mut c_void) {
        let job = unsafe { Box::from_raw(context as *mut OpenJob) };
        let result = open_here(job.preferred_rate, job.shared).map_err(|e| format!("{e:#}"));
        let _ = job.reply.send(result);
    }

    fn open_here(preferred_rate: u32, shared: Arc<Shared>) -> Result<u32> {
        unsafe {
            STREAM = None;
        }
        let (stream, rate) = open_stream(preferred_rate, shared)?;
        unsafe {
            STREAM = Some(stream);
        }
        Ok(rate)
    }
}

impl Output {
    pub fn new() -> Self {
        #[cfg(not(target_os = "ios"))]
        {
            let (tx, rx) = mpsc::channel();
            let thread = thread::spawn(move || run(rx));
            Self {
                rate: 0,
                tx,
                thread: Some(thread),
            }
        }
        #[cfg(target_os = "ios")]
        {
            Self { rate: 0 }
        }
    }

    pub fn open(&mut self, preferred_rate: u32, shared: Arc<Shared>) -> Result<u32> {
        #[cfg(not(target_os = "ios"))]
        {
            let (reply, rx) = mpsc::channel();
            self.tx
                .send(Command::Open {
                    preferred_rate,
                    shared,
                    reply,
                })
                .map_err(|_| anyhow!("输出线程已退出"))?;
            let rate = rx
                .recv()
                .map_err(|_| anyhow!("输出线程没有回应"))?
                .map_err(|e| anyhow!(e))?;
            self.rate = rate;
            Ok(rate)
        }
        #[cfg(target_os = "ios")]
        {
            let rate = ios_main::open_on_main(preferred_rate, shared)?;
            self.rate = rate;
            Ok(rate)
        }
    }
}

#[cfg(not(target_os = "ios"))]
impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Close);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(not(target_os = "ios"))]
fn run(rx: Receiver<Command>) {
    let mut stream: Option<cpal::Stream> = None;
    while let Ok(command) = rx.recv() {
        match command {
            Command::Open {
                preferred_rate,
                shared,
                reply,
            } => {
                stream = None;
                match open_stream(preferred_rate, shared) {
                    Ok((opened, rate)) => {
                        stream = Some(opened);
                        let _ = reply.send(Ok(rate));
                    }
                    Err(error) => {
                        let _ = reply.send(Err(format!("{error:#}")));
                    }
                }
            }
            Command::Close => break,
        }
    }
    drop(stream);
}

fn open_stream(preferred_rate: u32, shared: Arc<Shared>) -> Result<(cpal::Stream, u32)> {
    let host = cpal::default_host();
    let device = host
        .default_output_device()
        .ok_or_else(|| anyhow!("没有输出设备"))?;
    let default = device.default_output_config().context("output config")?;
    let mut config: StreamConfig = default.clone().into();
    if preferred_rate > 0 {
        config.sample_rate = preferred_rate;
    }
    config.channels = 2;
    match build(&device, config, default.sample_format(), Arc::clone(&shared)) {
        Ok(stream) => {
            stream.play().context("start output")?;
            Ok((stream, config.sample_rate))
        }
        Err(_) => {
            let fallback: StreamConfig = default.clone().into();
            let stream = build(&device, fallback, default.sample_format(), shared)?;
            stream.play().context("start output")?;
            Ok((stream, fallback.sample_rate))
        }
    }
}

fn build(
    device: &cpal::Device,
    config: StreamConfig,
    format: SampleFormat,
    shared: Arc<Shared>,
) -> Result<cpal::Stream> {
    let err_fn = |err: cpal::Error| eprintln!("audio: {err}");
    let channels = config.channels;
    match format {
        SampleFormat::F32 => device
            .build_output_stream(
                config,
                move |data: &mut [f32], _| write_f32(data, channels, &shared),
                err_fn,
                None,
            )
            .context("open f32 output"),
        SampleFormat::I16 => device
            .build_output_stream(
                config,
                move |data: &mut [i16], _| {
                    let mut tmp = vec![0.0f32; data.len()];
                    write_f32(&mut tmp, channels, &shared);
                    for (dst, src) in data.iter_mut().zip(tmp) {
                        *dst = (src.clamp(-1.0, 1.0) * 32767.0) as i16;
                    }
                },
                err_fn,
                None,
            )
            .context("open i16 output"),
        other => Err(anyhow!("不支持的输出格式 {other:?}")),
    }
}

fn write_f32(data: &mut [f32], channels: u16, shared: &Shared) {
    if channels <= 1 {
        let mut stereo = vec![0.0f32; data.len() * 2];
        crate::player::fill(&mut stereo, shared);
        for (i, sample) in data.iter_mut().enumerate() {
            *sample = stereo[i * 2];
        }
        return;
    }
    if channels == 2 {
        crate::player::fill(data, shared);
        return;
    }
    let frames = data.len() / channels as usize;
    let mut stereo = vec![0.0f32; frames * 2];
    crate::player::fill(&mut stereo, shared);
    for frame in 0..frames {
        let base = frame * channels as usize;
        data[base] = stereo[frame * 2];
        data[base + 1] = stereo[frame * 2 + 1];
        for ch in 2..channels as usize {
            data[base + ch] = 0.0;
        }
    }
}

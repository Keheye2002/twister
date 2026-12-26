use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use tracing::{debug, info, warn};
use windows::core::{GUID, PWSTR};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
    MMDeviceEnumerator, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_LOOPBACK, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
const TARGET_SAMPLE_RATE: u32 = 48_000;
const TARGET_CHANNELS: usize = 2;
const TARGET_BYTES_PER_FRAME: usize = TARGET_CHANNELS * std::mem::size_of::<f32>();
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_millis(500);
const WAVE_FORMAT_IEEE_FLOAT_TAG: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE_TAG: u16 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

struct ComGuard;
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

struct MixFormatGuard(*mut WAVEFORMATEX);
impl Drop for MixFormatGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 as *const std::ffi::c_void));
            }
        }
    }
}

struct PwstrGuard(PWSTR);
impl Drop for PwstrGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 .0 as *const std::ffi::c_void));
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SampleKind {
    F32,
    I16,
    I24,
    I32,
}

impl SampleKind {
    fn label(self) -> &'static str {
        match self {
            SampleKind::F32 => "f32le",
            SampleKind::I16 => "s16le",
            SampleKind::I24 => "s24le",
            SampleKind::I32 => "s32le",
        }
    }
}

#[derive(Debug, Clone)]
struct WasapiFormat {
    sample_kind: SampleKind,
    sample_rate: u32,
    channels: usize,
    block_align: usize,
}

impl WasapiFormat {
    fn is_native_48k_stereo_f32(&self) -> bool {
        self.sample_kind == SampleKind::F32
            && self.sample_rate == TARGET_SAMPLE_RATE
            && self.channels == TARGET_CHANNELS
            && self.block_align == TARGET_BYTES_PER_FRAME
    }
}

/// Stateful linear stereo resampler so switching between 44.1kHz / 48kHz / 96kHz / 192kHz
/// output devices keeps one continuous 48kHz stereo stream without restarting FFmpeg or RTP SSRC/seq.
struct StereoResampler {
    src_rate: u32,
    frac_pos: f64,
    prev_frame: [f32; 2],
    has_prev: bool,
}

impl StereoResampler {
    fn new(src_rate: u32) -> Self {
        Self {
            src_rate: src_rate.max(1),
            frac_pos: 0.0,
            prev_frame: [0.0, 0.0],
            has_prev: false,
        }
    }

    fn process(&mut self, input: &[[f32; 2]], out_bytes: &mut Vec<u8>) {
        if input.is_empty() {
            return;
        }
        if self.src_rate == TARGET_SAMPLE_RATE {
            out_bytes.reserve(input.len() * TARGET_BYTES_PER_FRAME);
            for &[l, r] in input {
                out_bytes.extend_from_slice(&l.to_le_bytes());
                out_bytes.extend_from_slice(&r.to_le_bytes());
            }
            self.prev_frame = *input.last().unwrap();
            self.has_prev = true;
            return;
        }

        let step = (self.src_rate as f64) / (TARGET_SAMPLE_RATE as f64);
        let len = input.len() as f64;
        if !self.has_prev {
            self.prev_frame = input[0];
            self.has_prev = true;
        }

        while self.frac_pos < len {
            let (s0, s1, t) = if self.frac_pos < 0.0 {
                (self.prev_frame, input[0], (self.frac_pos + 1.0) as f32)
            } else {
                let idx = self.frac_pos as usize;
                let t = (self.frac_pos - idx as f64) as f32;
                let a = input[idx];
                let b = if idx + 1 < input.len() {
                    input[idx + 1]
                } else {
                    a
                };
                (a, b, t)
            };
            let l = s0[0] + (s1[0] - s0[0]) * t;
            let r = s0[1] + (s1[1] - s0[1]) * t;
            out_bytes.extend_from_slice(&l.to_le_bytes());
            out_bytes.extend_from_slice(&r.to_le_bytes());
            self.frac_pos += step;
        }

        self.frac_pos -= len;
        self.prev_frame = *input.last().unwrap();
    }
}

fn decode_sample(bytes: &[u8], kind: SampleKind) -> f32 {
    match kind {
        SampleKind::F32 => {
            if bytes.len() < 4 {
                return 0.0;
            }
            f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]).clamp(-1.0, 1.0)
        }
        SampleKind::I16 => {
            if bytes.len() < 2 {
                return 0.0;
            }
            (i16::from_le_bytes([bytes[0], bytes[1]]) as f32) / 32768.0
        }
        SampleKind::I24 => {
            if bytes.len() < 3 {
                return 0.0;
            }
            let sign_ext = if (bytes[2] & 0x80) != 0 { 0xFF } else { 0x00 };
            let v = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], sign_ext]);
            (v as f32) / 8_388_608.0
        }
        SampleKind::I32 => {
            if bytes.len() < 4 {
                return 0.0;
            }
            (i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f32) / 2_147_483_648.0
        }
    }
}

fn downmix_pcm_to_stereo_f32(raw: &[u8], fmt: &WasapiFormat, out_stereo: &mut Vec<[f32; 2]>) {
    out_stereo.clear();
    if fmt.block_align == 0 || fmt.channels == 0 {
        return;
    }
    let sample_bytes = fmt.block_align / fmt.channels;
    if sample_bytes == 0 {
        return;
    }
    let num_frames = raw.len() / fmt.block_align;
    out_stereo.reserve(num_frames);

    for frame_idx in 0..num_frames {
        let base = frame_idx * fmt.block_align;
        let ch0 = decode_sample(&raw[base..base + sample_bytes], fmt.sample_kind);
        let (mut l, mut r) = if fmt.channels == 1 {
            (ch0, ch0)
        } else {
            let ch1 = decode_sample(
                &raw[base + sample_bytes..base + 2 * sample_bytes],
                fmt.sample_kind,
            );
            (ch0, ch1)
        };

        // Fold surround channels (center + rear) cleanly into stereo when active device is 5.1/7.1
        if fmt.channels >= 6 {
            let center = decode_sample(
                &raw[base + 2 * sample_bytes..base + 3 * sample_bytes],
                fmt.sample_kind,
            );
            let rl = decode_sample(
                &raw[base + 4 * sample_bytes..base + 5 * sample_bytes],
                fmt.sample_kind,
            );
            let rr = decode_sample(
                &raw[base + 5 * sample_bytes..base + 6 * sample_bytes],
                fmt.sample_kind,
            );
            l = (l + 0.707 * center + 0.5 * rl).clamp(-1.0, 1.0);
            r = (r + 0.707 * center + 0.5 * rr).clamp(-1.0, 1.0);
        }

        out_stereo.push([l, r]);
    }
}

struct ActiveEndpoint {
    device_id: String,
    audio_client: IAudioClient,
    capture_client: IAudioCaptureClient,
    fmt: WasapiFormat,
    resampler: StereoResampler,
}

impl Drop for ActiveEndpoint {
    fn drop(&mut self) {
        unsafe {
            let _ = self.audio_client.Stop();
        }
    }
}

/// Captures Windows system playback audio via native WASAPI Loopback (no virtual sound card needed),
/// automatically following default output device changes (speakers <-> headphones <-> Bluetooth),
/// and encodes low-latency Opus RTP directly to the local Twister SFU audio UDP port.
pub struct WindowsSystemAudioCapture {
    stop_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    summary: String,
}

impl WindowsSystemAudioCapture {
    pub fn start(ffmpeg_bin: &Path, audio_rtp_port: u16) -> Result<Self> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let ffmpeg_path = ffmpeg_bin.to_path_buf();

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<String>>();

        let handle = std::thread::Builder::new()
            .name("twister-wasapi-loopback".to_string())
            .spawn(move || {
                run_wasapi_loopback_thread(ffmpeg_path, audio_rtp_port, stop_bg, ready_tx);
            })
            .context("failed to spawn Windows WASAPI loopback thread")?;

        match ready_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(summary)) => {
                info!(format = %summary, audio_rtp_port, "Windows WASAPI loopback audio active");
                Ok(Self {
                    stop_flag,
                    handle: Some(handle),
                    summary,
                })
            }
            Ok(Err(err)) => {
                stop_flag.store(true, Ordering::Relaxed);
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Relaxed);
                Err(anyhow!("Windows WASAPI 系统音频内录初始化超时"))
            }
        }
    }

    pub fn summary(&self) -> &str {
        &self.summary
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for WindowsSystemAudioCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

fn detect_pcm_format(mix_ptr: *const WAVEFORMATEX) -> Result<WasapiFormat> {
    unsafe {
        let fmt = *mix_ptr;
        let sample_rate = fmt.nSamplesPerSec;
        let channels = fmt.nChannels as usize;
        let bits = fmt.wBitsPerSample;
        let block_align = fmt.nBlockAlign as usize;
        let tag = fmt.wFormatTag;

        if sample_rate == 0 || channels == 0 || block_align == 0 {
            return Err(anyhow!(
                "invalid WASAPI mix format (rate={}, ch={}, align={})",
                sample_rate,
                channels,
                block_align
            ));
        }

        let is_float = if tag == WAVE_FORMAT_IEEE_FLOAT_TAG {
            true
        } else if tag == WAVE_FORMAT_EXTENSIBLE_TAG {
            let ext = &*(mix_ptr as *const WAVEFORMATEXTENSIBLE);
            let sub = std::ptr::addr_of!(ext.SubFormat).read_unaligned();
            sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            false
        };

        let sample_kind = if is_float && bits == 32 {
            SampleKind::F32
        } else if bits == 16 {
            SampleKind::I16
        } else if bits == 24 {
            SampleKind::I24
        } else if bits == 32 {
            SampleKind::I32
        } else {
            return Err(anyhow!(
                "unsupported WASAPI sample format (tag={}, bits={})",
                tag,
                bits
            ));
        };

        Ok(WasapiFormat {
            sample_kind,
            sample_rate,
            channels,
            block_align,
        })
    }
}

fn spawn_audio_ffmpeg(ffmpeg_bin: &Path, audio_rtp_port: u16) -> Result<Child> {
    let mut cmd = Command::new(ffmpeg_bin);
    cmd.creation_flags(CREATE_NO_WINDOW | ABOVE_NORMAL_PRIORITY_CLASS)
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "f32le",
            "-ar",
            &TARGET_SAMPLE_RATE.to_string(),
            "-ac",
            &TARGET_CHANNELS.to_string(),
            "-i",
            "pipe:0",
            "-c:a",
            "libopus",
            "-b:a",
            "128k",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-frame_duration",
            "20",
            "-application",
            "lowdelay",
            "-payload_type",
            "111",
            "-ssrc",
            "22222222",
            "-f",
            "rtp",
            &format!("rtp://127.0.0.1:{}", audio_rtp_port),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    cmd.spawn()
        .context("failed to spawn FFmpeg audio Opus encoder for WASAPI loopback")
}

unsafe fn device_id_string(device: &IMMDevice) -> Result<String> {
    let pwstr = device
        .GetId()
        .context("failed to read Windows audio endpoint ID")?;
    let _guard = PwstrGuard(pwstr);
    pwstr
        .to_string()
        .context("failed to decode Windows audio endpoint ID")
}

unsafe fn current_default_device_id(enumerator: &IMMDeviceEnumerator) -> Option<String> {
    let dev = enumerator.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
    device_id_string(&dev).ok()
}

unsafe fn open_default_wasapi_endpoint(enumerator: &IMMDeviceEnumerator) -> Result<ActiveEndpoint> {
    let device = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)
        .context("未找到 Windows 默认音频输出设备（无法开启系统声音内录）")?;
    let device_id = device_id_string(&device)?;

    let audio_client: IAudioClient = device
        .Activate(CLSCTX_ALL, None)
        .context("failed to activate Windows IAudioClient")?;

    let mix_ptr = audio_client
        .GetMixFormat()
        .context("failed to query Windows WASAPI mix format")?;
    let _mix_guard = MixFormatGuard(mix_ptr);
    let fmt = detect_pcm_format(mix_ptr)?;

    // 50 ms shared-mode loopback buffer (500,000 * 100ns)
    audio_client
        .Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK,
            500_000,
            0,
            mix_ptr,
            None,
        )
        .context("failed to initialize Windows WASAPI loopback client")?;

    let capture_client: IAudioCaptureClient = audio_client
        .GetService()
        .context("failed to acquire Windows IAudioCaptureClient")?;

    audio_client
        .Start()
        .context("failed to start Windows WASAPI loopback stream")?;

    let resampler = StereoResampler::new(fmt.sample_rate);
    Ok(ActiveEndpoint {
        device_id,
        audio_client,
        capture_client,
        fmt,
        resampler,
    })
}

fn run_wasapi_loopback_thread(
    ffmpeg_bin: PathBuf,
    audio_rtp_port: u16,
    stop_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::Sender<Result<String>>,
) {
    let init_res: Result<(ComGuard, IMMDeviceEnumerator, ActiveEndpoint)> = unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .context("CoInitializeEx failed for WASAPI loopback")
            .and_then(|_| {
                let com_guard = ComGuard;
                let enumerator: IMMDeviceEnumerator =
                    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                        .context("failed to create Windows IMMDeviceEnumerator")?;
                let endpoint = open_default_wasapi_endpoint(&enumerator)?;
                Ok((com_guard, enumerator, endpoint))
            })
    };

    let (_com_guard, enumerator, initial_endpoint) = match init_res {
        Ok(tuple) => tuple,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let mut child = match spawn_audio_ffmpeg(&ffmpeg_bin, audio_rtp_port) {
        Ok(c) => c,
        Err(err) => {
            drop(initial_endpoint);
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    let Some(mut stdin) = child.stdin.take() else {
        drop(initial_endpoint);
        let _ = child.kill();
        let _ = child.wait();
        let _ = ready_tx.send(Err(anyhow!("missing stdin pipe for audio FFmpeg")));
        return;
    };

    let summary = format!(
        "WASAPI Loopback ({} Hz, {} ch, {}, auto-follow) -> Opus 128k RTP",
        initial_endpoint.fmt.sample_rate,
        initial_endpoint.fmt.channels,
        initial_endpoint.fmt.sample_kind.label()
    );
    let _ = ready_tx.send(Ok(summary));

    // Fixed 20 ms silence chunk in 48kHz stereo f32le (960 frames * 8 bytes = 7680 bytes)
    let silence_20ms = vec![0u8; ((TARGET_SAMPLE_RATE as usize) / 50) * TARGET_BYTES_PER_FRAME];
    let mut stereo_scratch: Vec<[f32; 2]> = Vec::with_capacity(2048);
    let mut pcm_out_scratch: Vec<u8> = Vec::with_capacity(16384);
    let mut zero_scratch: Vec<u8> = Vec::new();

    let mut active: Option<ActiveEndpoint> = Some(initial_endpoint);
    let mut last_feed = Instant::now();
    let mut last_device_check = Instant::now();

    while !stop_flag.load(Ordering::Relaxed) {
        // Periodically check whether Windows default output device changed (or retry after disconnect)
        if active.is_none() || last_device_check.elapsed() >= DEVICE_CHECK_INTERVAL {
            last_device_check = Instant::now();
            let current_default = unsafe { current_default_device_id(&enumerator) };
            let needs_rebind = match (&active, &current_default) {
                (None, Some(_)) => true,
                (Some(ep), Some(cur_id)) => ep.device_id != *cur_id,
                _ => false,
            };

            if needs_rebind {
                let prev_id = active.as_ref().map(|e| e.device_id.clone());
                active = None;
                match unsafe { open_default_wasapi_endpoint(&enumerator) } {
                    Ok(new_ep) => {
                        info!(
                            prev_device = ?prev_id,
                            new_device = %new_ep.device_id,
                            rate = new_ep.fmt.sample_rate,
                            channels = new_ep.fmt.channels,
                            kind = new_ep.fmt.sample_kind.label(),
                            "Windows default audio output changed; seamlessly hot-switched WASAPI loopback"
                        );
                        active = Some(new_ep);
                    }
                    Err(err) => {
                        debug!(error = %err, "waiting to rebind Windows WASAPI default audio endpoint");
                    }
                }
            }
        }

        let mut wrote_any = false;
        let mut device_invalidated = false;

        if let Some(ep) = active.as_mut() {
            loop {
                let next_packets = match unsafe { ep.capture_client.GetNextPacketSize() } {
                    Ok(n) => n,
                    Err(err) => {
                        warn!(error = %err, "WASAPI endpoint invalidated; will rebind to active default output");
                        device_invalidated = true;
                        break;
                    }
                };
                if next_packets == 0 {
                    break;
                }

                let mut data_ptr: *mut u8 = std::ptr::null_mut();
                let mut num_frames: u32 = 0;
                let mut flags: u32 = 0;

                let get_res = unsafe {
                    ep.capture_client.GetBuffer(
                        &mut data_ptr,
                        &mut num_frames,
                        &mut flags,
                        None,
                        None,
                    )
                };
                if let Err(err) = get_res {
                    warn!(error = %err, "WASAPI GetBuffer failed; will rebind to active default output");
                    device_invalidated = true;
                    break;
                }

                let byte_len = (num_frames as usize) * ep.fmt.block_align;
                let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0;

                let write_res = if num_frames == 0 || byte_len == 0 {
                    Ok(())
                } else if is_silent || data_ptr.is_null() {
                    let target_frames = ((num_frames as u64 * TARGET_SAMPLE_RATE as u64)
                        / (ep.fmt.sample_rate.max(1) as u64))
                        .max(1) as usize;
                    let silent_bytes = target_frames * TARGET_BYTES_PER_FRAME;
                    if zero_scratch.len() < silent_bytes {
                        zero_scratch.resize(silent_bytes, 0);
                    }
                    stdin.write_all(&zero_scratch[..silent_bytes])
                } else if ep.fmt.is_native_48k_stereo_f32() {
                    let slice = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                    stdin.write_all(slice)
                } else {
                    let slice = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                    downmix_pcm_to_stereo_f32(slice, &ep.fmt, &mut stereo_scratch);
                    pcm_out_scratch.clear();
                    ep.resampler.process(&stereo_scratch, &mut pcm_out_scratch);
                    if pcm_out_scratch.is_empty() {
                        Ok(())
                    } else {
                        stdin.write_all(&pcm_out_scratch)
                    }
                };

                let _ = unsafe { ep.capture_client.ReleaseBuffer(num_frames) };

                if let Err(err) = write_res {
                    debug!(error = %err, "WASAPI audio FFmpeg pipe closed");
                    stop_flag.store(true, Ordering::Relaxed);
                    break;
                }

                if byte_len > 0 {
                    wrote_any = true;
                }
            }
        }

        if device_invalidated {
            active = None;
            // Force immediate rebind check on next iteration
            last_device_check = Instant::now() - DEVICE_CHECK_INTERVAL;
        }

        if stop_flag.load(Ordering::Relaxed) {
            break;
        }

        if wrote_any {
            last_feed = Instant::now();
        } else if last_feed.elapsed() >= Duration::from_millis(20) {
            if stdin.write_all(&silence_20ms).is_err() {
                break;
            }
            last_feed += Duration::from_millis(20);
            if last_feed.elapsed() > Duration::from_millis(100) {
                last_feed = Instant::now();
            }
        }

        std::thread::sleep(Duration::from_millis(8));
    }

    drop(active);
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    debug!("Windows WASAPI loopback audio thread stopped");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downmixes_mono_i16_and_resamples_44100_to_48000() {
        let fmt = WasapiFormat {
            sample_kind: SampleKind::I16,
            sample_rate: 44_100,
            channels: 1,
            block_align: 2,
        };
        let mut raw = Vec::new();
        for _ in 0..441 {
            raw.extend_from_slice(&16384i16.to_le_bytes());
        }
        let mut stereo = Vec::new();
        downmix_pcm_to_stereo_f32(&raw, &fmt, &mut stereo);
        assert_eq!(stereo.len(), 441);
        assert!((stereo[0][0] - 0.5).abs() < 1e-3);
        assert!((stereo[0][1] - 0.5).abs() < 1e-3);

        let mut resampler = StereoResampler::new(44_100);
        let mut out = Vec::new();
        resampler.process(&stereo, &mut out);
        let out_frames = out.len() / TARGET_BYTES_PER_FRAME;
        assert!((478..=482).contains(&out_frames), "got {} frames", out_frames);
    }

    #[test]
    fn resampler_preserves_continuity_from_96000_to_48000() {
        let mut resampler = StereoResampler::new(96_000);
        let chunk = vec![[0.25f32, -0.25f32]; 960];
        let mut out = Vec::new();
        resampler.process(&chunk, &mut out);
        assert_eq!(out.len() / TARGET_BYTES_PER_FRAME, 480);
    }
}

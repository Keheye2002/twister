use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result};
use chrono::Local;
use tracing::{info, warn};
use twister_protocol::RecordingStatus;
use webrtc::rtp::packet::Packet as RtpPacket;

/// Pure-Rust zero-copy Matroska (`.mkv`) recorder for H.264 + Opus RTP streams.
/// Writes crash-safe unknown-size EBML Segment & Clusters with zero transcoding CPU overhead.
pub struct MkvRecorder {
    file_path: PathBuf,
    writer: BufWriter<File>,
    started_at: Instant,
    header_written: bool,
    bytes_written: u64,
    video_frames: u64,
    audio_frames: u64,
    cluster_start_ms: Option<u64>,
    depacketizer: RtpH264Depacketizer,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl MkvRecorder {
    pub fn start(output_path: PathBuf) -> Result<Self> {
        if let Some(parent) = output_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create recording dir {:?}", parent))?;
        }
        let file = File::create(&output_path)
            .with_context(|| format!("failed to create recording file {:?}", output_path))?;

        info!(path = %output_path.display(), "zero-copy MKV recording started");
        Ok(Self {
            file_path: output_path,
            writer: BufWriter::with_capacity(256 * 1024, file),
            started_at: Instant::now(),
            header_written: false,
            bytes_written: 0,
            video_frames: 0,
            audio_frames: 0,
            cluster_start_ms: None,
            depacketizer: RtpH264Depacketizer::new(),
            sps: None,
            pps: None,
        })
    }

    /// Generate a default timestamped `.mkv` recording path inside the user's Movies/Videos folder.
    pub fn default_output_path() -> PathBuf {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);

        #[cfg(target_os = "macos")]
        let base = home.join("Movies").join("Twister");
        #[cfg(not(target_os = "macos"))]
        let base = home.join("Videos").join("Twister");

        let ts = Local::now().format("%Y%m%d-%H%M%S");
        base.join(format!("twister-{}.mkv", ts))
    }

    pub fn push_video_rtp(&mut self, pkt: &RtpPacket) {
        if let Some(nals) = self.depacketizer.push_packet(pkt) {
            self.write_video_access_unit(nals);
        }
    }

    pub fn push_audio_rtp(&mut self, pkt: &RtpPacket) {
        if !self.header_written || pkt.payload.is_empty() {
            return;
        }
        let now_ms = self.started_at.elapsed().as_millis() as u64;
        if let Err(err) = self.write_simple_block(2, now_ms, true, &pkt.payload) {
            warn!(error = %err, "MKV audio write error");
        } else {
            self.audio_frames += 1;
        }
    }

    fn write_video_access_unit(&mut self, nals: Vec<Vec<u8>>) {
        let mut is_keyframe = false;
        let mut avcc_payload = Vec::new();

        for nal in nals {
            if nal.is_empty() {
                continue;
            }
            let nal_type = nal[0] & 0x1F;
            match nal_type {
                7 => self.sps = Some(nal.clone()),
                8 => self.pps = Some(nal.clone()),
                5 => is_keyframe = true,
                _ => {}
            }
            // Skip AUD (9) and filler (12)
            if nal_type == 9 || nal_type == 12 {
                continue;
            }
            let len = nal.len() as u32;
            avcc_payload.extend_from_slice(&len.to_be_bytes());
            avcc_payload.extend_from_slice(&nal);
        }

        if avcc_payload.is_empty() {
            return;
        }

        // Wait for first keyframe + SPS + PPS so MKV CodecPrivate is valid from frame 0
        if !self.header_written {
            if !is_keyframe {
                return;
            }
            let (Some(sps), Some(pps)) = (self.sps.clone(), self.pps.clone()) else {
                return;
            };
            if let Err(err) = self.write_mkv_headers(&sps, &pps) {
                warn!(error = %err, "failed to write MKV headers");
                return;
            }
            self.header_written = true;
            self.started_at = Instant::now();
        }

        let now_ms = self.started_at.elapsed().as_millis() as u64;
        if let Err(err) = self.write_simple_block(1, now_ms, is_keyframe, &avcc_payload) {
            warn!(error = %err, "MKV video write error");
        } else {
            self.video_frames += 1;
        }
    }

    fn write_mkv_headers(&mut self, sps: &[u8], pps: &[u8]) -> Result<()> {
        let mut out = Vec::with_capacity(512);

        // 1. EBML Header (0x1A45DFA3)
        let mut ebml = Vec::new();
        write_ebml_uint(&mut ebml, 0x4286, 1); // EBMLVersion
        write_ebml_uint(&mut ebml, 0x42F7, 1); // EBMLReadVersion
        write_ebml_uint(&mut ebml, 0x42F2, 4); // EBMLMaxIDLength
        write_ebml_uint(&mut ebml, 0x42F3, 8); // EBMLMaxSizeLength
        write_ebml_bytes(&mut ebml, 0x4282, b"matroska"); // DocType
        write_ebml_uint(&mut ebml, 0x4287, 4); // DocTypeVersion
        write_ebml_uint(&mut ebml, 0x4285, 2); // DocTypeReadVersion
        write_ebml_element(&mut out, 0x1A45DFA3, &ebml);

        // 2. Segment (0x18538067) with unknown size (crash-safe streaming MKV)
        write_ebml_id(&mut out, 0x18538067);
        out.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);

        // 3. Info (0x1549A966)
        let mut info_buf = Vec::new();
        write_ebml_uint(&mut info_buf, 0x2AD7B1, 1_000_000); // TimestampScale = 1ms
        write_ebml_bytes(&mut info_buf, 0x4D80, b"twister-core"); // MuxingApp
        write_ebml_bytes(&mut info_buf, 0x5741, b"Twister LAN Live"); // WritingApp
        write_ebml_element(&mut out, 0x1549A966, &info_buf);

        // 4. Tracks (0x1654AE6B)
        let mut tracks = Vec::new();

        // Track 1: Video (H.264 AVCC)
        let avcc = build_avcc_config(sps, pps);
        let mut v_track = Vec::new();
        write_ebml_uint(&mut v_track, 0xD7, 1); // TrackNumber
        write_ebml_uint(&mut v_track, 0x73C5, 1); // TrackUID
        write_ebml_uint(&mut v_track, 0x83, 1); // TrackType = video
        write_ebml_bytes(&mut v_track, 0x86, b"V_MPEG4/ISO/AVC"); // CodecID
        write_ebml_bytes(&mut v_track, 0x63A2, &avcc); // CodecPrivate
        write_ebml_element(&mut tracks, 0xAE, &v_track);

        // Track 2: Audio (Opus 48kHz Stereo)
        let opus_head = build_opus_head();
        let mut a_track = Vec::new();
        write_ebml_uint(&mut a_track, 0xD7, 2); // TrackNumber
        write_ebml_uint(&mut a_track, 0x73C5, 2); // TrackUID
        write_ebml_uint(&mut a_track, 0x83, 2); // TrackType = audio
        write_ebml_bytes(&mut a_track, 0x86, b"A_OPUS"); // CodecID
        write_ebml_bytes(&mut a_track, 0x63A2, &opus_head); // CodecPrivate
        let mut audio_settings = Vec::new();
        write_ebml_float64(&mut audio_settings, 0xB5, 48000.0); // SamplingFrequency
        write_ebml_uint(&mut audio_settings, 0x9F, 2); // Channels
        write_ebml_element(&mut a_track, 0xE1, &audio_settings);
        write_ebml_element(&mut tracks, 0xAE, &a_track);

        write_ebml_element(&mut out, 0x1654AE6B, &tracks);

        self.write_raw(&out)?;
        Ok(())
    }

    fn write_simple_block(
        &mut self,
        track_num: u8,
        timestamp_ms: u64,
        keyframe: bool,
        payload: &[u8],
    ) -> Result<()> {
        let need_new_cluster = match self.cluster_start_ms {
            None => true,
            Some(base) => {
                let rel = timestamp_ms.saturating_sub(base);
                (track_num == 1 && keyframe && rel >= 500) || rel >= 5000
            }
        };

        if need_new_cluster {
            let mut cluster_hdr = Vec::with_capacity(24);
            write_ebml_id(&mut cluster_hdr, 0x1F43B675); // Cluster
            cluster_hdr.extend_from_slice(&[0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
            write_ebml_uint(&mut cluster_hdr, 0xE7, timestamp_ms); // Cluster Timestamp
            self.write_raw(&cluster_hdr)?;
            self.cluster_start_ms = Some(timestamp_ms);
        }

        let base = self.cluster_start_ms.unwrap_or(timestamp_ms);
        let rel_i16 = timestamp_ms.saturating_sub(base).min(i16::MAX as u64) as i16;

        let block_len = 4 + payload.len();
        let mut hdr = Vec::with_capacity(16);
        write_ebml_id(&mut hdr, 0xA3); // SimpleBlock
        write_vint_size(&mut hdr, block_len as u64);
        hdr.push(0x80 | track_num); // TrackNumber VINT (1 -> 0x81, 2 -> 0x82)
        hdr.extend_from_slice(&rel_i16.to_be_bytes());
        hdr.push(if keyframe { 0x80 } else { 0x00 });

        self.write_raw(&hdr)?;
        self.write_raw(payload)?;
        Ok(())
    }

    fn write_raw(&mut self, data: &[u8]) -> Result<()> {
        self.writer.write_all(data)?;
        self.bytes_written += data.len() as u64;
        Ok(())
    }

    pub fn status(&self) -> RecordingStatus {
        RecordingStatus {
            active: true,
            file_path: Some(self.file_path.to_string_lossy().into_owned()),
            bytes_written: self.bytes_written,
            video_frames: self.video_frames,
            audio_frames: self.audio_frames,
            duration_secs: if self.header_written {
                self.started_at.elapsed().as_secs()
            } else {
                0
            },
        }
    }

    pub fn finish(mut self) -> RecordingStatus {
        let _ = self.writer.flush();
        let mut st = self.status();
        st.active = false;
        info!(
            path = %self.file_path.display(),
            bytes = st.bytes_written,
            video_frames = st.video_frames,
            audio_frames = st.audio_frames,
            "zero-copy MKV recording finished"
        );
        st
    }

    pub fn path(&self) -> &Path {
        &self.file_path
    }
}

/// Reassembles RFC 6184 H.264 RTP packets (Single NAL, STAP-A, FU-A) into complete access units.
struct RtpH264Depacketizer {
    current_ts: Option<u32>,
    pending_nals: Vec<Vec<u8>>,
    fua_buf: Vec<u8>,
    in_fua: bool,
}

impl RtpH264Depacketizer {
    fn new() -> Self {
        Self {
            current_ts: None,
            pending_nals: Vec::new(),
            fua_buf: Vec::new(),
            in_fua: false,
        }
    }

    fn push_packet(&mut self, pkt: &RtpPacket) -> Option<Vec<Vec<u8>>> {
        let payload = &pkt.payload;
        if payload.is_empty() {
            return None;
        }

        let mut flushed = None;
        if let Some(prev_ts) = self.current_ts {
            if prev_ts != pkt.header.timestamp && !self.pending_nals.is_empty() {
                flushed = Some(std::mem::take(&mut self.pending_nals));
                self.fua_buf.clear();
                self.in_fua = false;
            }
        }
        self.current_ts = Some(pkt.header.timestamp);

        let nal_type = payload[0] & 0x1F;
        match nal_type {
            1..=23 => {
                self.pending_nals.push(payload.to_vec());
            }
            24 => {
                // STAP-A: [header:1][len:2][nal]...[len:2][nal]
                let mut offset = 1;
                while offset + 2 <= payload.len() {
                    let len = u16::from_be_bytes([payload[offset], payload[offset + 1]]) as usize;
                    offset += 2;
                    if len == 0 || offset + len > payload.len() {
                        break;
                    }
                    self.pending_nals
                        .push(payload[offset..offset + len].to_vec());
                    offset += len;
                }
            }
            28 => {
                // FU-A: [fu_indicator:1][fu_header:1][fragment...]
                if payload.len() >= 2 {
                    let fu_indicator = payload[0];
                    let fu_header = payload[1];
                    let start = (fu_header & 0x80) != 0;
                    let end = (fu_header & 0x40) != 0;
                    let orig_header = (fu_indicator & 0xE0) | (fu_header & 0x1F);

                    if start {
                        self.fua_buf.clear();
                        self.fua_buf.push(orig_header);
                        self.fua_buf.extend_from_slice(&payload[2..]);
                        self.in_fua = true;
                    } else if self.in_fua {
                        self.fua_buf.extend_from_slice(&payload[2..]);
                    }

                    if end && self.in_fua {
                        self.pending_nals.push(std::mem::take(&mut self.fua_buf));
                        self.in_fua = false;
                    }
                }
            }
            _ => {}
        }

        if pkt.header.marker && !self.pending_nals.is_empty() {
            return Some(std::mem::take(&mut self.pending_nals));
        }

        flushed
    }
}

fn build_avcc_config(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let profile = sps.get(1).copied().unwrap_or(0x42);
    let compat = sps.get(2).copied().unwrap_or(0xE0);
    let level = sps.get(3).copied().unwrap_or(0x1F);

    let mut avcc = Vec::with_capacity(11 + sps.len() + pps.len());
    avcc.push(1); // configurationVersion
    avcc.push(profile);
    avcc.push(compat);
    avcc.push(level);
    avcc.push(0xFF); // 4-byte NAL length prefix
    avcc.push(0xE1); // 1 SPS
    avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(sps);
    avcc.push(1); // 1 PPS
    avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
    avcc.extend_from_slice(pps);
    avcc
}

fn build_opus_head() -> Vec<u8> {
    let mut head = Vec::with_capacity(19);
    head.extend_from_slice(b"OpusHead");
    head.push(1); // version
    head.push(2); // channels
    head.extend_from_slice(&312u16.to_le_bytes()); // pre-skip
    head.extend_from_slice(&48000u32.to_le_bytes()); // input sample rate
    head.extend_from_slice(&0i16.to_le_bytes()); // output gain
    head.push(0); // channel mapping family
    head
}

fn write_ebml_id(buf: &mut Vec<u8>, id: u32) {
    if id <= 0xFF {
        buf.push(id as u8);
    } else if id <= 0xFFFF {
        buf.extend_from_slice(&(id as u16).to_be_bytes());
    } else if id <= 0xFFFFFF {
        buf.push(((id >> 16) & 0xFF) as u8);
        buf.push(((id >> 8) & 0xFF) as u8);
        buf.push((id & 0xFF) as u8);
    } else {
        buf.extend_from_slice(&id.to_be_bytes());
    }
}

fn write_vint_size(buf: &mut Vec<u8>, size: u64) {
    if size < 0x7F {
        buf.push((0x80 | size) as u8);
    } else if size < 0x3FFF {
        buf.extend_from_slice(&((0x4000 | size) as u16).to_be_bytes());
    } else if size < 0x1FFFFF {
        let v = 0x200000 | size;
        buf.push(((v >> 16) & 0xFF) as u8);
        buf.push(((v >> 8) & 0xFF) as u8);
        buf.push((v & 0xFF) as u8);
    } else {
        let v = 0x10000000 | size;
        buf.extend_from_slice(&(v as u32).to_be_bytes());
    }
}

fn write_ebml_element(buf: &mut Vec<u8>, id: u32, payload: &[u8]) {
    write_ebml_id(buf, id);
    write_vint_size(buf, payload.len() as u64);
    buf.extend_from_slice(payload);
}

fn write_ebml_bytes(buf: &mut Vec<u8>, id: u32, data: &[u8]) {
    write_ebml_element(buf, id, data);
}

fn write_ebml_uint(buf: &mut Vec<u8>, id: u32, val: u64) {
    let bytes = val.to_be_bytes();
    let first_non_zero = bytes.iter().position(|&b| b != 0).unwrap_or(7);
    write_ebml_element(buf, id, &bytes[first_non_zero..]);
}

fn write_ebml_float64(buf: &mut Vec<u8>, id: u32, val: f64) {
    write_ebml_element(buf, id, &val.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use webrtc::rtp::header::Header;

    #[test]
    fn records_h264_and_opus_into_valid_mkv() {
        let path = std::env::temp_dir().join(format!(
            "twister-test-rec-{}.mkv",
            uuid::Uuid::new_v4()
        ));
        let mut rec = MkvRecorder::start(path.clone()).expect("start mkv");

        // Send SPS + PPS + IDR keyframe in a single access unit
        let sps = RtpPacket {
            header: Header {
                version: 2,
                payload_type: 96,
                sequence_number: 1,
                timestamp: 9000,
                marker: false,
                ..Default::default()
            },
            payload: vec![0x67, 0x42, 0xE0, 0x1F, 0x8D, 0x68].into(),
        };
        let pps = RtpPacket {
            header: Header {
                version: 2,
                payload_type: 96,
                sequence_number: 2,
                timestamp: 9000,
                marker: false,
                ..Default::default()
            },
            payload: vec![0x68, 0xCE, 0x38, 0x80].into(),
        };
        let idr = RtpPacket {
            header: Header {
                version: 2,
                payload_type: 96,
                sequence_number: 3,
                timestamp: 9000,
                marker: true,
                ..Default::default()
            },
            payload: vec![0x65, 0x88, 0x84, 0x21, 0xA0].into(),
        };
        let opus = RtpPacket {
            header: Header {
                version: 2,
                payload_type: 111,
                sequence_number: 1,
                timestamp: 960,
                ..Default::default()
            },
            payload: vec![0xFC, 0x01, 0x02, 0x03].into(),
        };

        rec.push_video_rtp(&sps);
        rec.push_video_rtp(&pps);
        rec.push_video_rtp(&idr);
        rec.push_audio_rtp(&opus);

        let st = rec.finish();
        assert!(!st.active);
        assert_eq!(st.video_frames, 1);
        assert_eq!(st.audio_frames, 1);
        assert!(st.bytes_written > 100);

        let raw = fs::read(&path).expect("read mkv");
        assert_eq!(&raw[0..4], &[0x1A, 0x45, 0xDF, 0xA3]); // Valid EBML magic
        let _ = fs::remove_file(&path);
    }
}
